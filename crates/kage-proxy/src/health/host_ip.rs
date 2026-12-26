//! The host's own public address, which the leak check compares every exit
//! address against (spec §7.4).
//!
//! It is read with one direct request, without a proxy, at start and then
//! hourly. The default endpoint is the proxy provider's own echo: the
//! provider sees the host's address on every API call and every proxy
//! connection anyway, so the lookup tells nobody anything new. It is one of
//! the few requests that leave the host directly (D60), and it goes to a
//! configured echo, never to a target.

use std::net::IpAddr;
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use jiff::Timestamp;

use super::probe::{GeoLookup, host_of, parse_geo, parse_ip};

/// What the lookup client calls itself.
const USER_AGENT: &str = concat!("kage/", env!("CARGO_PKG_VERSION"));

/// Longest answer an echo may send.
const MAX_BODY_BYTES: usize = 4 * 1024;

/// Why the host address could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostIpError {
    /// The HTTP client could not be built.
    #[error("cannot build the HTTP client: {0}")]
    Setup(String),
    /// The echo could not be reached.
    #[error("the echo could not be reached: {0}")]
    Transport(String),
    /// The echo answered with an error status.
    #[error("the echo answered HTTP {0}")]
    Status(u16),
    /// The echo's answer holds no address.
    #[error("the echo's answer holds no address")]
    NoAddress,
    /// The geo service's answer names no country.
    #[error("the geo service's answer names no country")]
    NoPlace,
}

/// The host's public address as last read.
pub struct HostIp {
    client: wreq::Client,
    url: String,
    current: RwLock<Option<(IpAddr, Timestamp)>>,
}

impl std::fmt::Debug for HostIp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostIp")
            .field("host", &host_of(&self.url))
            .field("learned_at", &self.learned_at())
            .finish_non_exhaustive()
    }
}

impl HostIp {
    /// A lookup against `url`. Nothing is read yet.
    ///
    /// # Errors
    ///
    /// Fails when the HTTP client cannot be built.
    pub fn new(url: impl Into<String>, timeout: Duration) -> Result<Self, HostIpError> {
        let client = wreq::Client::builder()
            // Directly, and never through a proxy named in the environment:
            // the point is to see the host's own address.
            .no_proxy()
            .user_agent(USER_AGENT)
            .redirect(wreq::redirect::Policy::none())
            .timeout(timeout)
            .connect_timeout(timeout)
            .build()
            .map_err(|error| HostIpError::Setup(error.to_string()))?;
        Ok(Self {
            client,
            url: url.into(),
            current: RwLock::new(None),
        })
    }

    /// A lookup with a fixed answer, for tests and for hosts whose address
    /// the operator knows.
    ///
    /// # Errors
    ///
    /// Fails when the HTTP client cannot be built.
    pub fn fixed(ip: IpAddr, at: Timestamp) -> Result<Self, HostIpError> {
        let host = Self::new("http://127.0.0.1:9/", Duration::from_secs(1))?;
        *host.current.write().unwrap_or_else(PoisonError::into_inner) = Some((ip, at));
        Ok(host)
    }

    /// The address as last read, if it ever was.
    pub fn current(&self) -> Option<IpAddr> {
        self.read().map(|(ip, _)| ip)
    }

    /// When the address was last read.
    pub fn learned_at(&self) -> Option<Timestamp> {
        self.read().map(|(_, at)| at)
    }

    fn read(&self) -> Option<(IpAddr, Timestamp)> {
        *self.current.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the address again. On failure the address read before stays in
    /// force: a stale address still catches a leak, no address catches none.
    ///
    /// # Errors
    ///
    /// Fails when the echo cannot be read; [`HostIp::current`] is unchanged
    /// then.
    pub async fn refresh(&self, now: Timestamp) -> Result<IpAddr, HostIpError> {
        let body = self
            .read_text(&self.url)
            .await?
            .ok_or(HostIpError::NoAddress)?;
        let ip = parse_ip(&body).ok_or(HostIpError::NoAddress)?;
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some((ip, now));
        Ok(ip)
    }

    /// Looks the host's own address up at `url`, a geo service such as
    /// `proxies.health.geo_url`, directly: the place of the host's
    /// personas under `egress.mode: direct` (spec §25).
    ///
    /// # Errors
    ///
    /// Fails when the service cannot be read or its answer names no
    /// country.
    pub async fn lookup(&self, url: &str) -> Result<GeoLookup, HostIpError> {
        let body = self.read_text(url).await?.ok_or(HostIpError::NoPlace)?;
        parse_geo(&body).ok_or(HostIpError::NoPlace)
    }

    /// The body of a `GET` of `url` as text; `None` when it is longer than
    /// an answer of these services ever is.
    async fn read_text(&self, url: &str) -> Result<Option<String>, HostIpError> {
        let response = self.client.get(url).send().await.map_err(unreached)?;
        let status = response.status();
        if !status.is_success() {
            return Err(HostIpError::Status(status.as_u16()));
        }
        let body = response.bytes().await.map_err(unreached)?;
        if body.len() > MAX_BODY_BYTES {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&body).into_owned()))
    }
}

/// What went wrong with a request. The client's own text names the whole URL,
/// which may hold the operator's token (F640).
fn unreached(error: wreq::Error) -> HostIpError {
    HostIpError::Transport(error.without_uri().to_string())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{HostIp, HostIpError};
    use crate::test_support::noon;

    #[test]
    fn nothing_is_known_before_the_first_read() {
        let host = HostIp::new("https://ipv4.webshare.io/", Duration::from_secs(5)).unwrap();

        assert_eq!(host.current(), None);
        assert_eq!(host.learned_at(), None);
    }

    #[test]
    fn a_fixed_address_is_known_at_once() {
        let host = HostIp::fixed("192.0.2.77".parse().unwrap(), noon()).unwrap();

        assert_eq!(host.current(), Some("192.0.2.77".parse().unwrap()));
        assert_eq!(host.learned_at(), Some(noon()));
    }

    #[tokio::test]
    async fn a_failed_read_keeps_the_address_read_before() {
        // Port 9 (discard) on loopback: nothing answers HTTP there.
        let host = HostIp::fixed("192.0.2.77".parse().unwrap(), noon()).unwrap();

        let error = host
            .refresh(noon() + jiff::SignedDuration::from_hours(1))
            .await
            .unwrap_err();

        assert!(matches!(error, HostIpError::Transport(_)), "{error}");
        assert_eq!(host.current(), Some("192.0.2.77".parse().unwrap()));
        assert_eq!(host.learned_at(), Some(noon()));
    }
}
