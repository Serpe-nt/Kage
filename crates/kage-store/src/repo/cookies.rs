//! The `http_cookies` table: the cookie jar of the http path, one jar per
//! proxy, owned by the persona that lives behind it; and
//! `http_cookie_changes`, what of a jar the persona's browser has not been
//! given yet. The changes go wherever their cookies go.

use std::net::Ipv6Addr;

use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use kage_core::domain::{CookieChange, CookieSameSite, HeldCookie, HttpCookie, OfferedCookie};
use kage_core::ids::{PersonaId, ProxyId};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{begin_unbounded, repository};
use crate::StoreError;
use crate::convert::parse_opt;

repository!(
    /// Cookie jars of the http path.
    HttpCookieRepo
);

/// The longest domain, path and name together, in bytes, that both tables
/// take: they are in the primary key, and Postgres refuses an index entry of
/// more than 2704 bytes, of which the rest of the key needs some.
const MAX_KEY_BYTES: usize = 2600;

/// Whether the tables take a cookie or a change of these. A name alone may
/// have 4096 bytes and a path 1024 (RFC 6265bis).
const fn fits(domain: &str, path: &str, name: &str) -> bool {
    domain.len() + path.len() + name.len() <= MAX_KEY_BYTES
}

/// Stores the changes of a jar, all in one statement.
async fn insert_changes(
    transaction: &mut PgConnection,
    proxy: ProxyId,
    persona: Option<PersonaId>,
    changes: &[&CookieChange],
) -> Result<(), StoreError> {
    let texts = |of: fn(&CookieChange) -> &str| -> Vec<String> {
        changes.iter().map(|change| of(change).to_owned()).collect()
    };
    let flags = |of: fn(&CookieChange) -> bool| -> Vec<bool> {
        changes.iter().map(|change| of(change)).collect()
    };
    let states = |of: fn(&CookieChange) -> Option<&HeldCookie>| -> (Vec<_>, Vec<_>) {
        changes
            .iter()
            .map(|change| {
                let state = of(change);
                (
                    state.map(|state| state.value.as_str()),
                    state
                        .and_then(|state| state.expires_at)
                        .map(Timestamp::to_sqlx),
                )
            })
            .unzip()
    };
    let (held_values, held_expiries) = states(|change| change.held.as_ref());
    let (offered_values, offered_expiries) = states(|change| match &change.offered {
        Some(OfferedCookie::Cookie { state, .. }) => Some(state),
        Some(OfferedCookie::Deletion) | None => None,
    });
    let offered_secure: Vec<Option<bool>> = changes
        .iter()
        .map(|change| match change.offered {
            Some(OfferedCookie::Cookie { secure, .. }) => Some(secure),
            Some(OfferedCookie::Deletion) | None => None,
        })
        .collect();
    sqlx::query!(
        "INSERT INTO http_cookie_changes (proxy_id, persona_id, domain, host_only, path,
                                          name, secure, held_value, held_expires_at,
                                          offered, offered_value,
                                          offered_expires_at, offered_secure, moved)
         SELECT $1::uuid, $2::uuid, *
         FROM UNNEST($3::text[], $4::boolean[], $5::text[], $6::text[], $7::boolean[],
                     $8::text[], $9::timestamptz[], $10::boolean[],
                     $11::text[], $12::timestamptz[], $13::boolean[],
                     $14::boolean[])",
        proxy.as_uuid(),
        persona.map(|persona| persona.as_uuid()),
        &texts(|change| &change.domain),
        &flags(|change| change.host_only),
        &texts(|change| &change.path),
        &texts(|change| &change.name),
        &flags(|change| change.secure),
        &held_values as _,
        &held_expiries as _,
        &flags(|change| change.offered.is_some()),
        &offered_values as _,
        &offered_expiries as _,
        &offered_secure as _,
        &flags(|change| change.moved),
    )
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

struct CookieRow {
    domain: String,
    host_only: bool,
    path: String,
    name: String,
    value: String,
    secure: bool,
    http_only: bool,
    same_site: Option<String>,
    expires_at: Option<jiff_sqlx::Timestamp>,
    created_at: Timestamp,
    last_used_at: Timestamp,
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
            expires_at: row.expires_at.map(jiff_sqlx::Timestamp::to_jiff),
            created_at: row.created_at,
            last_used_at: row.last_used_at,
        })
    }
}

/// What [`HttpCookieRepo::clear`] deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cleared {
    /// Cookies.
    pub cookies: u64,
    /// Assets a persona remembered.
    pub assets: u64,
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
    pub expires_at: Option<Timestamp>,
    /// When a request last carried it.
    pub last_used_at: Timestamp,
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
    expires_at: Option<jiff_sqlx::Timestamp>,
    last_used_at: Timestamp,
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
            expires_at: row.expires_at.map(jiff_sqlx::Timestamp::to_jiff),
            last_used_at: row.last_used_at,
        })
    }
}

/// A domain as the jar stores it: lower case, without a leading dot.
fn domain_key(domain: &str) -> String {
    domain.trim_start_matches('.').to_ascii_lowercase()
}

/// A cookie's domain as `http_assets` names the host: an address has the
/// brackets there that it has in a URL, and one that maps an IPv4 address is
/// written in hexadecimal, not with that address in it.
fn asset_host(domain: &str) -> String {
    let Ok(address) = domain.parse::<Ipv6Addr>() else {
        return domain.to_owned();
    };
    if address.to_ipv4_mapped().is_some() {
        let [.., high, low] = address.segments();
        return format!("[::ffff:{high:x}:{low:x}]");
    }
    format!("[{address}]")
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

    /// What the http path changed of the jar behind a proxy and `persona`'s
    /// browser has not been given yet; the persona as in [`Self::list`].
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn changes(
        &self,
        proxy: ProxyId,
        persona: Option<PersonaId>,
    ) -> Result<Vec<CookieChange>, StoreError> {
        Ok(sqlx::query!(
            "SELECT domain, host_only, path, name, secure, held_value, held_expires_at,
                    offered, offered_value, offered_expires_at,
                    offered_secure, moved
             FROM http_cookie_changes
             WHERE proxy_id = $1 AND persona_id IS NOT DISTINCT FROM $2
             ORDER BY domain, host_only, path, name",
            proxy.as_uuid(),
            persona.map(|persona| persona.as_uuid()),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(|row| CookieChange {
            domain: row.domain,
            host_only: row.host_only,
            path: row.path,
            name: row.name,
            secure: row.secure,
            held: row.held_value.map(|value| HeldCookie {
                value,
                expires_at: row.held_expires_at.map(jiff_sqlx::Timestamp::to_jiff),
            }),
            offered: row.offered.then(|| match row.offered_value {
                Some(value) => OfferedCookie::Cookie {
                    state: HeldCookie {
                        value,
                        expires_at: row.offered_expires_at.map(jiff_sqlx::Timestamp::to_jiff),
                    },
                    secure: row.offered_secure.unwrap_or_default(),
                },
                None => OfferedCookie::Deletion,
            }),
            moved: row.moved,
        })
        .collect())
    }

    /// [`Self::replace_with_changes`] with a jar of which the browser lacks
    /// nothing.
    ///
    /// # Errors
    ///
    /// As [`Self::replace_with_changes`].
    pub async fn replace(
        &self,
        proxy: ProxyId,
        persona: Option<PersonaId>,
        cookies: &[HttpCookie],
    ) -> Result<(), StoreError> {
        self.replace_with_changes(proxy, persona, cookies, &[])
            .await
    }

    /// Replaces the jar behind a proxy with `cookies`, owned by `persona`
    /// and stored in the order given, and with the `changes` its browser has
    /// not been given yet. Whatever was behind the proxy before, of
    /// whichever persona, is gone. One transaction: a reader sees the old
    /// jar or the new one, never half of each.
    ///
    /// A cookie whose domain, path and name have more than 2600 bytes
    /// together is left out, and so is its change: no index entry holds
    /// them, and the others are to be stored all the same.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] when two of the cookies are the same cookie
    /// (equal domain, host-only flag, path and name); a database error when
    /// the proxy or the persona does not exist. Nothing is written in
    /// either case.
    pub async fn replace_with_changes(
        &self,
        proxy: ProxyId,
        persona: Option<PersonaId>,
        cookies: &[HttpCookie],
        changes: &[CookieChange],
    ) -> Result<(), StoreError> {
        let changes: Vec<&CookieChange> = changes
            .iter()
            .filter(|change| fits(&change.domain, &change.path, &change.name))
            .collect();
        let kept = |cookie: &&HttpCookie| fits(&cookie.domain, &cookie.path, &cookie.name);
        let left_out = cookies.iter().filter(|cookie| !kept(cookie)).count();
        if left_out > 0 {
            tracing::debug!(%proxy, left_out, "cookies with too long a key are not stored");
        }
        let mut transaction = self.pool.begin().await?;
        sqlx::query!(
            "WITH changes AS (DELETE FROM http_cookie_changes WHERE proxy_id = $1)
             DELETE FROM http_cookies WHERE proxy_id = $1",
            proxy.as_uuid()
        )
        .execute(&mut *transaction)
        .await?;
        if !changes.is_empty() {
            insert_changes(&mut transaction, proxy, persona, &changes).await?;
        }
        for (ordinal, cookie) in cookies.iter().filter(kept).enumerate() {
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
                cookie.expires_at.map(Timestamp::to_sqlx),
                cookie.created_at.to_sqlx(),
                cookie.last_used_at.to_sqlx(),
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
            "WITH changes AS (DELETE FROM http_cookie_changes WHERE proxy_id = $1)
             DELETE FROM http_cookies WHERE proxy_id = $1",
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
            "WITH changes AS (DELETE FROM http_cookie_changes WHERE persona_id = $1)
             DELETE FROM http_cookies WHERE persona_id = $1",
            persona.as_uuid()
        )
        .execute(self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// Deletes the cookies retired personas still hold here: whatever the
    /// deletion at their retirement could not reach. Returns how many there
    /// were.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn delete_retired(&self) -> Result<u64, StoreError> {
        let mut transaction = begin_unbounded(self.pool).await?;
        let done = sqlx::query!(
            "WITH gone AS (SELECT id FROM personas WHERE state = 'retired'),
                  changes AS (DELETE FROM http_cookie_changes
                              WHERE persona_id IN (SELECT id FROM gone))
             DELETE FROM http_cookies WHERE persona_id IN (SELECT id FROM gone)"
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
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
            "WITH changes AS (
                 DELETE FROM http_cookie_changes
                 WHERE proxy_id = $1
                   AND (domain = $2 OR right(domain, length($2) + 1) = '.' || $2))
             DELETE FROM http_cookies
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
    /// when no proxy is; both left out deletes every jar. What the personas
    /// behind the same proxies remember of the assets of the same domains
    /// goes with them (F26): both or, when a query fails, neither.
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn clear(
        &self,
        proxy: Option<ProxyId>,
        domain: Option<&str>,
    ) -> Result<Cleared, StoreError> {
        let proxy = proxy.map(|proxy| proxy.as_uuid());
        let domain = domain.map(domain_key);
        let mut transaction = begin_unbounded(self.pool).await?;
        let assets = sqlx::query!(
            "DELETE FROM http_assets
             WHERE ($1::uuid IS NULL
                    OR persona_id IN (SELECT id FROM personas WHERE proxy_id = $1))
               AND ($2::text IS NULL OR host = $2
                    OR right(host, length($2) + 1) = '.' || $2)",
            proxy,
            domain.as_deref().map(asset_host),
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        let cookies = sqlx::query!(
            "WITH changes AS (
                 DELETE FROM http_cookie_changes
                 WHERE ($1::uuid IS NULL OR proxy_id = $1)
                   AND ($2::text IS NULL OR domain = $2
                        OR right(domain, length($2) + 1) = '.' || $2))
             DELETE FROM http_cookies
             WHERE ($1::uuid IS NULL OR proxy_id = $1)
               AND ($2::text IS NULL OR domain = $2
                    OR right(domain, length($2) + 1) = '.' || $2)",
            proxy,
            domain,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await?;
        Ok(Cleared { cookies, assets })
    }
}
