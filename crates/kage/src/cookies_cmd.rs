//! `kage cookies list|clear`: the http path's cookie jars at the command
//! line (spec §6.4, §9; F8).
//!
//! The jars are the http path's (`http_cookies`): one per proxy, written
//! by the persona behind it. A browser's cookies live in the persona's
//! profile, not here: these commands neither show nor clear them.
//!
//! `list` only reads and may run next to a server; it shows the jars as
//! the server last saved them. A cookie's value is never printed unless
//! `--show-values` asks for it, and showing values writes an audit event
//! (it names how many were shown, never a value). `clear` refuses while a
//! server runs on the database: a running server holds each jar it used in
//! memory, keeps sending its cookies and writes the whole jar back at its
//! next save, so a clear next to it would not hold. It holds the server
//! lock while it runs, so that no server starts meanwhile, and writes an
//! audit event. It deletes what the same personas remember of the assets of
//! the same domains too (`http_assets`, F26): a validator a site handed out
//! names the visitor it gave it to as a cookie does, and a jar cleared
//! beside it would not make a new visitor. A `kage fetch` keeps its jar the
//! same way and takes no lock: the operator does not clear while one runs
//! (personas runbook).

use std::io::Write;
use std::net::Ipv6Addr;

use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use kage_core::config::Config;
use kage_core::domain::{AuditActor, AuditEvent, AuditOutcome, CookieSameSite};
use kage_core::ids::{AuditEventId, ProxyId};
use kage_store::repo::{Cleared, JarCookie};
use kage_store::{ServerLock, Store};
use serde_json::{Value, json};

use crate::migrate;
use crate::proxy_cmd::table;

/// What `kage cookies list` was asked for.
#[derive(Debug, Clone, Default)]
pub(crate) struct ListOptions {
    /// Only the jar of this proxy.
    pub(crate) proxy: Option<ProxyId>,
    /// Only the cookies of this domain and its subdomains.
    pub(crate) domain: Option<String>,
    /// Print the values too. Writes an audit event.
    pub(crate) show_values: bool,
    /// One JSON document instead of a table.
    pub(crate) json: bool,
}

/// What `kage cookies clear` was asked to delete.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClearOptions {
    /// Only the jar of this proxy.
    pub(crate) proxy: Option<ProxyId>,
    /// Only the cookies of this domain and its subdomains.
    pub(crate) domain: Option<String>,
    /// One JSON document instead of a sentence.
    pub(crate) json: bool,
}

/// What a clear refuses with while a server runs on the database.
const SERVER_RUNS: &str = "a kage server is running on this database: it holds the cookie jars \
     it used in memory and would write the cookies back, so nothing was cleared. Stop it, clear, \
     and start it again";

/// Opens the store, as every cookie command does first.
async fn open(config: &Config) -> anyhow::Result<Store> {
    let store = migrate::connect(config).await?;
    let status = store
        .migration_status()
        .await
        .context("cannot read the migration state")?;
    migrate::ensure_clean(&status)?;
    Ok(store)
}

/// A domain as the jars store it: lower case, without a leading dot, an
/// IPv6 address (F378) in its short form without brackets. One that is
/// empty, or not written in ASCII (an internationalised name is stored as
/// its `xn--` form), is refused.
fn domain_of(domain: Option<&str>) -> anyhow::Result<Option<String>> {
    let Some(domain) = domain else {
        return Ok(None);
    };
    let key = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    if key.is_empty() {
        bail!("--domain is empty");
    }
    let address = key
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&key);
    if let Ok(address) = address.parse::<Ipv6Addr>() {
        return Ok(Some(address.to_string()));
    }
    if !key.is_ascii() || key.contains(['/', ':', ' ']) {
        bail!(
            "--domain {domain:?} is not a domain as the jars store it: write the host name \
             alone, an internationalised one in its ASCII form (xn--...)"
        );
    }
    Ok(Some(key))
}

/// Fails when `proxy` is given and the store has no such proxy, so that a
/// mistyped id is not taken for an empty jar.
async fn known(store: &Store, proxy: Option<ProxyId>) -> anyhow::Result<()> {
    let Some(proxy) = proxy else {
        return Ok(());
    };
    if store
        .proxies()
        .get(proxy)
        .await
        .context("cannot read the proxy")?
        .is_none()
    {
        bail!("no proxy {proxy} in the store");
    }
    Ok(())
}

async fn audit(store: &Store, action: &str, proxy: Option<ProxyId>, details: Value) {
    let event = AuditEvent {
        id: AuditEventId::new(),
        at: Utc::now(),
        actor: AuditActor::Cli,
        action: action.to_owned(),
        target: proxy.map(|proxy| proxy.to_string()),
        outcome: AuditOutcome::Success,
        details,
    };
    if let Err(error) = store.audit_events().insert(&event).await {
        tracing::error!(%error, action, "cannot write the audit event");
        crate::audit_unwritten();
    }
}

fn time(at: Option<DateTime<Utc>>) -> String {
    at.map_or_else(
        || "-".to_owned(),
        |at| at.format("%Y-%m-%d %H:%M").to_string(),
    )
}

/// One cookie as JSON: its value only when it was read.
fn document(cookie: &JarCookie) -> Value {
    let mut document = json!({
        "proxy": cookie.proxy,
        "persona": cookie.persona,
        "domain": cookie.domain,
        "host_only": cookie.host_only,
        "path": cookie.path,
        "name": cookie.name,
        "value_bytes": cookie.value_bytes,
        "secure": cookie.secure,
        "http_only": cookie.http_only,
        "same_site": cookie.same_site.map(CookieSameSite::as_str),
        "expires_at": cookie.expires_at,
        "last_used_at": cookie.last_used_at,
    });
    if let Some(value) = &cookie.value {
        document["value"] = json!(value);
    }
    document
}

fn flags(cookie: &JarCookie) -> String {
    let flags: Vec<&str> = [
        (cookie.host_only, "host-only"),
        (cookie.secure, "secure"),
        (cookie.http_only, "httponly"),
    ]
    .into_iter()
    .filter_map(|(set, flag)| set.then_some(flag))
    .collect();
    if flags.is_empty() {
        "-".to_owned()
    } else {
        flags.join(",")
    }
}

/// `kage cookies list`.
pub(crate) async fn list(
    config: &Config,
    options: &ListOptions,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let domain = domain_of(options.domain.as_deref())?;
    let store = open(config).await?;
    let result = list_in(&store, options, domain.as_deref(), out).await;
    store.close().await;
    result
}

async fn list_in(
    store: &Store,
    options: &ListOptions,
    domain: Option<&str>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    known(store, options.proxy).await?;
    let cookies = store
        .http_cookies()
        .list_jars(options.proxy, domain, options.show_values)
        .await
        .context("cannot read the cookie jars")?;
    if options.show_values {
        audit(
            store,
            "cookies.show_values",
            options.proxy,
            json!({ "proxy": options.proxy, "domain": domain, "cookies": cookies.len() }),
        )
        .await;
    }
    if options.json {
        let documents: Vec<Value> = cookies.iter().map(document).collect();
        serde_json::to_writer_pretty(&mut *out, &json!({ "cookies": documents }))?;
        writeln!(out)?;
        return Ok(());
    }
    if cookies.is_empty() {
        writeln!(out, "no cookies stored")?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = cookies
        .iter()
        .map(|cookie| {
            vec![
                cookie.proxy.to_string(),
                cookie
                    .persona
                    .map_or_else(|| "-".to_owned(), |persona| persona.to_string()),
                cookie.domain.clone(),
                cookie.path.clone(),
                cookie.name.clone(),
                flags(cookie),
                cookie
                    .same_site
                    .map_or("-", |same_site| same_site.as_str())
                    .to_owned(),
                time(cookie.expires_at),
                time(Some(cookie.last_used_at)),
                cookie
                    .value
                    .clone()
                    .unwrap_or_else(|| format!("({} bytes, --show-values)", cookie.value_bytes)),
            ]
        })
        .collect();
    table(
        out,
        &[
            "PROXY",
            "PERSONA",
            "DOMAIN",
            "PATH",
            "NAME",
            "FLAGS",
            "SAMESITE",
            "EXPIRES",
            "LAST USED",
            "VALUE",
        ],
        &rows,
    )?;
    Ok(())
}

/// `kage cookies clear`: deletes the cookies of a proxy's jar, of a domain
/// in every jar, or of a domain in one jar, while no server runs.
pub(crate) async fn clear(
    config: &Config,
    options: &ClearOptions,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    if options.proxy.is_none() && options.domain.is_none() {
        bail!("say what to clear: --proxy <id>, --domain <domain>, or both");
    }
    let domain = domain_of(options.domain.as_deref())?;
    let store = open(config).await?;
    let result = clear_in(&store, options, domain.as_deref(), out).await;
    store.close().await;
    result
}

async fn clear_in(
    store: &Store,
    options: &ClearOptions,
    domain: Option<&str>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    known(store, options.proxy).await?;
    let Some(lock) = ServerLock::take(store)
        .await
        .context("cannot take the database's server lock")?
    else {
        bail!(SERVER_RUNS);
    };
    let cleared = store
        .http_cookies()
        .clear(options.proxy, domain)
        .await
        .context("cannot clear the cookies");
    if let Err(error) = lock.release().await {
        // Its session ends with the command anyway, and the lock with it.
        tracing::warn!(%error, "cannot give the server lock back");
    }
    let Cleared {
        cookies: deleted,
        assets,
    } = cleared?;
    let report = json!({
        "proxy": options.proxy, "domain": domain, "deleted": deleted, "assets_deleted": assets,
    });
    audit(store, "cookies.clear", options.proxy, report.clone()).await;
    if options.json {
        serde_json::to_writer_pretty(&mut *out, &report)?;
        writeln!(out)?;
    } else {
        let scope = match (options.proxy, domain) {
            (Some(proxy), Some(domain)) => format!("of {domain} in the jar of proxy {proxy}"),
            (Some(proxy), None) => format!("in the jar of proxy {proxy}"),
            (None, Some(domain)) => format!("of {domain} in every jar"),
            (None, None) => "in every jar".to_owned(),
        };
        let cookies = if deleted == 1 { "cookie" } else { "cookies" };
        writeln!(out, "deleted {deleted} {cookies} {scope}")?;
        if assets > 0 {
            let entries = if assets == 1 { "asset" } else { "assets" };
            writeln!(
                out,
                "forgot {assets} remembered {entries} of the same scope"
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::domain_of;

    #[test]
    fn a_domain_is_taken_as_the_jars_store_it() {
        assert_eq!(domain_of(None).unwrap(), None);
        assert_eq!(
            domain_of(Some(" .Shop.Example.ORG")).unwrap().as_deref(),
            Some("shop.example.org")
        );
        // As an address bar shows it, and as a listing does.
        for address in ["[2001:DB8:0::7]", "2001:db8::7", " 2001:db8:0:0::7 "] {
            assert_eq!(
                domain_of(Some(address)).unwrap().as_deref(),
                Some("2001:db8::7"),
                "{address}"
            );
        }
        for refused in [
            "",
            ".",
            "bücher.example",
            "https://example.org",
            "a b",
            "example.org:8080",
            "[2001:db8::7]:8080",
            "[2001:db8::7",
        ] {
            assert!(domain_of(Some(refused)).is_err(), "{refused:?}");
        }
    }
}
