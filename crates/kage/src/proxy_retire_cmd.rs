//! `kage proxy retire`: the live proxies that no list in force names, shown
//! and, on the operator's word, retired (F343, F344).
//!
//! Two things leave such proxies behind: a changed `proxies.provider`,
//! after which nothing syncs the former provider's, and a provider's list
//! that lost more than half of the pool, which no sync believes. Nothing
//! retires them by itself: a persona that ends does not come back, and both
//! can be a mistake (a key that went missing, a vendor's broken page).

use std::io::Write;

use anyhow::{Context, bail};
use kage_core::config::Config;
use kage_core::domain::{AuditOutcome, Proxy, ProxyProviderKind};
use kage_core::ids::ProxyId;
use kage_proxy::{ListRead, Unlisted};
use serde_json::{Value, json};

use crate::proxy_cmd::{Session, table};

/// What `kage proxy retire` was asked for.
#[derive(Debug, Clone, Default)]
pub(crate) struct RetireOptions {
    /// Only these proxies; every unlisted one when empty.
    pub(crate) ids: Vec<ProxyId>,
    /// Retire them, when they are this many.
    pub(crate) confirm: Option<usize>,
    /// One JSON document instead of a table.
    pub(crate) json: bool,
}

/// A proxy the command would retire, and what ends with it.
struct Leaving {
    proxy: Proxy,
    /// Why it can be retired.
    why: &'static str,
    /// Its persona.
    persona: Option<String>,
    /// The sites whose plain exit it is.
    sites: u64,
    /// The sites whose scout its persona is: their level 0 leaves through it
    /// where they have no plain exit of their own.
    scouted: u64,
}

impl Leaving {
    fn json(&self) -> Value {
        json!({
            "id": self.proxy.id,
            "provider": self.proxy.provider,
            "provider_ref": self.proxy.provider_ref,
            "host": self.proxy.host,
            "port": self.proxy.port,
            "state": self.proxy.state,
            "why": self.why,
            "persona": self.persona,
            "plain_exit_of": self.sites,
            "scout_of": self.scouted,
        })
    }
}

/// `kage proxy retire`.
pub(crate) async fn retire(
    config: &Config,
    options: &RetireOptions,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let session = Session::open(config).await?;
    let result = retire_in(&session, options, out).await;
    session.close().await;
    result
}

async fn retire_in(
    session: &Session,
    options: &RetireOptions,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let pool = &session.pool;
    let unlisted = pool.unlisted().await?;
    let left_out = left_out(&unlisted, &options.ids);
    let chosen = choose(session, unlisted, &options.ids).await?;
    let mut leaving = Vec::with_capacity(chosen.len());
    for (proxy, why) in chosen {
        let persona = session.store.personas().get_by_proxy(proxy.id).await?;
        let scouted = match &persona {
            Some(persona) => session.store.site_scouts().sites_of(persona.id).await?,
            None => 0,
        };
        leaving.push(Leaving {
            persona: persona.map(|persona| persona.id.to_string()),
            sites: session.store.site_exits().sites_of(proxy.id).await?,
            scouted,
            proxy,
            why,
        });
    }

    let retired = match options.confirm {
        None => None,
        Some(confirmed) if confirmed != leaving.len() => bail!(
            "refused: {} would be retired, not {confirmed}; nothing was changed. Look again \
             without --confirm",
            count(leaving.len(), "proxy", "proxies"),
        ),
        Some(_) => Some(retire_all(session, &leaving).await?),
    };

    if options.json {
        let document = json!({
            "provider": pool.provider_kind(),
            "proxies": leaving.iter().map(Leaving::json).collect::<Vec<_>>(),
            "left_out": left_out,
            "retired": retired,
        });
        serde_json::to_writer_pretty(&mut *out, &document).context("cannot write the result")?;
        return writeln!(out).context("cannot write the result");
    }
    say(
        out,
        pool.provider_kind(),
        &leaving,
        left_out.as_deref(),
        retired.as_deref(),
        &options.ids,
    )
    .context("cannot write the result")
}

/// What is not shown, and why.
fn left_out(unlisted: &Unlisted, ids: &[ProxyId]) -> Option<String> {
    if let ListRead::Failed(why) = &unlisted.list {
        return Some(format!(
            "the provider's list cannot be read, so nobody knows what it names and nothing can be \
             retired: {why}"
        ));
    }
    if !ids.is_empty() {
        return None;
    }
    let doubted = unlisted.gone.len() + unlisted.former.len();
    let twice = unlisted.also_listed.len();
    if unlisted.list == ListRead::Read(0) && doubted > 0 {
        Some(format!(
            "left out: {}, since the provider's list is empty, which looks like a mistake; name \
             the ids to retire them",
            count(doubted, "proxy", "proxies")
        ))
    } else if twice > 0 {
        Some(format!(
            "left out: {} of a former provider whose address the list names too; name the ids to \
             retire them",
            count(twice, "proxy", "proxies")
        ))
    } else {
        None
    }
}

/// The proxies that would be retired, each with why it can be: those named
/// by `ids`, else all but the ones [`left_out`] names. An id that no list
/// left out is refused with what it is instead.
async fn choose(
    session: &Session,
    unlisted: Unlisted,
    ids: &[ProxyId],
) -> anyhow::Result<Vec<(Proxy, &'static str)>> {
    let unread = matches!(unlisted.list, ListRead::Failed(_));
    let empty = unlisted.list == ListRead::Read(0);
    let because = |why| move |proxy| (proxy, why);
    let mut all: Vec<(Proxy, &'static str)> = unlisted
        .former
        .into_iter()
        .map(because("former_provider"))
        .chain(unlisted.gone.into_iter().map(because("not_listed")))
        .collect();
    if ids.is_empty() {
        if empty {
            all.clear();
        }
        return Ok(all);
    }
    all.extend(
        unlisted
            .also_listed
            .into_iter()
            .map(because("former_provider_and_listed")),
    );
    for id in ids {
        if all.iter().any(|(proxy, _)| proxy.id == *id) {
            continue;
        }
        match session.pool.get(*id).await? {
            None => bail!("there is no proxy {id}"),
            Some(proxy) if !proxy.state.is_live() => bail!("proxy {id} is retired already"),
            Some(proxy) if proxy.provider == ProxyProviderKind::Host => bail!(
                "refused: {id} is the host's own row; egress.mode and egress.direct.personas say \
                 how many there are"
            ),
            Some(_) if unread => bail!(
                "refused: the provider's list cannot be read, so whether it names {id} is not \
                 known"
            ),
            Some(_) => bail!(
                "refused: the list names {id}, and a retired one would come back with a new \
                 persona at the next sync; take it off the list, or see `kage proxy replace`"
            ),
        }
    }
    all.retain(|(proxy, _)| ids.contains(&proxy.id));
    Ok(all)
}

async fn retire_all(session: &Session, leaving: &[Leaving]) -> anyhow::Result<Vec<ProxyId>> {
    let proxies: Vec<Proxy> = leaving.iter().map(|one| one.proxy.clone()).collect();
    let result = session.pool.retire_unlisted(&proxies).await;
    let (outcome, details) = match &result {
        Ok(retired) => (AuditOutcome::Success, json!({ "retired": retired })),
        Err(error) => (
            AuditOutcome::Failure,
            json!({
                "asked": proxies.iter().map(|proxy| proxy.id).collect::<Vec<_>>(),
                "error": error.to_string(),
            }),
        ),
    };
    session.audit("proxy.retire", None, outcome, details).await;
    result.context("cannot retire the proxies; those before the failure are retired")
}

fn count(many: usize, one: &str, more: &str) -> String {
    format!("{many} {}", if many == 1 { one } else { more })
}

fn say(
    out: &mut impl Write,
    provider: Option<ProxyProviderKind>,
    leaving: &[Leaving],
    left_out: Option<&str>,
    retired: Option<&[ProxyId]>,
    ids: &[ProxyId],
) -> std::io::Result<()> {
    if !leaving.is_empty() {
        let rows: Vec<Vec<String>> = leaving
            .iter()
            .map(|one| {
                vec![
                    one.proxy.id.to_string(),
                    format!("{}:{}", one.proxy.host, one.proxy.port),
                    one.proxy.provider.to_string(),
                    one.why.replace('_', " "),
                    one.proxy.state.to_string(),
                    one.persona.clone().unwrap_or_else(|| "-".to_owned()),
                    one.sites.to_string(),
                    one.scouted.to_string(),
                ]
            })
            .collect();
        table(
            out,
            &[
                "ID",
                "HOST:PORT",
                "PROVIDER",
                "WHY",
                "STATE",
                "PERSONA",
                "PLAIN EXIT OF (SITES)",
                "SCOUT OF (SITES)",
            ],
            &rows,
        )?;
    }
    writeln!(
        out,
        "configured provider: {}",
        provider.map_or_else(|| "none".to_owned(), |kind| kind.to_string())
    )?;
    if let Some(left_out) = left_out {
        writeln!(out, "{left_out}")?;
    }
    if let Some(retired) = retired {
        return writeln!(
            out,
            "{} retired; a running server ends their personas at its next sweep \
             (personas.sweep_interval), and one that is down when it starts",
            count(retired.len(), "proxy", "proxies")
        );
    }
    if leaving.is_empty() {
        return writeln!(out, "nothing to retire");
    }
    let personas = leaving.iter().filter(|one| one.persona.is_some()).count();
    let mut named = ids.iter().map(ToString::to_string).collect::<Vec<_>>();
    named.push(format!("--confirm {}", leaving.len()));
    writeln!(
        out,
        "{} and {} would end, for good; nothing was changed. To retire them: kage proxy retire {}",
        count(leaving.len(), "proxy", "proxies"),
        count(personas, "persona", "personas"),
        named.join(" ")
    )
}
