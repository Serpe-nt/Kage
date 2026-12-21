//! The `http_cookies` table: the cookie jar of the http path, one jar per
//! proxy, owned by the persona that lives behind it.

use chrono::{DateTime, Utc};
use kage_core::domain::{CookieSameSite, HttpCookie};
use kage_core::ids::{PersonaId, ProxyId};
use uuid::Uuid;

use super::repository;
use crate::StoreError;
use crate::convert::parse_opt;

repository!(
    /// Cookie jars of the http path.
    HttpCookieRepo
);

struct CookieRow {
    domain: String,
    host_only: bool,
    path: String,
    name: String,
    value: String,
    secure: bool,
    http_only: bool,
    same_site: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    last_used_at: DateTime<Utc>,
}

impl TryFrom<CookieRow> for HttpCookie {
    type Error = StoreError;

    fn try_from(row: CookieRow) -> Result<Self, StoreError> {
        Ok(Self {
            domain: row.domain,
            host_only: row.host_only,
            path: row.path,
            name: row.name,
            value: row.value,
            secure: row.secure,
            http_only: row.http_only,
            same_site: parse_opt(("http_cookies", "same_site"), row.same_site.as_deref())?,
            expires_at: row.expires_at,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
        })
    }
}

/// A cookie as the operator's listing shows it (`kage cookies list`): the
/// jar it is in, and its value only when the listing asked for values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarCookie {
    /// The proxy whose jar holds it.
    pub proxy: ProxyId,
    /// The persona that wrote the jar; `None` for a jar written without one.
    pub persona: Option<PersonaId>,
    /// The cookie's domain, without a leading dot.
    pub domain: String,
    /// Whether it goes to its exact host only.
    pub host_only: bool,
    /// The cookie's path.
    pub path: String,
    /// The cookie's name.
    pub name: String,
    /// The value, read only when the listing asked for values: otherwise
    /// it never leaves the database.
    pub value: Option<String>,
    /// The value's length in bytes.
    pub value_bytes: u64,
    /// `Secure`.
    pub secure: bool,
    /// `HttpOnly`.
    pub http_only: bool,
    /// `SameSite`, as set.
    pub same_site: Option<CookieSameSite>,
    /// When it expires; `None` for a session cookie.
    pub expires_at: Option<DateTime<Utc>>,
    /// When a request last carried it.
    pub last_used_at: DateTime<Utc>,
}

struct JarCookieRow {
    proxy_id: Uuid,
    persona_id: Option<Uuid>,
    domain: String,
    host_only: bool,
    path: String,
    name: String,
    value: Option<String>,
    value_bytes: i32,
    secure: bool,
    http_only: bool,
    same_site: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    last_used_at: DateTime<Utc>,
}

impl TryFrom<JarCookieRow> for JarCookie {
    type Error = StoreError;

    fn try_from(row: JarCookieRow) -> Result<Self, StoreError> {
        Ok(Self {
            proxy: ProxyId::from_uuid(row.proxy_id),
            persona: row.persona_id.map(PersonaId::from_uuid),
            domain: row.domain,
            host_only: row.host_only,
            path: row.path,
            name: row.name,
            value: row.value,
            value_bytes: u64::try_from(row.value_bytes).unwrap_or(0),
            secure: row.secure,
            http_only: row.http_only,
            same_site: parse_opt(("http_cookies", "same_site"), row.same_site.as_deref())?,
            expires_at: row.expires_at,
            last_used_at: row.last_used_at,
        })
    }
}

/// A domain as the jar stores it: lower case, without a leading dot.
fn domain_key(domain: &str) -> String {
    domain.trim_start_matches('.').to_ascii_lowercase()
}

impl HttpCookieRepo<'_> {
    /// The jar behind a proxy as `persona` wrote it, oldest cookie first.
    /// Cookies another persona left behind the same proxy are not this
    /// persona's and are not returned; `None` asks for the jar that was
    /// written without a persona.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list(
        &self,
        proxy: ProxyId,
        persona: Option<PersonaId>,
    ) -> Result<Vec<HttpCookie>, StoreError> {
        sqlx::query_as!(
            CookieRow,
            "SELECT domain, host_only, path, name, value, secure, http_only, same_site,
                    expires_at, created_at, last_used_at
             FROM http_cookies
             WHERE proxy_id = $1 AND persona_id IS NOT DISTINCT FROM $2
             ORDER BY ordinal",
            proxy.as_uuid(),
            persona.map(|persona| persona.as_uuid()),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(HttpCookie::try_from)
        .collect()
    }

    /// Replaces the jar behind a proxy with `cookies`, owned by `persona`
    /// and stored in the order given. Whatever was behind the proxy before,
    /// of whichever persona, is gone. One transaction: a reader sees the
    /// old jar or the new one, never half of each.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] when two of the cookies are the same cookie
    /// (equal domain, host-only flag, path and name); a database error when
    /// the proxy or the persona does not exist. Nothing is written in
    /// either case.
    pub async fn replace(
        &self,
        proxy: ProxyId,
        persona: Option<PersonaId>,
        cookies: &[HttpCookie],
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query!(
            "DELETE FROM http_cookies WHERE proxy_id = $1",
            proxy.as_uuid()
        )
        .execute(&mut *transaction)
        .await?;
        for (ordinal, cookie) in cookies.iter().enumerate() {
            sqlx::query!(
                "INSERT INTO http_cookies (proxy_id, persona_id, domain, host_only, path, name,
                                           value, secure, http_only, same_site, expires_at,
                                           created_at, last_used_at, ordinal)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
                proxy.as_uuid(),
                persona.map(|persona| persona.as_uuid()),
                cookie.domain,
                cookie.host_only,
                cookie.path,
                cookie.name,
                cookie.value,
                cookie.secure,
                cookie.http_only,
                cookie
                    .same_site
                    .map(|same_site| same_site.as_str().to_owned()),
                cookie.expires_at,
                cookie.created_at,
                cookie.last_used_at,
                i32::try_from(ordinal).map_err(|_| StoreError::OutOfRange {
                    table: "http_cookies",
                    column: "ordinal",
                })?,
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Deletes the whole jar of a proxy and returns how many cookies it
    /// held. A retired persona's cookies must not outlive it.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_for_proxy(&self, proxy: ProxyId) -> Result<u64, StoreError> {
        let done = sqlx::query!(
            "DELETE FROM http_cookies WHERE proxy_id = $1",
            proxy.as_uuid()
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// Deletes every cookie a persona owns and returns how many there
    /// were.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_for_persona(&self, persona: PersonaId) -> Result<u64, StoreError> {
        let done = sqlx::query!(
            "DELETE FROM http_cookies WHERE persona_id = $1",
            persona.as_uuid()
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// Deletes the cookies a proxy holds for one domain and its subdomains,
    /// and returns how many there were.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_for_domain(&self, proxy: ProxyId, domain: &str) -> Result<u64, StoreError> {
        let domain = domain_key(domain);
        let done = sqlx::query!(
            "DELETE FROM http_cookies
             WHERE proxy_id = $1 AND (domain = $2 OR right(domain, length($2) + 1) = '.' || $2)",
            proxy.as_uuid(),
            domain,
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// How many cookies a proxy holds, of whichever persona.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn count(&self, proxy: ProxyId) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM http_cookies WHERE proxy_id = $1"#,
            proxy.as_uuid()
        )
        .fetch_one(self.pool)
        .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Every jar's cookies, of whichever persona, for the operator:
    /// only the jar of `proxy` when given, and only the cookies of `domain`
    /// and its subdomains when given; ordered by proxy, persona and the
    /// jar's own order. The values are read only when `values` is set.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or a row does not parse.
    pub async fn list_jars(
        &self,
        proxy: Option<ProxyId>,
        domain: Option<&str>,
        values: bool,
    ) -> Result<Vec<JarCookie>, StoreError> {
        sqlx::query_as!(
            JarCookieRow,
            r#"SELECT proxy_id, persona_id, domain, host_only, path, name,
                      CASE WHEN $3 THEN value END AS "value?",
                      octet_length(value) AS "value_bytes!",
                      secure, http_only, same_site, expires_at, last_used_at
               FROM http_cookies
               WHERE ($1::uuid IS NULL OR proxy_id = $1)
                 AND ($2::text IS NULL OR domain = $2
                      OR right(domain, length($2) + 1) = '.' || $2)
               ORDER BY proxy_id, persona_id NULLS FIRST, ordinal"#,
            proxy.map(|proxy| proxy.as_uuid()),
            domain.map(domain_key),
            values,
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(JarCookie::try_from)
        .collect()
    }

    /// Deletes, for the operator, the cookies of the jar of `proxy` when
    /// given, of `domain` and its subdomains when given, in every jar
    /// when no proxy is; both left out deletes every jar. Returns how many
    /// there were.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_matching(
        &self,
        proxy: Option<ProxyId>,
        domain: Option<&str>,
    ) -> Result<u64, StoreError> {
        let done = sqlx::query!(
            "DELETE FROM http_cookies
             WHERE ($1::uuid IS NULL OR proxy_id = $1)
               AND ($2::text IS NULL OR domain = $2
                    OR right(domain, length($2) + 1) = '.' || $2)",
            proxy.map(|proxy| proxy.as_uuid()),
            domain.map(domain_key),
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected())
    }
}
