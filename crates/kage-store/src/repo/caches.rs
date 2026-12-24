//! The `robots_cache`, `site_scouts` and `response_cache` tables (spec
//! §14, §15).

use chrono::{DateTime, Utc};
use kage_core::ids::{ApiKeyId, PersonaId, ProxyId, ResultId};

use super::{begin_after_ask, begin_unbounded, repository};
use crate::StoreError;
use crate::convert::to_u16_opt;

/// What is known of the `robots.txt` of one origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RobotsCacheEntry {
    /// `scheme://host[:port]`.
    pub origin: String,
    /// The site the origin belongs to: its registrable domain.
    pub site: String,
    /// When the file was asked for.
    pub fetched_at: DateTime<Utc>,
    /// When it is to be asked for again, if a request needs it.
    pub expires_at: DateTime<Utc>,
    /// The status of the answer; `None` when there was none.
    pub status: Option<u16>,
    /// The file's content, when there was one.
    pub body: Option<String>,
    /// Whether the file could not be had: a server error, a timeout, a
    /// block.
    pub unreachable: bool,
}

repository!(
    /// What is known of the `robots.txt` of every origin that was asked.
    RobotsCacheRepo
);

impl RobotsCacheRepo<'_> {
    /// Stores an entry, replacing the one for the same origin.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn put(&self, entry: &RobotsCacheEntry) -> Result<(), StoreError> {
        let mut transaction = begin_after_ask(self.places).await?;
        sqlx::query!(
            "INSERT INTO robots_cache (origin, site, fetched_at, expires_at, status, body, unreachable)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (origin) DO UPDATE
             SET site = EXCLUDED.site, fetched_at = EXCLUDED.fetched_at,
                 expires_at = EXCLUDED.expires_at, status = EXCLUDED.status,
                 body = EXCLUDED.body, unreachable = EXCLUDED.unreachable",
            entry.origin,
            entry.site,
            entry.fetched_at,
            entry.expires_at,
            entry.status.map(i32::from),
            entry.body,
            entry.unreachable,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// The entry for an origin, however old: one that has expired says
    /// that the file is to be asked for again.
    ///
    /// # Errors
    ///
    /// Fails when the query fails or the row does not parse.
    pub async fn get(&self, origin: &str) -> Result<Option<RobotsCacheEntry>, StoreError> {
        let row = sqlx::query!(
            "SELECT origin, site, fetched_at, expires_at, status, body, unreachable
             FROM robots_cache WHERE origin = $1",
            origin,
        )
        .fetch_optional(self.pool)
        .await?;
        row.map(|row| {
            Ok(RobotsCacheEntry {
                origin: row.origin,
                site: row.site,
                fetched_at: row.fetched_at,
                expires_at: row.expires_at,
                status: to_u16_opt(("robots_cache", "status"), row.status)?,
                body: row.body,
                unreachable: row.unreachable,
            })
        })
        .transpose()
    }
}

repository!(
    /// The persona that asks for a site's `robots.txt` and sitemaps, one
    /// per site.
    SiteScoutRepo
);

impl SiteScoutRepo<'_> {
    /// The scout of a site, when it has one that is not retired.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn get(&self, site: &str) -> Result<Option<PersonaId>, StoreError> {
        let persona = sqlx::query_scalar!(
            "SELECT scout.persona_id FROM site_scouts scout
             JOIN personas persona ON persona.id = scout.persona_id
             WHERE scout.site = $1 AND persona.state <> 'retired'",
            site,
        )
        .fetch_optional(self.pool)
        .await?;
        Ok(persona.map(PersonaId::from_uuid))
    }

    /// Makes a persona the scout of a site, in place of whoever was. A page
    /// that led there may be waiting for the site's file: it waits out a
    /// lock as what is written of an answer does.
    ///
    /// # Errors
    ///
    /// Fails when the query fails, or the persona does not exist.
    pub async fn set(
        &self,
        site: &str,
        persona: PersonaId,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let mut transaction = begin_after_ask(self.places).await?;
        sqlx::query!(
            "INSERT INTO site_scouts (site, persona_id, since) VALUES ($1, $2, $3)
             ON CONFLICT (site) DO UPDATE
             SET persona_id = EXCLUDED.persona_id, since = EXCLUDED.since
             WHERE site_scouts.persona_id <> EXCLUDED.persona_id",
            site,
            persona.as_uuid(),
            now,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Takes a persona off as the scout of a site, when it still is: a
    /// redirect led it to one of the site's pages (F53, D46). The next
    /// file the site needs chooses another.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn clear(&self, site: &str, persona: PersonaId) -> Result<(), StoreError> {
        let mut transaction = begin_after_ask(self.places).await?;
        sqlx::query!(
            "DELETE FROM site_scouts WHERE site = $1 AND persona_id = $2",
            site,
            persona.as_uuid(),
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// The personas that have asked a host of a site for a page after
    /// `since` and are not its scout: its readers. A host belongs to
    /// a site when it is the site's registrable domain or ends in a dot and
    /// it; an IPv6 address is a host in its brackets and a site without.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn readers(
        &self,
        site: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<PersonaId>, StoreError> {
        let readers = sqlx::query_scalar!(
            "SELECT DISTINCT state.persona_id FROM persona_domain_state state
             WHERE state.last_request_at > $2
               AND (btrim(state.domain, '[]') = $1
                    OR right(state.domain, length($1) + 1) = '.' || $1)
               AND NOT EXISTS (SELECT 1 FROM site_scouts scout
                               WHERE scout.site = $1 AND scout.persona_id = state.persona_id)
             ORDER BY state.persona_id",
            site,
            since,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(readers.into_iter().map(PersonaId::from_uuid).collect())
    }
}

repository!(
    /// The one address a site's plain traffic (level 0) leaves from under
    /// the pool, one per site (spec §25).
    SiteExitRepo
);

impl SiteExitRepo<'_> {
    /// The proxy a site's plain traffic leaves from, when one is recorded
    /// and not retired. A retired one means "choose again", and so does one
    /// that has a country by now, before its sites are released: it carries
    /// a persona.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn get(&self, site: &str) -> Result<Option<ProxyId>, StoreError> {
        let proxy = sqlx::query_scalar!(
            "SELECT site_exit.proxy_id FROM site_exits site_exit
             JOIN proxies proxy ON proxy.id = site_exit.proxy_id
             WHERE site_exit.site = $1 AND proxy.state <> 'retired'
               AND proxy.country IS NULL",
            site,
        )
        .fetch_optional(self.pool)
        .await?;
        Ok(proxy.map(ProxyId::from_uuid))
    }

    /// Records the proxy a site's plain traffic leaves from, in place of
    /// whichever was, and, for good, that the site saw the address it has
    /// now as a plain exit's ([`Self::former`]). Nothing is recorded for a
    /// proxy that has a
    /// country by now, or is retired: it carries a persona, or nothing, and
    /// the site has no exit until another is chosen. The proxy's row is
    /// held for the statement, so that a country it is given at the same
    /// moment comes before the choice or after it, and is never missed.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn set(
        &self,
        site: &str,
        proxy: ProxyId,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        sqlx::query!(
            "WITH exit AS (
                 SELECT id, coalesce(last_health ->> 'exit_ip', '') AS exit_ip FROM proxies
                 WHERE id = $2 AND country IS NULL AND state <> 'retired'
                 FOR SHARE
             ), seen AS (
                 INSERT INTO plain_exit_sites (site, proxy_id, exit_ip, since)
                 SELECT $1, id, exit_ip, $3 FROM exit
                 ON CONFLICT (site, proxy_id, exit_ip) DO NOTHING
             )
             INSERT INTO site_exits (site, proxy_id, chosen_at)
             SELECT $1, id, $3 FROM exit
             ON CONFLICT (site) DO UPDATE
             SET proxy_id = EXCLUDED.proxy_id, chosen_at = EXCLUDED.chosen_at
             WHERE site_exits.proxy_id <> EXCLUDED.proxy_id",
            site,
            proxy.as_uuid(),
            now,
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Whether it is on record that a site met `proxy` as a plain exit at
    /// the address it leaves by now. `false` after a vendor moved it: the
    /// address is then as new to the site as another proxy's.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn met(&self, site: &str, proxy: ProxyId) -> Result<bool, StoreError> {
        let met = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                 SELECT 1 FROM plain_exit_sites seen
                 JOIN proxies proxy ON proxy.id = seen.proxy_id
                 WHERE seen.site = $1 AND proxy.id = $2
                   AND seen.exit_ip = coalesce(proxy.last_health ->> 'exit_ip', '')
             ) AS "met!""#,
            site,
            proxy.as_uuid(),
        )
        .fetch_one(self.pool)
        .await?;
        Ok(met)
    }

    /// The personas that may read nothing of a site, for each of `sites`:
    /// the site saw their address as a plain exit before they had it (F74).
    /// The address is that of the list's entry, also after it was taken off
    /// and put back as another row; or the one a plain exit left by when
    /// the site met it, whichever proxy leaves by it now. Not the host and
    /// port: behind a gateway's one port every login has its own exit.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn former(&self, sites: &[String]) -> Result<Vec<(String, PersonaId)>, StoreError> {
        let rows = sqlx::query!(
            "SELECT DISTINCT seen.site, persona.id
             FROM plain_exit_sites seen
             JOIN proxies exit ON exit.id = seen.proxy_id
             JOIN proxies proxy
                 ON (proxy.provider = exit.provider AND proxy.provider_ref = exit.provider_ref)
                 OR proxy.last_health ->> 'exit_ip' = seen.exit_ip
             JOIN personas persona ON persona.proxy_id = proxy.id
             WHERE seen.site = ANY($1) AND persona.state <> 'retired'
             ORDER BY seen.site, persona.id",
            sites,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.site, PersonaId::from_uuid(row.id)))
            .collect())
    }

    /// Whether the site of `host` saw a persona's address as a plain exit
    /// before the persona had it: [`Self::former`] for one persona and a
    /// host, which belongs to a site when it is the site's registrable
    /// domain or ends in a dot and it.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn was_exit_of(&self, persona: PersonaId, host: &str) -> Result<bool, StoreError> {
        // Every name the host's site can have, so that the key finds it.
        let sites: Vec<String> = std::iter::once(host)
            .chain(host.match_indices('.').map(|(dot, _)| &host[dot + 1..]))
            .map(str::to_owned)
            .collect();
        let was = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                 SELECT 1 FROM personas persona
                 JOIN proxies proxy ON proxy.id = persona.proxy_id
                 JOIN plain_exit_sites seen ON seen.site = ANY($2)
                 JOIN proxies exit ON exit.id = seen.proxy_id
                 WHERE persona.id = $1
                   AND ((proxy.provider = exit.provider
                         AND proxy.provider_ref = exit.provider_ref)
                        OR proxy.last_health ->> 'exit_ip' = seen.exit_ip)
             ) AS "was!""#,
            persona.as_uuid(),
            &sites,
        )
        .fetch_one(self.pool)
        .await?;
        Ok(was)
    }

    /// The live proxies without a country whose address a site has met as a
    /// person: a persona on it asked a host of the site for something,
    /// once, retired since or not. None of them becomes the site's plain
    /// exit: the other order of [`Self::former`], and the same rule for
    /// what one address is. With `only`, whether that proxy is one of
    /// them, which every level 0 request asks. Looked up from the few
    /// proxies without a country, and for each persona by its key, never
    /// from every site every persona read (`OFFSET 0` keeps it so).
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn read_by_persona(
        &self,
        site: &str,
        only: Option<ProxyId>,
    ) -> Result<Vec<ProxyId>, StoreError> {
        let proxies = sqlx::query_scalar!(
            "SELECT DISTINCT proxy.id FROM proxies proxy
             JOIN proxies carried
                 ON (proxy.provider = carried.provider
                     AND proxy.provider_ref = carried.provider_ref)
                 OR proxy.last_health ->> 'exit_ip' = carried.last_health ->> 'exit_ip'
             JOIN personas persona ON persona.proxy_id = carried.id
             WHERE proxy.country IS NULL AND proxy.state <> 'retired'
               AND ($2::uuid IS NULL OR proxy.id = $2)
               AND EXISTS (
                   SELECT FROM persona_domain_state state
                   WHERE state.persona_id = persona.id
                     AND state.last_request_at IS NOT NULL
                     AND (btrim(state.domain, '[]') = $1
                          OR right(state.domain, length($1) + 1) = '.' || $1)
                   OFFSET 0
               )
             ORDER BY proxy.id",
            site,
            only.map(|proxy| proxy.as_uuid()),
        )
        .fetch_all(self.pool)
        .await?;
        Ok(proxies.into_iter().map(ProxyId::from_uuid).collect())
    }

    /// How many sites have `proxy` as their plain exit.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn sites_of(&self, proxy: ProxyId) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM site_exits WHERE proxy_id = $1"#,
            proxy.as_uuid(),
        )
        .fetch_one(self.pool)
        .await?;
        Ok(count.unsigned_abs())
    }

    /// Takes a site's plain exit back, when it still is `proxy`: the site
    /// chooses again. That it was chosen stays on record.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn clear(&self, site: &str, proxy: ProxyId) -> Result<(), StoreError> {
        sqlx::query!(
            "DELETE FROM site_exits WHERE site = $1 AND proxy_id = $2",
            site,
            proxy.as_uuid(),
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// The sites that know the address of a proxy with a live persona as a
    /// plain exit, and so are never read by that persona: of `proxy`, or of
    /// every one that has any, by the proxy's id. Each with the first
    /// `limit` of its sites by name, and how many there are.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn kept_from(
        &self,
        proxy: Option<ProxyId>,
        limit: u32,
    ) -> Result<Vec<KeptFrom>, StoreError> {
        let rows = sqlx::query!(
            r#"WITH reader AS (
                 SELECT DISTINCT proxy.id, proxy.provider, proxy.provider_ref,
                        proxy.last_health ->> 'exit_ip' AS exit_ip
                 FROM proxies proxy JOIN personas persona ON persona.proxy_id = proxy.id
                 WHERE persona.state <> 'retired' AND ($1::uuid IS NULL OR proxy.id = $1)
             ), kept AS (
                 SELECT reader.id, seen.site FROM reader
                 JOIN proxies exit ON exit.provider = reader.provider
                     AND exit.provider_ref = reader.provider_ref
                 JOIN plain_exit_sites seen ON seen.proxy_id = exit.id
                 UNION
                 SELECT reader.id, seen.site FROM reader
                 JOIN plain_exit_sites seen ON seen.exit_ip = reader.exit_ip
             ), numbered AS (
                 SELECT id, site, row_number() OVER (PARTITION BY id ORDER BY site) AS place
                 FROM kept
             )
             SELECT id AS "id!", count(*) AS "count!",
                    array_agg(site ORDER BY site) FILTER (WHERE place <= $2) AS sites
             FROM numbered GROUP BY id ORDER BY id"#,
            proxy.map(|proxy| proxy.as_uuid()),
            i64::from(limit),
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| KeptFrom {
                proxy: ProxyId::from_uuid(row.id),
                sites: row.sites.unwrap_or_default(),
                count: row.count.unsigned_abs(),
            })
            .collect())
    }

    /// Forgets every site's plain exit through `proxy`, which from now on
    /// carries a persona: each of those sites chooses again, and is never
    /// read by that persona ([`Self::former`]). One that is not on record at
    /// all (a server of the version before chose it) is written down with
    /// the address the proxy has now; the others have the addresses the
    /// site met.
    /// Returns how many sites lost it.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn release(&self, proxy: ProxyId) -> Result<u64, StoreError> {
        let released = sqlx::query_scalar!(
            r#"WITH gone AS (
                 DELETE FROM site_exits WHERE proxy_id = $1
                 RETURNING site, proxy_id, chosen_at
             ), seen AS (
                 INSERT INTO plain_exit_sites (site, proxy_id, exit_ip, since)
                 SELECT gone.site, proxy.id, coalesce(proxy.last_health ->> 'exit_ip', ''),
                        gone.chosen_at
                 FROM gone JOIN proxies proxy ON proxy.id = gone.proxy_id
                 WHERE NOT EXISTS (
                     SELECT FROM plain_exit_sites met
                     WHERE met.site = gone.site AND met.proxy_id = gone.proxy_id
                 )
                 ON CONFLICT (site, proxy_id, exit_ip) DO NOTHING
             )
             SELECT count(*) AS "gone!" FROM gone"#,
            proxy.as_uuid()
        )
        .fetch_one(self.pool)
        .await?;
        Ok(released.unsigned_abs())
    }
}

/// The sites the persona of a proxy never reads, because they know its
/// address as a plain exit ([`SiteExitRepo::kept_from`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptFrom {
    /// The proxy.
    pub proxy: ProxyId,
    /// The first of the sites, by name.
    pub sites: Vec<String>,
    /// How many there are.
    pub count: u64,
}

/// A cached response: a pointer from a cache key to a stored result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseCacheEntry {
    /// Hash of everything that makes two requests interchangeable (spec §15).
    pub cache_key: String,
    /// The normalized URL, for inspection.
    pub url_key: String,
    /// The stored result that is served.
    pub result_id: ResultId,
    /// The key the entry serves; `None` for a site whose policy shares
    /// its pages between keys.
    pub api_key_id: Option<ApiKeyId>,
    /// When the page was fetched; reported as `cached_at`.
    pub cached_at: DateTime<Utc>,
    /// When the entry stops being served.
    pub expires_at: DateTime<Utc>,
}

repository!(
    /// The opt-in response cache.
    ResponseCacheRepo
);

impl ResponseCacheRepo<'_> {
    /// Stores an entry, replacing the one with the same key.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn put(&self, entry: &ResponseCacheEntry) -> Result<(), StoreError> {
        sqlx::query!(
            "INSERT INTO response_cache (cache_key, url_key, result_id, api_key_id, cached_at,
                                         expires_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (cache_key) DO UPDATE
             SET url_key = EXCLUDED.url_key, result_id = EXCLUDED.result_id,
                 api_key_id = EXCLUDED.api_key_id, cached_at = EXCLUDED.cached_at,
                 expires_at = EXCLUDED.expires_at",
            entry.cache_key,
            entry.url_key,
            entry.result_id.as_uuid(),
            entry.api_key_id.map(|key| key.as_uuid()),
            entry.cached_at,
            entry.expires_at,
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// The entry for a key if it has not expired by `now`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn get(
        &self,
        cache_key: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<ResponseCacheEntry>, StoreError> {
        let row = sqlx::query!(
            "SELECT cache_key, url_key, result_id, api_key_id, cached_at, expires_at
             FROM response_cache WHERE cache_key = $1 AND expires_at > $2",
            cache_key,
            now,
        )
        .fetch_optional(self.pool)
        .await?;
        Ok(row.map(|row| ResponseCacheEntry {
            cache_key: row.cache_key,
            url_key: row.url_key,
            result_id: ResultId::from_uuid(row.result_id),
            api_key_id: row.api_key_id.map(ApiKeyId::from_uuid),
            cached_at: row.cached_at,
            expires_at: row.expires_at,
        }))
    }

    /// Removes every entry that has expired by `now`. Returns how many.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_expired(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let mut transaction = begin_unbounded(self.pool).await?;
        let done = sqlx::query!("DELETE FROM response_cache WHERE expires_at <= $1", now)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(done.rows_affected())
    }
}
