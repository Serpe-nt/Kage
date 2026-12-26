//! Proxy lists a vendor serves at a URL (spec §7.1, F70): for a vendor that
//! has no API but a download link, which it keeps up to date.
//!
//! It lists and does nothing else ([`Capabilities::LIST_ONLY`]). Every
//! source is one URL and what the operator declares about the proxies in
//! it (country, locale, time zone, city): their personas are made from
//! that, as from a declared list's entries, and a geo lookup only verifies
//! it. What the list says is the vendor's word and not the operator's, so
//! the pool doubts one that lost more than half of its proxies.
//!
//! The request is plain wreq with an honest `User-Agent`, from the host's
//! own address (D60), over https, following no redirect and reading no
//! more than `list_url.max_bytes`. All sources are read or none is: a list
//! made of those that answered would retire the proxies of the others.
//!
//! **A source's URL is a secret**: it usually holds the token that opens
//! the list. Nothing here logs it or puts it into an error, wreq's own
//! error text included, which names the URL; a source is told by its name.

use std::time::Duration;

use async_trait::async_trait;
use http_body_util::BodyExt as _;
use jiff::Timestamp;
use kage_core::config::{ListSource, ListUrlConfig, StaticProxy};
use kage_core::domain::ProxyProviderKind;
use wreq::header::{ACCEPT, CONTENT_LENGTH, HeaderMap, TRANSFER_ENCODING};
use wreq::{StatusCode, Version};

use super::{Capabilities, ProviderError, ProviderProxy, ProxyProvider, Result};
use crate::rate::{TokenBucket, retry_after};

/// What the client calls itself: a vendor is not a target.
const USER_AGENT: &str = concat!("kage/", env!("CARGO_PKG_VERSION"));

/// Extra tries after a 429, a failed connection or a server error.
const RETRIES: u32 = 2;

/// First wait before another try; it doubles.
const RETRY_BASE: Duration = Duration::from_millis(500);

/// How long to stay away after a 429 that does not say.
const RATE_LIMIT_BACKOFF: Duration = Duration::from_mins(1);

/// Longest `Retry-After` that is honoured.
const MAX_RETRY_AFTER: Duration = Duration::from_hours(1);

/// Longest a sync waits for a source; beyond it the sync fails and the
/// next one asks again, if it may by then.
const MAX_WAIT: Duration = Duration::from_secs(30);

/// Serves the lists of the configured URLs. See the module documentation.
pub struct ListUrlProvider {
    client: wreq::Client,
    sources: Vec<(ListSource, TokenBucket)>,
    max_bytes: usize,
}

impl std::fmt::Debug for ListUrlProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self
            .sources
            .iter()
            .map(|(source, _)| source.name.as_str())
            .collect();
        f.debug_struct("ListUrlProvider")
            .field("sources", &names)
            .finish_non_exhaustive()
    }
}

impl ListUrlProvider {
    /// A provider over the configured sources, which trusts `anchors` (PEM,
    /// the operator's `http.ca_file`) besides the public authorities.
    ///
    /// # Errors
    ///
    /// Fails when no source is configured or the sources are malformed,
    /// `anchors` holds no valid PEM certificate, or the client cannot be
    /// built.
    pub fn from_config(config: &ListUrlConfig, anchors: Option<&[u8]>) -> Result<Self> {
        let sources = config
            .sources
            .as_ref()
            .ok_or_else(|| ProviderError::Setup("KAGE__LIST_URL__SOURCES is not set".to_owned()))?;
        let sources = ListSource::parse_all(sources.expose())
            .map_err(|error| ProviderError::Setup(error.to_string()))?;
        Self::new(sources, config, anchors)
    }

    /// A provider over the given sources, with the limits of `config`.
    ///
    /// # Errors
    ///
    /// As [`ListUrlProvider::from_config`], and for a source that is not
    /// https. Plain http is taken from this machine only, for a stand-in of
    /// a test; the configuration refuses even that.
    pub fn new(
        sources: Vec<ListSource>,
        config: &ListUrlConfig,
        anchors: Option<&[u8]>,
    ) -> Result<Self> {
        if let Some(source) = sources.iter().find(|source| !guarded(source)) {
            return Err(ProviderError::Setup(format!(
                "the url of the list {} must be https",
                source.name
            )));
        }
        let mut builder = wreq::Client::builder()
            // Directly, never through a proxy, and never through one named
            // in the environment (D60).
            .no_proxy()
            // A redirect would take the token, and the proxies' logins,
            // wherever it leads.
            .redirect(wreq::redirect::Policy::none())
            // As it is on the way: the header that tells the list's length
            // goes when the client unpacks it.
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .user_agent(USER_AGENT)
            .timeout(config.timeout.get())
            .connect_timeout(config.timeout.get());
        if let Some(anchors) = anchors {
            let roots = kage_http::client::public_roots_and(&[anchors])
                .map_err(|error| ProviderError::Setup(format!("http.ca_file: {error}")))?;
            builder = builder.tls_cert_store(roots);
        }
        let client = builder.build().map_err(|error| {
            ProviderError::Setup(format!("cannot build the HTTP client: {error}"))
        })?;
        Ok(Self {
            client,
            sources: sources
                .into_iter()
                .map(|source| {
                    let bucket = TokenBucket::for_rate(config.requests_per_minute);
                    (source, bucket)
                })
                .collect(),
            max_bytes: config.max_bytes,
        })
    }

    /// The proxies of one source, asked again after a failure that may pass.
    async fn read(&self, source: &ListSource, bucket: &TokenBucket) -> Result<Vec<StaticProxy>> {
        let mut attempt = 0;
        loop {
            while let Err(wait) = bucket.try_acquire() {
                if wait > MAX_WAIT {
                    return Err(ProviderError::RateLimited {
                        retry_after: wait,
                        list: Some(source.name.clone()),
                    });
                }
                tokio::time::sleep(wait).await;
            }
            let error = match self.fetch(source).await {
                Ok(text) => {
                    return source
                        .proxies(&text)
                        .map_err(|error| ProviderError::Decode(error.to_string()));
                }
                Err(error) => error,
            };
            tracing::warn!(list = %source.name, %error, "a proxy list could not be read");
            let again = match &error {
                ProviderError::RateLimited { retry_after, .. } => {
                    bucket.block_for(*retry_after);
                    true
                }
                ProviderError::Transport(_) => true,
                ProviderError::Status { status, .. } => *status >= 500,
                _ => false,
            };
            if !again || attempt >= RETRIES {
                return Err(error);
            }
            if !matches!(error, ProviderError::RateLimited { .. }) {
                tokio::time::sleep(RETRY_BASE.saturating_mul(2_u32.saturating_pow(attempt))).await;
            }
            attempt += 1;
        }
    }

    /// One request, and the text it brought.
    async fn fetch(&self, source: &ListSource) -> Result<String> {
        let name = &source.name;
        let failed = |error: &wreq::Error| {
            ProviderError::Transport(format!("the list {name}: {}", kind(error)))
        };
        let mut response = self
            .client
            .get(source.url.expose())
            .header(ACCEPT, "text/plain, */*")
            .send()
            .await
            .map_err(|error| failed(&error))?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                retry_after: retry_after(response.headers(), Timestamp::now())
                    .unwrap_or(RATE_LIMIT_BACKOFF)
                    .min(MAX_RETRY_AFTER),
                list: Some(name.clone()),
            });
        }
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(ProviderError::Unauthorized {
                status: status.as_u16(),
                list: Some(name.clone()),
            });
        }
        if status != StatusCode::OK {
            // Neither where a redirect leads nor what the body says: both
            // are the server's words and may repeat the token.
            let what = if status.is_redirection() {
                "a redirect is not followed; name the address the list is served at"
            } else {
                "no list was served"
            };
            return Err(ProviderError::Status {
                status: status.as_u16(),
                code: None,
                message: format!("the list {name}: {what}"),
            });
        }
        let end_is_told = end_is_told(response.version(), response.headers());
        let mut body = Vec::new();
        while let Some(frame) = response.frame().await {
            let frame = frame.map_err(|error| failed(&error))?;
            // A frame of trailers holds none of the body.
            let Some(chunk) = frame.data_ref() else {
                continue;
            };
            if body.len() + chunk.len() > self.max_bytes {
                return Err(ProviderError::Decode(format!(
                    "the list {name} is longer than list_url.max_bytes ({})",
                    self.max_bytes
                )));
            }
            body.extend_from_slice(chunk);
        }
        // Half a line can read as a whole one with another password. Whole
        // lines that are missing are what the pool's care is for.
        if !end_is_told && !body.ends_with(b"\n") {
            return Err(ProviderError::Decode(format!(
                "the list {name} may be cut: its server does not tell where it ends, and its \
                 last line is not ended"
            )));
        }
        String::from_utf8(body).map_err(|_| {
            ProviderError::Decode(format!(
                "the list {name} is not plain text (UTF-8, not compressed)"
            ))
        })
    }
}

/// Whether an answer says where it ends. Over HTTP/1 it may end where the
/// connection does, and then one that broke off looks like a whole one: so does
/// one whose last transfer coding is not `chunked`, whatever length it names
/// (RFC 9112, 6.3; F639).
fn end_is_told(version: Version, headers: &HeaderMap) -> bool {
    if !matches!(
        version,
        Version::HTTP_09 | Version::HTTP_10 | Version::HTTP_11
    ) {
        return true;
    }
    match headers.get_all(TRANSFER_ENCODING).iter().next_back() {
        Some(codings) => codings.to_str().is_ok_and(|codings| {
            let last = codings.rsplit(',').next().unwrap_or_default();
            last.trim().eq_ignore_ascii_case("chunked")
        }),
        None => headers.contains_key(CONTENT_LENGTH),
    }
}

/// Whether nobody on the way reads a source's URL and list.
fn guarded(source: &ListSource) -> bool {
    url::Url::parse(source.url.expose()).is_ok_and(|url| {
        url.scheme() == "https"
            || (url.scheme() == "http"
                && match url.host() {
                    Some(url::Host::Ipv4(address)) => address.is_loopback(),
                    Some(url::Host::Ipv6(address)) => address.is_loopback(),
                    _ => false,
                })
    })
}

/// What kind of failure it was. wreq's own text names the URL.
fn kind(error: &wreq::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection failed (name lookup, TCP or TLS)"
    } else {
        "request failed"
    }
}

#[async_trait]
impl ProxyProvider for ListUrlProvider {
    fn kind(&self) -> ProxyProviderKind {
        ProxyProviderKind::ListUrl
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::LIST_ONLY
    }

    async fn list(&self) -> Result<Vec<ProviderProxy>> {
        let mut listed: Vec<(usize, ProviderProxy)> = Vec::new();
        for (index, (source, bucket)) in self.sources.iter().enumerate() {
            for proxy in self.read(source, bucket).await? {
                let proxy = ProviderProxy::from(proxy);
                // One address would carry two personas, and which
                // declaration holds would be a matter of order.
                if let Some((other, _)) = listed
                    .iter()
                    .find(|(_, other)| other.provider_ref.eq_ignore_ascii_case(&proxy.provider_ref))
                {
                    return Err(ProviderError::Decode(format!(
                        "the list {} names a host and port that the list {} already named; \
                         every proxy needs its own",
                        source.name, self.sources[*other].0.name
                    )));
                }
                listed.push((index, proxy));
            }
        }
        Ok(listed.into_iter().map(|(_, proxy)| proxy).collect())
    }
}
