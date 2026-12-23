//! The live proxies no list in force names (F343, F344): those of a
//! provider that is no longer configured, and those the configured one's
//! list left out. The first are what a changed `proxies.provider` leaves
//! behind: nothing syncs them. The second leave by themselves after
//! `proxies.missing_syncs` syncs, but not where the list is doubted.
//!
//! An operator retires them (`kage proxy retire`); nothing here does so by
//! itself. A proxy that a former provider had and the new list names too is
//! neither: its row goes over to the new provider and keeps its id, and with
//! it its persona ([`Pool::to_carry_over`]).

use chrono::{DateTime, Utc};
use kage_core::domain::{Proxy, ProxyProviderKind, ProxyState};
use kage_core::ids::ProxyId;

use super::{Pool, PoolError, ReconcileReport};
use crate::provider::ProviderProxy;

/// What the reading of the provider's list came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListRead {
    /// No provider is configured: there is no list.
    NoProvider,
    /// It was read, and names this many proxies: none is what a list
    /// emptied by mistake looks like.
    Read(usize),
    /// It could not be read, and why.
    Failed(String),
}

/// The live proxies no list in force names.
#[derive(Debug, Clone, PartialEq)]
pub struct Unlisted {
    /// The list this was compared with. When it could not be read, nothing
    /// is known of any proxy, and the rest is empty.
    pub list: ListRead,
    /// Proxies of the configured provider its list does not hold: every one
    /// when it is empty.
    pub gone: Vec<Proxy>,
    /// Proxies of a provider that is not the configured one.
    pub former: Vec<Proxy>,
    /// Those of them whose address the list does name, and which no sync
    /// carries over: the pool has the proxy twice, or the list has another
    /// use for it, or it cannot be told which entry it is.
    pub also_listed: Vec<Proxy>,
}

/// How a list's entry fits a stored proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    /// Another address or user name.
    No,
    /// The same address; the stored login does not open.
    Perhaps,
    /// The same address and user name with another password.
    ByUser,
    /// The same address and login.
    Exactly,
}

impl Pool {
    /// Whether the proxy is of a provider that is no longer the configured
    /// one: nothing syncs it, and nobody is asked about it.
    pub fn is_former(&self, proxy: &Proxy) -> bool {
        proxy.provider != ProxyProviderKind::Host && self.provider_kind() != Some(proxy.provider)
    }

    /// The live proxies of a former provider ([`Self::is_former`]).
    pub(super) async fn former(&self) -> Result<Vec<Proxy>, PoolError> {
        let mut live = self.pooled_live().await?;
        live.retain(|proxy| self.is_former(proxy));
        Ok(live)
    }

    /// Reads the provider's list, changes nothing, and says which live
    /// proxies no list in force names. One the next sync carries over is
    /// not among them: the list names it.
    ///
    /// # Errors
    ///
    /// Fails when the store fails. A list that cannot be read is no error:
    /// [`Unlisted::list`] says so.
    pub async fn unlisted(&self) -> Result<Unlisted, PoolError> {
        let mut unlisted = Unlisted {
            list: ListRead::NoProvider,
            gone: Vec::new(),
            former: Vec::new(),
            also_listed: Vec::new(),
        };
        let Some(provider) = &self.provider else {
            unlisted.former = self.former().await?;
            return Ok(unlisted);
        };
        let listed = match provider.list().await {
            Ok(listed) => listed,
            Err(error) => {
                unlisted.list = ListRead::Failed(error.to_string());
                return Ok(unlisted);
            }
        };
        unlisted.list = ListRead::Read(listed.len());
        let former = self.former().await?;
        let live = self
            .store
            .proxies()
            .list_live(Some(provider.kind()))
            .await?;
        let kept: Vec<ProxyId> = listed
            .iter()
            .filter_map(|item| self.to_carry_over(&former, &live, &listed, item))
            .map(|proxy| proxy.id)
            .collect();
        (unlisted.also_listed, unlisted.former) = former
            .into_iter()
            .filter(|proxy| !kept.contains(&proxy.id))
            .partition(|proxy| {
                listed
                    .iter()
                    .any(|item| self.is_named(proxy, item) != Named::No)
            });
        unlisted.gone = live
            .into_iter()
            .filter(|proxy| {
                !listed
                    .iter()
                    .any(|item| item.provider_ref == proxy.provider_ref)
            })
            .collect();
        Ok(unlisted)
    }

    /// Retires proxies [`Self::unlisted`] returned, on an operator's word;
    /// their personas end with them. One that changed hands since is left
    /// alone. Returns those that were retired.
    ///
    /// # Errors
    ///
    /// Fails when the store fails; the ones before stay retired.
    pub async fn retire_unlisted(&self, proxies: &[Proxy]) -> Result<Vec<ProxyId>, PoolError> {
        let now = self.clock.now();
        let mut report = ReconcileReport::default();
        for proxy in proxies {
            self.retire(proxy, now, "operator", &mut report).await?;
        }
        Ok(report.retired.into_iter().map(|(id, _)| id).collect())
    }

    /// Whether `item` is `proxy`, as far as address and login tell.
    fn is_named(&self, proxy: &Proxy, item: &ProviderProxy) -> Named {
        if !proxy.host.eq_ignore_ascii_case(&item.host) || proxy.port != item.port {
            return Named::No;
        }
        match self.endpoint(proxy) {
            Err(_) => Named::Perhaps,
            Ok(stored) if stored.username.expose() != item.username.expose() => Named::No,
            Ok(stored) if stored.password.expose() != item.password.expose() => Named::ByUser,
            Ok(_) => Named::Exactly,
        }
    }

    /// The former provider's proxy that `item` of the configured one's list
    /// `listed` is: the one with the same address and login. Behind a
    /// gateway's one address every login is a proxy of its own, and some
    /// gateways tell them apart by the password, so one whose password alone
    /// differs is it only where no other proxy or item has that user name.
    /// `live` are the configured provider's proxies. `None` where the item
    /// has a row already: a pool that has the proxy twice from before stays
    /// so, since nothing is retired without the operator.
    ///
    /// Also `None` where the entry would turn a plain exit into a persona's
    /// proxy or the reverse, which is another use of the address, and where
    /// the stored login does not open.
    pub(super) fn to_carry_over<'a>(
        &self,
        former: &'a [Proxy],
        live: &[Proxy],
        listed: &[ProviderProxy],
        item: &ProviderProxy,
    ) -> Option<&'a Proxy> {
        let that_are = |how: Named| -> Vec<&'a Proxy> {
            former
                .iter()
                .filter(|proxy| self.is_named(proxy, item) == how)
                .collect()
        };
        let one = match (
            that_are(Named::Exactly).as_slice(),
            that_are(Named::ByUser).as_slice(),
        ) {
            ([one], _) => *one,
            ([], [one]) => {
                let claims = listed.iter().filter(|other| {
                    matches!(self.is_named(one, other), Named::Exactly | Named::ByUser)
                });
                (claims.count() == 1).then_some(*one)?
            }
            _ => return None,
        };
        let has_a_row = live.iter().any(|proxy| {
            proxy.provider_ref == item.provider_ref
                && proxy.host == item.host
                && proxy.port == item.port
        });
        let plain = self.provider_kind()?.declares_identity() && item.country.is_none();
        (!has_a_row && plain == one.undeclared()).then_some(one)
    }

    /// Gives a former provider's proxy to the configured one: the row keeps
    /// its id, its health and its persona, and takes over what the list says
    /// of it like any listed proxy.
    pub(super) async fn carry_over(
        &self,
        former: &Proxy,
        kind: ProxyProviderKind,
        item: &ProviderProxy,
        report: &mut ReconcileReport,
    ) -> Result<(), PoolError> {
        if !self.take_over(former, kind, item).await? {
            return Ok(());
        }
        tracing::info!(
            proxy = %former.id, from = %former.provider, to = %kind,
            "a proxy of the former provider is on the new one's list: it keeps its persona"
        );
        report.updated.push(former.id);
        Ok(())
    }

    /// Ends the replacements a former provider was asked for, once another
    /// one is configured (a key that is only missing comes back): nobody can
    /// follow them any more, and one in flight would hold up every other.
    /// Returns the proxies, which are back in `backoff`.
    pub(super) async fn end_former_replacements(
        &self,
        live: &[Proxy],
        now: DateTime<Utc>,
    ) -> Result<Vec<ProxyId>, PoolError> {
        let mut ended = Vec::new();
        for proxy in live
            .iter()
            .filter(|proxy| proxy.state == ProxyState::Replacing && self.is_former(proxy))
        {
            self.give_up(proxy, "its provider is no longer the configured one", now)
                .await?;
            ended.push(proxy.id);
        }
        Ok(ended)
    }

    /// Says at the start of the upkeep that the pool has proxies nothing
    /// syncs. Without a provider the server has said it of the whole pool.
    pub(super) async fn warn_of_former(&self) {
        if self.provider.is_none() {
            return;
        }
        match self.former().await {
            Ok(former) if !former.is_empty() => tracing::warn!(
                proxies = former.len(),
                "the pool has proxies of a provider that is no longer configured: they stay in \
                 use and nothing syncs them; `kage proxy retire` shows them and retires them"
            ),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "cannot read the pool"),
        }
    }
}
