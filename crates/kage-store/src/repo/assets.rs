//! The `http_assets` table: what the http path remembers of the assets a
//! persona has fetched, so that a restart does not empty its cache (F26).

use std::fmt;

use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use kage_core::ids::{PersonaId, ProxyId};

use super::{begin_unbounded, repository};
use crate::StoreError;

/// Most assets kept for one persona.
pub const MAX_ASSETS: usize = 4096;

/// Most bytes of text (addresses, validators and the rest) kept for one
/// persona.
pub const MAX_ASSET_BYTES: usize = 2 * 1024 * 1024;

/// Longest address of an asset that is kept.
pub const MAX_ASSET_URL_BYTES: usize = 2048;

/// Longest validator that is kept.
pub const MAX_ASSET_VALIDATOR_BYTES: usize = 1024;

/// Longest text of what a response said about its freshness that is kept.
pub const MAX_ASSET_POLICY_BYTES: usize = 1024;

/// Longest text of what a response varies by that is kept.
pub const MAX_ASSET_VARIED_BYTES: usize = 2048;

repository!(
    /// The assets the http path remembers, per persona.
    HttpAssetRepo
);

/// What is remembered of one asset: its validators and its freshness,
/// never its body.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpAsset {
    /// The asset's address.
    pub url: String,
    /// The address's host, lower case.
    pub host: String,
    /// The `ETag` it came with.
    pub etag: Option<String>,
    /// The `Last-Modified` it came with.
    pub last_modified: Option<String>,
    /// Until when it is not asked for again; `None`: revalidated every time.
    pub fresh_until: Option<Timestamp>,
    /// The header lines of the response its freshness comes from: a `304`
    /// replaces only those it carries.
    pub policy: String,
    /// The headers its response varies by, each with a keyed digest of what
    /// the request carried, as `kage-http` writes them.
    pub varied_by: Option<String>,
    /// When the site last answered for it.
    pub stored_at: Timestamp,
}

/// A row of `http_assets`.
struct AssetRow {
    url: String,
    host: String,
    etag: Option<String>,
    last_modified: Option<String>,
    fresh_until: Option<jiff_sqlx::Timestamp>,
    policy: String,
    varied_by: Option<String>,
    stored_at: Timestamp,
}

impl From<AssetRow> for HttpAsset {
    fn from(row: AssetRow) -> Self {
        Self {
            url: row.url,
            host: row.host,
            etag: row.etag,
            last_modified: row.last_modified,
            fresh_until: row.fresh_until.map(jiff_sqlx::Timestamp::to_jiff),
            policy: row.policy,
            varied_by: row.varied_by,
            stored_at: row.stored_at,
        }
    }
}

impl fmt::Debug for HttpAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the address, whose query may be a token, nor a validator,
        // which may be an identifier.
        f.debug_struct("HttpAsset")
            .field("host", &self.host)
            .field("fresh_until", &self.fresh_until)
            .field("stored_at", &self.stored_at)
            .finish_non_exhaustive()
    }
}

impl HttpAssetRepo<'_> {
    /// What `persona` remembers, the newest first. Nothing when the persona
    /// is retired or lives behind another proxy than `proxy`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn list(
        &self,
        persona: PersonaId,
        proxy: ProxyId,
    ) -> Result<Vec<HttpAsset>, StoreError> {
        Ok(sqlx::query_as!(
            AssetRow,
            "SELECT asset.url, asset.host, asset.etag, asset.last_modified, asset.fresh_until,
                    asset.policy, asset.varied_by, asset.stored_at
             FROM http_assets asset
             JOIN personas persona ON persona.id = asset.persona_id
             WHERE asset.persona_id = $1 AND persona.proxy_id = $2
               AND persona.state <> 'retired'
             ORDER BY asset.stored_at DESC, asset.url
             LIMIT $3",
            persona.as_uuid(),
            proxy.as_uuid(),
            i64::try_from(MAX_ASSETS).unwrap_or(i64::MAX),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(HttpAsset::from)
        .collect())
    }

    /// Writes what changed since the last save: `kept` is added or
    /// replaced, `gone` is deleted, every other row stays. Then the oldest
    /// rows beyond [`MAX_ASSETS`] and [`MAX_ASSET_BYTES`] go. One
    /// transaction.
    ///
    /// Returns `false` and writes nothing when the persona is retired or
    /// lives behind another proxy. Its row is held for the transaction, so
    /// a persona that is being retired either has these rows deleted with
    /// the rest or never gets them, and two processes that save for one
    /// persona do it one after the other.
    ///
    /// # Errors
    ///
    /// Fails when a query fails, or when an address or a validator is
    /// longer than the table takes.
    pub async fn save(
        &self,
        persona: PersonaId,
        proxy: ProxyId,
        kept: &[HttpAsset],
        gone: &[String],
    ) -> Result<bool, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let live = sqlx::query_scalar!(
            r#"SELECT 1 AS "live!" FROM personas
               WHERE id = $1 AND proxy_id = $2 AND state <> 'retired'
               FOR NO KEY UPDATE"#,
            persona.as_uuid(),
            proxy.as_uuid(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        if live.is_none() {
            return Ok(false);
        }
        if !gone.is_empty() {
            sqlx::query!(
                "DELETE FROM http_assets WHERE persona_id = $1 AND url = ANY($2)",
                persona.as_uuid(),
                gone,
            )
            .execute(&mut *transaction)
            .await?;
        }
        if !kept.is_empty() {
            let column = |of: fn(&HttpAsset) -> Option<String>| kept.iter().map(of).collect();
            let urls: Vec<String> = kept.iter().map(|asset| asset.url.clone()).collect();
            let hosts: Vec<String> = kept.iter().map(|asset| asset.host.clone()).collect();
            let etags: Vec<Option<String>> = column(|asset| asset.etag.clone());
            let modified: Vec<Option<String>> = column(|asset| asset.last_modified.clone());
            let varied: Vec<Option<String>> = column(|asset| asset.varied_by.clone());
            let policies: Vec<String> = kept.iter().map(|asset| asset.policy.clone()).collect();
            let fresh: Vec<_> = kept
                .iter()
                .map(|asset| asset.fresh_until.map(Timestamp::to_sqlx))
                .collect();
            let stored: Vec<_> = kept.iter().map(|asset| asset.stored_at.to_sqlx()).collect();
            sqlx::query!(
                "INSERT INTO http_assets (persona_id, url, host, etag, last_modified,
                                          fresh_until, policy, varied_by, stored_at)
                 SELECT $1, asset.url, asset.host, asset.etag, asset.last_modified,
                        asset.fresh_until, asset.policy, asset.varied_by, asset.stored_at
                 FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[],
                             $6::timestamptz[], $7::text[], $8::text[], $9::timestamptz[])
                      AS asset (url, host, etag, last_modified, fresh_until, policy, varied_by,
                                stored_at)
                 ON CONFLICT (persona_id, url) DO UPDATE
                 SET host = EXCLUDED.host, etag = EXCLUDED.etag,
                     last_modified = EXCLUDED.last_modified,
                     fresh_until = EXCLUDED.fresh_until,
                     policy = EXCLUDED.policy, varied_by = EXCLUDED.varied_by,
                     stored_at = EXCLUDED.stored_at",
                persona.as_uuid(),
                &urls,
                &hosts,
                &etags as _,
                &modified as _,
                &fresh as _,
                &policies,
                &varied as _,
                &stored as _,
            )
            .execute(&mut *transaction)
            .await?;
            sqlx::query!(
                "DELETE FROM http_assets asset
                 USING (SELECT url,
                               row_number() OVER newest AS place,
                               sum(octet_length(url) + coalesce(octet_length(etag), 0)
                                   + coalesce(octet_length(last_modified), 0)
                                   + octet_length(policy)
                                   + coalesce(octet_length(varied_by), 0))
                                   OVER newest AS bytes
                        FROM http_assets WHERE persona_id = $1
                        WINDOW newest AS (ORDER BY stored_at DESC, url)) ranked
                 WHERE asset.persona_id = $1 AND asset.url = ranked.url
                   AND (ranked.place > $2 OR ranked.bytes > $3)",
                persona.as_uuid(),
                i64::try_from(MAX_ASSETS).unwrap_or(i64::MAX),
                i64::try_from(MAX_ASSET_BYTES).unwrap_or(i64::MAX),
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(true)
    }

    /// Deletes everything a persona remembers and returns how many assets
    /// that were.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_for_persona(&self, persona: PersonaId) -> Result<u64, StoreError> {
        let done = sqlx::query!(
            "DELETE FROM http_assets WHERE persona_id = $1",
            persona.as_uuid()
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// Deletes what retired personas still hold here: whatever the deletion
    /// at their retirement could not reach. Returns how many assets that
    /// were.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_retired(&self) -> Result<u64, StoreError> {
        let mut transaction = begin_unbounded(self.pool).await?;
        let done = sqlx::query!(
            "DELETE FROM http_assets
             WHERE persona_id IN (SELECT id FROM personas WHERE state = 'retired')"
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(done.rows_affected())
    }

    /// How many assets are kept for a persona.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn count(&self, persona: PersonaId) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM http_assets WHERE persona_id = $1"#,
            persona.as_uuid()
        )
        .fetch_one(self.pool)
        .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::HttpAsset;

    #[test]
    fn an_asset_says_its_host_only() {
        let asset = HttpAsset {
            url: "https://www.example.org/a.js?token=t0ken".to_owned(),
            host: "www.example.org".to_owned(),
            etag: Some("\"visitor-7\"".to_owned()),
            last_modified: None,
            fresh_until: None,
            policy: String::new(),
            varied_by: None,
            stored_at: Timestamp::now(),
        };
        let shown = format!("{asset:?}");
        assert!(shown.contains("www.example.org"), "{shown}");
        assert!(!shown.contains("t0ken"), "{shown}");
        assert!(!shown.contains("visitor"), "{shown}");
    }
}
