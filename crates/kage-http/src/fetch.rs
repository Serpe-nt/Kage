//! One fetch on the http path (spec §9): a navigation, its redirects, and
//! the response with its body.
//!
//! [`HttpClient::fetch`] sends a request the way the client's browser would
//! and follows redirects one hop at a time. Every hop
//!
//! - passes the SSRF guard again ([`kage_core::ssrf::RedirectChain`]) and,
//!   when the factory was given a resolver, has its name resolved and
//!   judged before it is asked for (`check_addresses`): a refused hop
//!   ends the fetch with [`HttpError::RedirectDenied`] and nothing fetched
//!   before it is returned;
//! - gets its own headers: the fetch metadata follow the whole chain, the
//!   `Referer` is cut down for the hop's origin, and the cookies are the
//!   ones a browser would send to that hop;
//! - stores the cookies its response sets.
//!
//! The body is read up to a cap; what lies beyond is dropped and the result
//! says so. The body returned is the content after `Content-Encoding` was
//! undone, as a browser hands it to a page.
//!
//! The http path never runs JavaScript and never pretends to (spec §9): a
//! `Refresh` header or a `<meta>` redirect is not followed.
//!
//! # Requests of a page's script
//!
//! A fetch is a navigation unless its [`FetchSpec::kind`] says it is a
//! `fetch()` or an `XMLHttpRequest`. Such a request has a page behind it,
//! named by the caller's `Referer`; without one it is refused, because
//! Kage never invents the page. It is sent as the browser sends it:
//!
//! - `Origin` whenever it is not a same-origin `GET` or `HEAD`; after a
//!   redirect that left an origin other than the page's for yet another
//!   one, `null`, as the Fetch standard says;
//! - cookies only to the page's own origin, and none are stored from
//!   another: the default of both APIs (`credentials: same-origin`). A
//!   redirect chain that left the page's origin carries none from there on,
//!   not even when it comes back;
//! - after the preflight a browser would send ([`crate::preflight`]), on
//!   the same connection, unless an earlier answer still permits the
//!   request. An answer that does not permit it, and a redirect from
//!   another origin that does not let the page follow, end the request
//!   ([`HttpError::CorsRefused`]);
//! - never from a page on `https` to plain `http`: such a request is
//!   refused ([`HttpError::MixedContent`]), and a redirect there is where
//!   the chain ends.
//!
//! That is Firefox. Chrome's preflight was not captured yet, so a request
//! it would ask about is refused ([`HttpError::PreflightRequired`]).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::header::{
    ACCEPT_LANGUAGE, CONNECTION, CONTENT_ENCODING, CONTENT_LANGUAGE, CONTENT_LENGTH,
    CONTENT_LOCATION, CONTENT_TYPE, COOKIE, HeaderMap, HeaderName, HeaderValue, LOCATION, REFERER,
    USER_AGENT,
};
use http::{Method, StatusCode, Uri, Version};
use kage_core::domain::{Header, Timing};
use kage_core::seed::Seed;
use kage_core::ssrf::{RedirectChain, SsrfDenial, SsrfPolicy, Target, check_resolved_with};
use tokio::time::Instant;
use url::{Url, form_urlencoded};
use wreq::http2::{StreamDependency, StreamId};

use crate::client::{HopResolver, HttpClient, HttpSettings};
use crate::coding;
use crate::cookies::{CookieContext, HopCookies};
use crate::error::{HttpError, Refusal, Stage, from_wreq};
use crate::headers::{
    self, CallerHeaders, FetchSite, HeaderOrder, HeaderPlan, Markup, PreflightPlan, RequestKind,
    Via,
};
use crate::preflight;
use crate::profile::Family;
use crate::reuse;
use crate::site;
use crate::subresources::SubresourceReport;
use crate::timing::{self, ConnectionSetup, Phases};

/// How much of a redirect's own body is read before the connection is
/// given up on, so that the connection can be used for the next hop.
const REDIRECT_BODY_BYTES: usize = 64 * 1024;

/// Which checks a URL and its redirect hops must pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Guard {
    /// A target a caller named: the SSRF guard checks the URL and every
    /// redirect hop (spec §19).
    Target(SsrfPolicy),
    /// An endpoint the operator configured, such as an echo of a health
    /// probe or of the self-test. It may be on this machine, so the guard
    /// does not apply. Never use this for a URL a caller supplied.
    OperatorEndpoint,
}

/// Who says whether the target of a redirect may be asked for, besides the
/// SSRF guard: a crawl's `deny` patterns, and who may read the site
/// (spec §14, F53). Kage knows them, the client follows the redirects: it
/// asks before every hop after the first address.
#[async_trait]
pub trait HopRules: Send + Sync + std::fmt::Debug {
    /// Whether the redirect target `url` may be asked for.
    ///
    /// # Errors
    ///
    /// Why it may not, as a stable name. The hop is not asked for and the
    /// fetch ends [`HttpError::HopRefused`].
    async fn may_ask(&self, url: &Url) -> Result<(), &'static str>;
}

/// Asks `rules` about hop `hop` of a chain. The first address (hop 0) is
/// whoever made the request's to judge.
pub(crate) async fn check_hop(
    rules: Option<&dyn HopRules>,
    url: &Url,
    hop: usize,
) -> Result<(), HttpError> {
    match rules {
        Some(rules) if hop > 0 => {
            rules
                .may_ask(url)
                .await
                .map_err(|reason| HttpError::HopRefused {
                    url: url.to_string(),
                    reason,
                })
        }
        _ => Ok(()),
    }
}

/// What to fetch.
#[derive(Debug, Clone)]
pub struct FetchSpec {
    /// The URL.
    pub url: Url,
    /// `GET`, `HEAD` or `POST`.
    pub method: Method,
    /// The caller's headers, checked against the denylist. A `Referer`
    /// names the page the request comes from and turns a typed navigation
    /// into a followed link.
    pub headers: Vec<(String, String)>,
    /// The request body.
    pub body: Option<Bytes>,
    /// What the request is: a navigation ([`RequestKind::Document`]), a
    /// `fetch()` or an `XMLHttpRequest`. The last two need a `Referer`.
    pub kind: RequestKind,
    /// Which checks the URL and its redirects must pass.
    pub guard: Guard,
    /// Longest the fetch may take; the client's setting when `None`.
    pub timeout: Option<Duration>,
    /// Read the body up to this many bytes; never more than the client's
    /// setting.
    pub max_body_bytes: Option<usize>,
    /// Redirect hops to follow; the client's setting when `None`.
    pub max_redirects: Option<usize>,
    /// Who says whether a redirect's target may be asked for; `None` for
    /// the guard alone.
    pub hop_rules: Option<Arc<dyn HopRules>>,
    /// Whether to fetch the page's own assets afterwards; the client's
    /// setting when `None`.
    pub fetch_subresources: Option<bool>,
    /// Seed of the pauses between the page and its assets. A fresh one is
    /// drawn and reported when `None`.
    pub seed: Option<Seed>,
}

impl FetchSpec {
    /// A `GET` of a caller's target, guarded by the SSRF policy.
    pub const fn get(url: Url, policy: SsrfPolicy) -> Self {
        Self {
            url,
            method: Method::GET,
            headers: Vec::new(),
            body: None,
            kind: RequestKind::Document,
            guard: Guard::Target(policy),
            timeout: None,
            max_body_bytes: None,
            max_redirects: None,
            hop_rules: None,
            fetch_subresources: None,
            seed: None,
        }
    }

    /// A `GET` of an endpoint the operator configured. Redirects are not
    /// followed and assets are not fetched: an echo has no reason for
    /// either.
    pub const fn operator_get(url: Url) -> Self {
        Self {
            url,
            method: Method::GET,
            headers: Vec::new(),
            body: None,
            kind: RequestKind::Document,
            guard: Guard::OperatorEndpoint,
            timeout: None,
            max_body_bytes: None,
            max_redirects: Some(0),
            hop_rules: None,
            fetch_subresources: Some(false),
            seed: None,
        }
    }

    /// The same fetch with one more caller header.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// One request that was sent, and what came back for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    /// The URL requested.
    pub url: Url,
    /// The response status.
    pub status: u16,
    /// `h2` or `http/1.1`.
    pub http_version: &'static str,
    /// The `Location` of a redirect; `None` for the final response.
    pub location: Option<String>,
    /// What opening the connection cost, when one was opened.
    pub setup: ConnectionSetup,
    /// From sending the request to the response headers.
    pub waited: Duration,
}

/// The result of a fetch.
#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    /// The status of the final response.
    pub status: u16,
    /// The URL of the final response.
    pub final_url: Url,
    /// `h2` or `http/1.1`, of the final response.
    pub http_version: &'static str,
    /// The final response's headers, in the order received.
    pub headers: Vec<Header>,
    /// The body after `Content-Encoding` was undone, up to the cap.
    pub body: Bytes,
    /// Whether the body was longer than the cap and is cut off.
    pub truncated: bool,
    /// Every request sent, the final one last.
    pub hops: Vec<Hop>,
    /// Whether a redirect led from `https` to plain `http`.
    pub downgraded: bool,
    /// Time per phase. `connect_ms` and `tls_ms` add up the connections
    /// the hops opened and are `None` when every hop found one open;
    /// `ttfb_ms` runs from the start of the fetch to the headers of the
    /// final response; `total_ms` to the end of its body. There is no
    /// `dns_ms`: the proxy resolves the target, inside `connect_ms`.
    pub timing: Timing,
    /// What subresource emulation did; `None` when it was off or the
    /// response was not a page.
    pub subresources: Option<SubresourceReport>,
    /// The body as text, decoded once at its first use and shared by the
    /// clones (F213); a new `Fetched` starts with `TextCache::default()`.
    pub text_cache: TextCache,
}

/// The text of a [`Fetched`] body and its encoding, decoded at the first
/// use and kept: the subresource emulation, the classifier and the reader
/// of a page each read it, and each decoded it again (F213). It says
/// nothing of the response: two caches always compare equal. It holds the
/// text of the body it was filled from; a body changed afterwards is
/// decoded on its own, never read from it.
#[derive(Clone, Default)]
pub struct TextCache(Arc<OnceLock<DecodedBody>>);

/// What a [`TextCache`] keeps: which body it was decoded from, the text,
/// and the encoding.
struct DecodedBody {
    /// Where the body's bytes were and how many, when they were decoded.
    of: (usize, usize),
    text: String,
    encoding: &'static encoding_rs::Encoding,
}

impl std::fmt::Debug for TextCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextCache")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl PartialEq for TextCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Fetched {
    /// The first value of a response header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.as_str())
    }

    /// The `Content-Type` a browser reads the response by, of several lines
    /// too ([`crate::content_type::content_type_of`]).
    pub fn content_type(&self) -> Option<std::borrow::Cow<'_, str>> {
        crate::content_type::content_type_of(&self.headers)
    }

    /// The redirects that led to the final response.
    pub fn redirects(&self) -> &[Hop] {
        &self.hops[..self.hops.len().saturating_sub(1)]
    }

    /// The body as text, read in the encoding a browser would take for it
    /// ([`crate::charset::decode_from`]: its byte order mark, the `charset`
    /// of its `Content-Type`, its `<meta>`, the detector's guess for the
    /// site). Bytes that are not valid in that encoding are replaced. Until
    /// F100 every body was read as UTF-8.
    pub fn text(&self) -> String {
        self.decoded().0
    }

    /// The body as text ([`Fetched::text`]) and the encoding it was read
    /// in: the document's encoding, in which a link's query is written
    /// (F161).
    pub fn decoded(&self) -> (String, &'static encoding_rs::Encoding) {
        let (text, encoding) = self.decoded_ref();
        (text.into_owned(), encoding)
    }

    /// [`Fetched::decoded`] without a copy: the text decoded at the first
    /// call is lent from [`Fetched::text_cache`].
    pub fn decoded_ref(&self) -> (std::borrow::Cow<'_, str>, &'static encoding_rs::Encoding) {
        let of = (self.body.as_ptr().addr(), self.body.len());
        let kept = self.text_cache.0.get_or_init(|| self.decode_now(of));
        if kept.of == of {
            return (std::borrow::Cow::Borrowed(&kept.text), kept.encoding);
        }
        let fresh = self.decode_now(of);
        (std::borrow::Cow::Owned(fresh.text), fresh.encoding)
    }

    fn decode_now(&self, of: (usize, usize)) -> DecodedBody {
        // A body cut at `max_body_bytes` ends at its last whole character
        // (QA round three's extract-08).
        let decoded = crate::charset::decode_cut_from(
            Some(&self.final_url),
            self.content_type().as_deref(),
            &self.body,
            self.truncated,
        );
        DecodedBody {
            of,
            text: decoded.text.into_owned(),
            encoding: decoded.encoding,
        }
    }
}

/// Whether the answer to a plain `http://` request is the proxy's: a 407
/// with the `Proxy-Authenticate` a proxy that asks for credentials sends
/// (RFC 9110 §15.5.8, §11.7.1). A 407 without it is the site's own answer,
/// returned as `ok` with its status like any other 4xx (spec §8.3; QA round
/// one's policy-11, F143). Through a tunnel only the site answers.
pub(crate) fn proxy_asked(url: &Url, status: StatusCode, headers: &HeaderMap) -> bool {
    url.scheme() == "http"
        && status == StatusCode::PROXY_AUTHENTICATION_REQUIRED
        && headers.contains_key(http::header::PROXY_AUTHENTICATE)
}

/// The URLs of a fetch, hop by hop, with the checks its guard asks for.
pub(crate) enum Trail {
    Guarded(RedirectChain),
    Open { hops: Vec<Url>, max: usize },
}

impl Trail {
    pub(crate) fn start(url: &Url, guard: &Guard, max: usize) -> Result<Self, HttpError> {
        match guard {
            Guard::Target(policy) => RedirectChain::start(url, policy, max)
                .map(Self::Guarded)
                .map_err(HttpError::Denied),
            Guard::OperatorEndpoint => {
                if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
                    return Err(HttpError::InvalidUrl(url.to_string()));
                }
                Ok(Self::Open {
                    hops: vec![url.clone()],
                    max,
                })
            }
        }
    }

    pub(crate) fn current(&self) -> &Url {
        match self {
            Self::Guarded(chain) => chain.current(),
            // `hops` always holds the first URL.
            Self::Open { hops, .. } => &hops[hops.len() - 1],
        }
    }

    pub(crate) fn redirects(&self) -> usize {
        match self {
            Self::Guarded(chain) => chain.redirects(),
            Self::Open { hops, .. } => hops.len() - 1,
        }
    }

    /// The first hop that left `https` for `http`: its number in the
    /// chain (1 for the first redirect) and the addresses on either side.
    pub(crate) fn downgrade(&self) -> Option<(usize, &Url, &Url)> {
        let urls: Vec<&Url> = match self {
            Self::Guarded(chain) => chain.hops().iter().map(|hop| &hop.url).collect(),
            Self::Open { hops, .. } => hops.iter().collect(),
        };
        urls.windows(2)
            .enumerate()
            .find(|(_, pair)| pair[0].scheme() == "https" && pair[1].scheme() == "http")
            .map(|(at, pair)| (at + 1, pair[0], pair[1]))
    }

    /// Whether the chain left `https` for `http`; a downgrade that was
    /// followed, as a browser follows it, is recorded (spec §9, QA round
    /// three's level0-05): kage's log names the hop and the hosts, never the
    /// addresses, whose paths and queries may be the caller's.
    pub(crate) fn note_downgrade(&self) -> bool {
        let Some((hop, from, to)) = self.downgrade() else {
            return false;
        };
        tracing::info!(
            hop,
            from_host = %from.host_str().unwrap_or_default(),
            to_host = %to.host_str().unwrap_or_default(),
            "a redirect of the http path downgraded https to http; it was followed, as a browser follows it"
        );
        true
    }

    pub(crate) fn follow(&mut self, location: &str) -> Result<Url, HttpError> {
        match self {
            Self::Guarded(chain) => match chain.follow(location) {
                Ok(next) => Ok(next.clone()),
                Err(denied) => Err(match denied.reason {
                    SsrfDenial::TooManyRedirects(max) => HttpError::TooManyRedirects {
                        max,
                        location: denied.location,
                    },
                    _ => HttpError::RedirectDenied(denied),
                }),
            },
            Self::Open { hops, max } => {
                if hops.len() > *max {
                    return Err(HttpError::TooManyRedirects {
                        max: *max,
                        location: location.trim().to_owned(),
                    });
                }
                let next = hops[hops.len() - 1]
                    .join(location.trim())
                    .ok()
                    .filter(|next| matches!(next.scheme(), "http" | "https"))
                    .ok_or_else(|| HttpError::InvalidUrl(location.trim().to_owned()))?;
                hops.push(next.clone());
                Ok(next)
            }
        }
    }
}

/// One request to send.
pub(crate) struct Outgoing<'a> {
    pub kind: RequestKind,
    /// How the page's markup asks for it.
    pub markup: Markup,
    pub method: &'a Method,
    pub url: &'a Url,
    pub site: FetchSite,
    /// The page the request comes from.
    pub referrer: Option<&'a Url>,
    /// The request names no origin but `null`: a request of CORS whose
    /// redirect chain crossed origins twice.
    pub opaque_origin: bool,
    /// How a script's request or an asset's came to this address.
    pub via: Via,
    /// Whether the request before it just left an HTTP/1.1 connection to
    /// this origin open, which this one goes out on.
    pub follows: bool,
    /// Whether cookies are sent with the request and stored from its
    /// response. A script's request to another origin carries none, nor
    /// does an asset's of CORS that does not ask for them.
    pub credentials: bool,
    pub body: Option<Bytes>,
    pub caller: &'a CallerHeaders,
    pub conditional: &'a [(HeaderName, HeaderValue)],
    /// When the fetch this request belongs to began, for error messages.
    pub started: Instant,
    pub deadline: Instant,
}

impl Outgoing<'_> {
    /// The origin the request says it comes from.
    pub(crate) fn origin(&self) -> Option<String> {
        if self.opaque_origin {
            Some("null".to_owned())
        } else {
            self.referrer.map(site::serialize_origin)
        }
    }

    /// The `Referer` the request carries. Once a script's request left its
    /// page's origin it names no more than that origin, also back home.
    fn referer(&self) -> Option<String> {
        let page = self.referrer?;
        let referer = site::referer_for(page, self.url)?;
        Some(if self.via == Via::RedirectAcross {
            format!("{}/", site::serialize_origin(page))
        } else {
            referer
        })
    }

    /// Which cookies the request is given. A cookie counts as sent to its own
    /// site unless a page of another site caused this request; a redirect
    /// chain does not change that.
    fn cookies(&self) -> CookieContext {
        CookieContext {
            same_site: self
                .referrer
                .is_none_or(|page| site::same_site(page, self.url)),
            top_level_navigation: self.kind == RequestKind::Document,
            safe_method: matches!(*self.method, Method::GET | Method::HEAD),
        }
    }
}

/// A response whose headers have arrived.
pub(crate) struct Incoming {
    pub response: wreq::Response,
    pub setup: ConnectionSetup,
    pub waited: Duration,
}

/// What becomes of a request of CORS, a script's or an asset's, on its way
/// through redirects.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Chain {
    /// The request left its page's origin, here or on an earlier hop:
    /// from there on it is a request across origins, wherever it goes.
    pub crossed: bool,
    /// It left an origin that was not its page's for yet another one.
    pub opaque: bool,
    pub via: Via,
}

impl Chain {
    pub(crate) fn start(page: Option<&Url>, target: &Url) -> Self {
        Self {
            crossed: page.is_some_and(|page| !site::same_origin(page, target)),
            ..Self::default()
        }
    }

    pub(crate) fn follow(&mut self, page: &Url, from: &Url, to: &Url) {
        self.opaque |= !site::same_origin(from, to) && !site::same_origin(page, from);
        self.crossed |= !site::same_origin(page, to);
        self.via = if self.crossed {
            Via::RedirectAcross
        } else {
            Via::Redirect
        };
    }
}

/// The response a fetch ended on, and what the hops to it added up to.
struct Arrived {
    response: wreq::Response,
    /// From the start of the fetch to this response's headers.
    first_byte: Duration,
    /// The method of the final request: a redirect can turn a POST into a
    /// GET.
    method: Method,
    hops: Vec<Hop>,
    connect: Option<Duration>,
    tls: Option<Duration>,
}

pub(crate) const fn version_name(version: Version) -> &'static str {
    match version {
        Version::HTTP_2 => "h2",
        Version::HTTP_3 => "h3",
        Version::HTTP_10 => "http/1.0",
        _ => "http/1.1",
    }
}

/// The caller's headers that go on when a redirect leads to another origin:
/// the ones known to carry no credential. Any other name may be one
/// (`X-Api-Key`, a site's own token header) and stays with the origin it was
/// given for.
const CARRIED_ACROSS_ORIGINS: [&str; 9] = [
    "accept",
    "cache-control",
    "content-language",
    "content-type",
    "dnt",
    "pragma",
    "range",
    "referer",
    "x-requested-with",
];

/// Whether a caller's header of this name goes on to another origin than the
/// one it was given for, at level 1: only one known to carry no credential
/// does. A redirect and the pages of a crawl keep to the same names. Level 0
/// has a rule of its own, [`carried_across_origins_plain`].
pub fn carried_across_origins(name: &str) -> bool {
    CARRIED_ACROSS_ORIGINS
        .iter()
        .any(|carried| name.eq_ignore_ascii_case(carried))
}

/// [`carried_across_origins`] for level 0 (F307), a redirect and the pages of
/// a crawl alike. A caller's `User-Agent` and `Accept-Language` go on too:
/// neither is a secret, and at level 1 both are the persona's. A caller's
/// `Referer` stays behind: level 1 cuts it down to what a browser would send,
/// and a plain client sends it whole.
pub fn carried_across_origins_plain(name: &str) -> bool {
    let is = |other: HeaderName| name.eq_ignore_ascii_case(other.as_str());
    is(USER_AGENT) || is(ACCEPT_LANGUAGE) || (carried_across_origins(name) && !is(REFERER))
}

/// What goes on of a caller's headers to another origin than the one they
/// were given for: nothing that could be a credential, whatever the denylist
/// let through (D50).
fn across_origins(caller: CallerHeaders) -> CallerHeaders {
    let left_behind: Vec<HeaderName> = caller
        .names()
        .filter(|name| !carried_across_origins(name.as_str()))
        .cloned()
        .collect();
    left_behind
        .iter()
        .fold(caller, |caller, name| caller.without(name))
}

/// Whether a page's script may not ask for `target` at all: one on `https`
/// is kept from plain `http`, preflight or none, as captured. A page on
/// plain `http` is not, on this machine either.
fn is_mixed(page: &Url, target: &Url) -> bool {
    page.scheme() == "https" && !site::is_trustworthy(target)
}

/// Whether a browser family's http client can send a script's request: every
/// header has its place, and a preflight, if there is to be one, can be sent.
/// The client checks the same before it sends anything.
///
/// # Errors
///
/// [`HttpError::Header`] for a header without a place,
/// [`HttpError::MixedContent`] and [`HttpError::PreflightRequired`].
pub fn check_script(
    family: Family,
    kind: RequestKind,
    page: &Url,
    (target, method, has_body): (&Url, &Method, bool),
    caller: &CallerHeaders,
) -> Result<(), HttpError> {
    headers::check_scripted(family, kind, has_body, caller)?;
    if is_mixed(page, target) {
        return Err(HttpError::MixedContent {
            method: method.to_string(),
        });
    }
    check_preflight(family, page, target, method, caller)
}

/// Refuses a script's request that needs a preflight the http path cannot
/// send as the browser does: every one of Chrome, whose preflight was not
/// captured.
///
/// # Errors
///
/// [`HttpError::PreflightRequired`], saying why it cannot be sent.
fn check_preflight(
    family: Family,
    page: &Url,
    target: &Url,
    method: &Method,
    caller: &CallerHeaders,
) -> Result<(), HttpError> {
    if family != Family::Chrome
        || site::same_origin(page, target)
        || preflight::names_to_ask_about(caller).is_empty()
    {
        return Ok(());
    }
    Err(HttpError::PreflightRequired {
        reason: "no capture says how this browser sends it",
        method: method.to_string(),
    })
}

/// The address check of the SSRF guard (spec §19) for the hop a trail
/// points at: the hop's name is resolved with `resolver`, and the hop is
/// refused when any of its addresses lies in a denied range or when it has
/// none. A name the resolver cannot look up counts as one with no address:
/// a hop nobody can resolve is not asked for. Nothing is looked up without
/// a resolver (the proxy resolves then; see [`HopResolver`]), for a literal
/// address (judged by the URL already) or for an operator's endpoint.
///
/// Both clients of the http path run it before every request they send,
/// the persona's and the plain one of level 0, so that a redirect hop is
/// judged before it is asked for, as the first URL is. A refused hop ends
/// the fetch; nothing of the hop is requested, read, returned or kept.
pub(crate) async fn check_addresses(
    resolver: Option<&dyn HopResolver>,
    trail: &Trail,
) -> Result<(), HttpError> {
    let (Some(resolver), Trail::Guarded(chain)) = (resolver, trail) else {
        return Ok(());
    };
    let Some(name) = chain.target().name() else {
        return Ok(());
    };
    check_target_addresses(resolver, chain.target())
        .await
        .map_err(|reason| {
            let hop = chain.redirects();
            tracing::info!(
                host = name,
                hop,
                %reason,
                "the SSRF guard refused a hop of the http path by its addresses"
            );
            if hop == 0 {
                HttpError::Denied(reason)
            } else {
                HttpError::RedirectDenied(chain.denied(reason))
            }
        })
}

/// The address check of the SSRF guard (spec §19) for one target the URL
/// check let through: its name is resolved with `resolver`, and it is
/// refused when any of its addresses lies in a denied range or when it has
/// none. A name the resolver cannot look up counts as one with no address
/// (F98). A literal address was judged by the URL already and is not
/// looked up.
///
/// The http path runs it on every hop before the hop is asked for
/// ([`check_addresses`]); the browser path runs the same function on every
/// hop of a navigation's chain and of a flow's pages after the fact (F57),
/// so that both roads judge a name by the same rule.
///
/// # Errors
///
/// The guard's refusal: [`SsrfDenial::Address`] or
/// [`SsrfDenial::Unresolved`].
pub async fn check_target_addresses(
    resolver: &dyn HopResolver,
    target: &Target,
) -> Result<(), SsrfDenial> {
    let Some(name) = target.name() else {
        return Ok(());
    };
    let addresses = match resolver.resolve(name).await {
        Ok(addresses) => addresses,
        Err(reason) => {
            tracing::debug!(host = name, reason, "a name could not be looked up");
            Vec::new()
        }
    };
    // A name the operator listed for the host's own connection may resolve
    // into the operator's networks, as the forwarder lets it (F181).
    check_resolved_with(target, &addresses, resolver.may_be_private(name))
}

pub(crate) fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn add(total: Option<Duration>, part: Option<Duration>) -> Option<Duration> {
    match (total, part) {
        (Some(total), Some(part)) => Some(total + part),
        (total, part) => total.or(part),
    }
}

/// Where a redirect points, for the statuses a browser follows.
pub(crate) fn redirect_location(response: &wreq::Response) -> Option<String> {
    let status = response.status();
    let follows = matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    );
    if !follows {
        return None;
    }
    let text = location_text(response.headers().get(LOCATION)?);
    (!text.is_empty()).then_some(text)
}

/// A `Location` as text. One that is no UTF-8 (an old site's Latin-1) keeps
/// its bytes, each past ASCII percent-encoded, as Chrome and Firefox ask for
/// them: read any other way it is an address the site does not have.
pub(crate) fn location_text(value: &HeaderValue) -> String {
    let bytes = value.as_bytes();
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.trim().to_owned();
    }
    let mut text = String::with_capacity(bytes.len() + 8);
    for byte in bytes.trim_ascii() {
        if byte.is_ascii() {
            text.push(char::from(*byte));
        } else {
            text.extend(form_urlencoded::byte_serialize(std::slice::from_ref(byte)));
        }
    }
    text
}

/// Reads a body up to `cap` bytes, its codings undone. The flag says whether
/// more was there.
pub(crate) async fn read_body(
    response: wreq::Response,
    cap: usize,
    started: Instant,
    deadline: Instant,
) -> Result<(Bytes, bool), HttpError> {
    match tokio::time::timeout_at(deadline, coding::read(response, cap)).await {
        Err(_) => Err(HttpError::Timeout {
            stage: Stage::ReadingBody,
            after: started.elapsed(),
        }),
        Ok(Ok(read)) => Ok(read),
        Ok(Err(error)) => Err(
            match error.get_ref().and_then(|inner| inner.downcast_ref()) {
                Some(broke) => from_wreq(broke, Stage::ReadingBody, started.elapsed()),
                None => HttpError::Body("the transfer broke off or the content coding is invalid"),
            },
        ),
    }
}

/// What a refusal's answer was.
fn refusal(url: &Url, response: &wreq::Response) -> Refusal {
    Refusal {
        url: url.clone(),
        status: response.status().as_u16(),
        headers: crate::plain::headers_of(response),
    }
}

/// Reads what is left of a short response nobody wants, for as long as its
/// connection is worth it ([`reuse::worth_reading_until`]). Whether that
/// leaves an HTTP/1.1 connection for the next request to the same origin;
/// one of HTTP/2 is shared and needs no waiting for.
pub(crate) async fn drained(
    response: wreq::Response,
    started: Instant,
    deadline: Instant,
    settings: &HttpSettings,
) -> bool {
    let closes = response.headers().get_all(CONNECTION).iter().any(|value| {
        value
            .as_bytes()
            .split(|byte| *byte == b',')
            .any(|option| option.trim_ascii().eq_ignore_ascii_case(b"close"))
    });
    let keeps = response.version() == Version::HTTP_11 && !closes;
    let until = reuse::worth_reading_until(deadline, settings.connect_timeout);
    let read = read_body(response, REDIRECT_BODY_BYTES, started, until).await;
    keeps && matches!(read, Ok((_, false)))
}

/// Whether a redirect of this status makes a `GET` without a body of the
/// request: 301, 302 and 303 of a `POST`. A `GET` and a `HEAD` go on with
/// the headers they had, and 307 and 308 repeat any request as it was. At
/// level 0 as at level 1.
pub(crate) fn continues_as_get(status: StatusCode, method: &Method) -> bool {
    *method == Method::POST
        && matches!(
            status,
            StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER
        )
}

/// The body a request goes out with. The client under this one sends a
/// request again by itself, on a new connection, when the site turned its
/// stream away or closed the connection on it, if it has a copy of the
/// request. A `POST` is sent once (F628), so its body, or that it has none, is
/// one that cannot be copied; its length is told as any body's is.
pub(crate) fn body_of(method: &Method, body: Option<Bytes>) -> Option<wreq::Body> {
    if *method == Method::POST {
        let once = http_body_util::Full::new(body.unwrap_or_default());
        return Some(wreq::Body::wrap(once));
    }
    body.map(wreq::Body::from)
}

/// A caller's headers once a redirect turned its `POST` into a `GET`: what
/// described the body goes with it.
pub(crate) fn without_body_headers(caller: CallerHeaders) -> CallerHeaders {
    [
        CONTENT_TYPE,
        CONTENT_ENCODING,
        CONTENT_LANGUAGE,
        CONTENT_LOCATION,
    ]
    .iter()
    .fold(caller, |caller, name| caller.without(name))
}

fn uri_of(url: &Url) -> Result<Uri, HttpError> {
    url.as_str()
        .parse()
        .map_err(|_| HttpError::InvalidUrl(url.to_string()))
}

impl HttpClient {
    /// Fetches a URL as the client's browser would navigate to it.
    ///
    /// Cookies the responses set are kept and saved even when the fetch
    /// then fails, as a browser keeps them.
    ///
    /// # Errors
    ///
    /// Fails when a header or the URL is refused, a redirect hop is refused
    /// or one too many, the time runs out, or the exchange breaks. A
    /// response with an error status is not an error: it is returned.
    pub async fn fetch(&self, spec: &FetchSpec) -> Result<Fetched, HttpError> {
        self.fetch_traced(spec, &mut Vec::new()).await
    }

    /// [`Self::fetch`], with every address a request was sent to pushed onto
    /// `asked`, in order, the one that failed included: the first URL and
    /// each redirect hop. A failure does not say where it happened; this
    /// does (F102: a hop the forwarder refused under `egress.mode: direct`).
    ///
    /// # Errors
    ///
    /// As [`Self::fetch`].
    pub async fn fetch_traced(
        &self,
        spec: &FetchSpec,
        asked: &mut Vec<Url>,
    ) -> Result<Fetched, HttpError> {
        let outcome = self.navigate(spec, asked).await;
        self.persist().await;
        outcome
    }

    /// Whether the page's assets are wanted too; then the stored cache is
    /// read before the page is asked for, so that the site sees no pause
    /// between the two.
    async fn ready_for_assets(&self, spec: &FetchSpec) -> bool {
        let wants = spec.kind == RequestKind::Document
            && spec.method != Method::HEAD
            && spec
                .fetch_subresources
                .unwrap_or(self.settings.fetch_subresources);
        if wants {
            self.read_assets().await;
        }
        wants
    }

    async fn navigate(&self, spec: &FetchSpec, asked: &mut Vec<Url>) -> Result<Fetched, HttpError> {
        if !matches!(spec.method, Method::GET | Method::HEAD | Method::POST) {
            return Err(HttpError::Method(spec.method.to_string()));
        }
        // Only a navigation and a script's request are a caller's to ask
        // for; a page's own assets are fetched by the emulation.
        if !(spec.kind == RequestKind::Document || spec.kind.is_scripted()) {
            return Err(HttpError::Kind(spec.kind.dest()));
        }
        let caller = CallerHeaders::parse(&spec.headers)?;
        let referrer = match caller.referer() {
            None => None,
            Some(text) => Some(
                Url::parse(text)
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
                    .ok_or_else(|| HttpError::InvalidReferer(text.to_owned()))?,
            ),
        };
        if spec.kind.is_scripted() {
            let Some(page) = &referrer else {
                return Err(HttpError::InitiatorRequired);
            };
            let family = self.identity.family();
            let sent = (&spec.url, &spec.method, spec.body.is_some());
            check_script(family, spec.kind, page, sent, &caller)?;
        }
        let max_redirects = spec.max_redirects.unwrap_or(self.settings.max_redirects);
        let cap = spec
            .max_body_bytes
            .unwrap_or(self.settings.max_body_bytes)
            .min(self.settings.max_body_bytes);
        let mut trail = Trail::start(&spec.url, &spec.guard, max_redirects)?;
        let wants_assets = self.ready_for_assets(spec).await;
        let started = Instant::now();
        let deadline = started + spec.timeout.unwrap_or(self.settings.timeout);

        let arrived = self
            .follow(
                spec,
                (&mut trail, asked),
                caller,
                referrer.as_ref(),
                started,
                deadline,
            )
            .await?;

        let response = arrived.response;
        let status = response.status();
        let http_version = version_name(response.version());
        let headers = crate::plain::headers_of(&response);
        let (body, truncated) = if arrived.method == Method::HEAD {
            (Bytes::new(), false)
        } else {
            read_body(response, cap, started, deadline).await?
        };
        let total = started.elapsed();

        let mut fetched = Fetched {
            status: status.as_u16(),
            final_url: trail.current().clone(),
            http_version,
            headers,
            body,
            truncated,
            hops: arrived.hops,
            downgraded: trail.note_downgrade(),
            timing: Timing {
                dns_ms: None,
                connect_ms: arrived.connect.map(millis),
                tls_ms: arrived.tls.map(millis),
                ttfb_ms: Some(millis(arrived.first_byte)),
                dom_content_loaded_ms: None,
                load_ms: None,
                total_ms: millis(total),
            },
            subresources: None,
            text_cache: TextCache::default(),
        };
        // Only a page that was asked for with a GET has a first paint.
        if arrived.method == Method::GET && wants_assets {
            fetched.subresources = self
                .fetch_assets(&fetched, &spec.guard, spec.seed, deadline)
                .await;
        }
        tracing::debug!(
            proxy = %self.proxy,
            // The host itself, never `Some("..")` (QA round four, guard-01).
            host = fetched.final_url.host_str(),
            status = fetched.status,
            redirects = trail.redirects(),
            http_version,
            total_ms = fetched.timing.total_ms,
            "http fetch finished"
        );
        Ok(fetched)
    }

    /// Sends the request and follows its redirects, hop by hop, until a
    /// response arrives that is not one.
    async fn follow(
        &self,
        spec: &FetchSpec,
        (trail, asked): (&mut Trail, &mut Vec<Url>),
        mut caller: CallerHeaders,
        referrer: Option<&Url>,
        started: Instant,
        deadline: Instant,
    ) -> Result<Arrived, HttpError> {
        let (mut method, mut body) = (spec.method.clone(), spec.body.clone());
        let mut site = referrer.map_or(FetchSite::None, |page| {
            FetchSite::between(page, trail.current())
        });
        let mut hops = Vec::new();
        let (mut connect, mut tls) = (None, None);
        // Only a script's request has a chain in this sense; it always has
        // a page.
        let page = referrer.filter(|_| spec.kind.is_scripted());
        let mut chain = Chain::start(page, trail.current());
        let mut follows = false;
        loop {
            check_addresses(self.resolver.as_deref(), trail).await?;
            let url = trail.current().clone();
            check_hop(spec.hop_rules.as_deref(), &url, trail.redirects()).await?;
            asked.push(url.clone());
            let mut outgoing = Outgoing {
                kind: spec.kind,
                markup: Markup::default(),
                method: &method,
                url: &url,
                site,
                referrer,
                opaque_origin: chain.opaque,
                via: chain.via,
                follows,
                // A script's request carries cookies to its page's own
                // origin only, and none once it left it.
                credentials: !chain.crossed,
                body: body.clone(),
                caller: &caller,
                conditional: &[],
                started,
                deadline,
            };
            // The page whose origin the answers have to permit.
            let across = page.filter(|_| chain.crossed);
            if let Some(page) = across
                && let Some(setup) = self.ask_first(page, &mut outgoing).await?
            {
                connect = add(connect, setup.connect);
                tls = add(tls, setup.tls);
            }
            let origin = outgoing.origin();
            let incoming = self.send(outgoing).await?;
            let first_byte = started.elapsed();
            connect = add(connect, incoming.setup.connect);
            tls = add(tls, incoming.setup.tls);
            let status = incoming.response.status();
            let location = redirect_location(&incoming.response);
            if let Some((page, origin)) = across.zip(origin) {
                self.check_answer(page, &url, &origin, &incoming.response)?;
            }
            // What a script's chain that may go no further ends with.
            let answer = page
                .filter(|_| location.is_some())
                .map(|_| refusal(&url, &incoming.response));
            hops.push(Hop {
                url,
                status: status.as_u16(),
                http_version: version_name(incoming.response.version()),
                location: location.clone(),
                setup: incoming.setup,
                waited: incoming.waited,
            });
            let Some(location) = location else {
                return Ok(Arrived {
                    response: incoming.response,
                    first_byte,
                    method,
                    hops,
                    connect,
                    tls,
                });
            };
            // A browser does not read the body of a redirect. A short one
            // is read so that the connection is free for the next hop.
            let freed = drained(incoming.response, started, deadline, &self.settings).await;
            let previous = trail.current().clone();
            let next = trail.follow(&location)?;
            if let Some((page, answer)) = page.zip(answer)
                && is_mixed(page, &next)
            {
                return Err(HttpError::CorsRefused {
                    what: "a redirect",
                    reason: "it leads from a page on https to plain http",
                    answer: Box::new(answer),
                });
            }
            follows = freed && site::same_origin(&previous, &next);
            site = site.after_redirect(referrer, &next);
            // Nothing that could be a caller's credential goes on to another
            // origin, or comes back from there (D50).
            if !site::same_origin(&previous, &next) {
                caller = across_origins(caller);
            }
            if continues_as_get(status, &method) {
                method = Method::GET;
                body = None;
                caller = without_body_headers(caller);
            }
            if let Some(page) = page {
                chain.follow(page, &previous, &next);
                if chain.crossed {
                    check_preflight(self.identity.family(), page, &next, &method, &caller)?;
                }
            }
        }
    }

    /// Checks that the answer to a script's request across origins lets the
    /// origin the request named read it. The page's script would not see one
    /// that does not; Kage's caller does, so only a redirect is an error:
    /// the browser never asks where it leads.
    fn check_answer(
        &self,
        page: &Url,
        url: &Url,
        origin: &str,
        response: &wreq::Response,
    ) -> Result<(), HttpError> {
        let Err(reason) = preflight::permits_origin(origin, response.headers()) else {
            return Ok(());
        };
        self.preflights.forget(page, url);
        if redirect_location(response).is_none() {
            return Ok(());
        }
        Err(HttpError::CorsRefused {
            what: "a redirect",
            reason,
            answer: Box::new(refusal(url, response)),
        })
    }

    /// Asks the target of a script's request across origins whether it may
    /// be sent, where the browser would, and waits for the answer. What
    /// opening the connection cost, when the question was asked.
    async fn ask_first(
        &self,
        page: &Url,
        outgoing: &mut Outgoing<'_>,
    ) -> Result<Option<ConnectionSetup>, HttpError> {
        let Outgoing {
            kind,
            method,
            url,
            caller,
            started,
            deadline,
            follows,
            ..
        } = *outgoing;
        let names = preflight::names_to_ask_about(caller);
        if names.is_empty()
            || self
                .preflights
                .permits(page, url, method, &names, Instant::now())
        {
            return Ok(None);
        }
        let origin = site::serialize_origin(page);
        let (headers, order) = headers::build_preflight(&PreflightPlan {
            identity: &self.identity,
            url,
            // The preflight is the page's own: no redirect led to it.
            site: FetchSite::between(page, url),
            referer: outgoing.referer().as_deref(),
            origin: &origin,
            method,
            names: &names.join(","),
            past_the_cache: headers::goes_past_the_cache(kind, caller),
        })?;
        let cookies = self
            .hop_cookies(url, outgoing.cookies())
            .with_credentials(false);
        let mut request = wreq::Request::new(Method::OPTIONS, uri_of(url)?);
        *request.headers_mut() = headers;
        self.weigh(&mut request, kind, Markup::default());
        let incoming = self
            .transmit(url, request, order, (cookies, follows), (started, deadline))
            .await?;
        let status = incoming.response.status();
        // Its headers say it all: nothing more of a refusal is waited for.
        let permission =
            preflight::permission(&origin, &names, status, incoming.response.headers()).map_err(
                |reason| HttpError::CorsRefused {
                    what: "the preflight",
                    reason,
                    answer: Box::new(refusal(url, &incoming.response)),
                },
            )?;
        self.preflights
            .remember(page, url, permission, Instant::now());
        // Read to its end, so that the request goes out on the same
        // connection, as the browser's does. One that does not end soon is
        // left, and the request goes out on another.
        outgoing.follows = drained(incoming.response, started, deadline, &self.settings).await;
        Ok(Some(incoming.setup))
    }

    /// The headers of a request and their order, all but its cookies.
    pub(crate) fn headers_of(
        &self,
        outgoing: &Outgoing<'_>,
    ) -> Result<(HeaderMap, HeaderOrder), HttpError> {
        let Outgoing {
            kind,
            markup,
            method,
            url,
            site,
            via,
            ref body,
            caller,
            conditional,
            ..
        } = *outgoing;
        let referer = outgoing.referer();
        let origin = outgoing.origin();
        let (mut headers, order) = headers::build(&HeaderPlan {
            identity: &self.identity,
            kind,
            markup,
            method,
            url,
            site,
            referer: referer.as_deref(),
            origin: origin.as_deref(),
            via,
            has_body: body.is_some(),
            caller,
            conditional,
        })?;
        // wreq says nothing of an empty body on HTTP/1.1; a browser does.
        if body.as_ref().is_some_and(Bytes::is_empty) {
            headers.insert(CONTENT_LENGTH, HeaderValue::from_static("0"));
        }
        Ok((headers, order))
    }

    /// The headers a request carries to its target, cookies included, in no
    /// order: what a cached response's `Vary` is compared with.
    pub(crate) fn carried(&self, outgoing: &Outgoing<'_>) -> Result<HeaderMap, HttpError> {
        let (mut headers, _) = self.headers_of(outgoing)?;
        if outgoing.credentials {
            let cookies = self.hop_cookies(outgoing.url, outgoing.cookies());
            if let Some(cookies) = cookies.joined() {
                headers.insert(COOKIE, cookies);
            }
        }
        Ok(headers)
    }

    /// The jar as a request to `url` sees it.
    fn hop_cookies(&self, url: &Url, context: CookieContext) -> HopCookies {
        let jar = Arc::clone(&self.jar);
        HopCookies::new(jar, url.clone(), context, self.identity.family())
    }

    /// Gives a request the HTTP/2 priority of its kind, where the browser has
    /// one that is not its connection's (ADR 0022).
    fn weigh(&self, request: &mut wreq::Request, kind: RequestKind, markup: Markup) {
        if let Some(weight) = self.identity.weight(kind, markup) {
            // Kage's patch: the published http2 has no `attach`.
            StreamDependency::new(StreamId::zero(), weight, false).attach(request.extensions_mut());
        }
    }

    /// Sends one request with the headers and cookies the client's browser
    /// would give it, and waits for the response headers.
    pub(crate) async fn send(&self, outgoing: Outgoing<'_>) -> Result<Incoming, HttpError> {
        let (headers, order) = self.headers_of(&outgoing)?;
        let cookies = outgoing.cookies();
        let Outgoing {
            kind,
            markup,
            method,
            url,
            credentials,
            body,
            started,
            deadline,
            follows,
            ..
        } = outgoing;
        let mut request = wreq::Request::new(method.clone(), uri_of(url)?);
        *request.headers_mut() = headers;
        self.weigh(&mut request, kind, markup);
        *request.body_mut() = body_of(method, body);
        let cookies = self.hop_cookies(url, cookies).with_credentials(credentials);
        self.transmit(url, request, order, (cookies, follows), (started, deadline))
            .await
    }

    /// Sends a request whose headers are complete but for its cookies, in
    /// their order, and waits for the response headers. `follows`: on the
    /// connection the request before it left ([`Outgoing::follows`]).
    async fn transmit(
        &self,
        url: &Url,
        mut request: wreq::Request,
        order: HeaderOrder,
        (cookies, follows): (HopCookies, bool),
        (started, deadline): (Instant, Instant),
    ) -> Result<Incoming, HttpError> {
        coding::ask_for_parts_uncoded(request.headers_mut());
        let method = request.method().clone();
        // The hook that orders the headers travels in the request's
        // extensions. wreq-proto installs it on an `http::Request`.
        let mut carrier = http::Request::new(());
        wreq_proto::ext::on_preserve_header(&mut carrier, order);
        request
            .extensions_mut()
            .extend(carrier.into_parts().0.extensions);

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HttpError::Timeout {
                stage: Stage::WaitingForResponse,
                after: started.elapsed(),
            });
        }
        let sending = wreq::RequestBuilder::from_parts(self.wreq.clone(), request)
            .default_headers(false)
            .cookie_provider(Arc::new(cookies))
            .timeout(remaining)
            .send();
        let sending = async {
            if follows {
                reuse::on_freed_connection(sending).await
            } else {
                sending.await
            }
        };

        let phases = Phases::resuming(
            url.origin().ascii_serialization(),
            Arc::clone(&self.sessions),
        );
        let sent = Instant::now();
        let mut response =
            match tokio::time::timeout_at(deadline, timing::observe(Arc::clone(&phases), sending))
                .await
            {
                Err(_) => {
                    return Err(HttpError::Timeout {
                        stage: if phases.is_connecting() {
                            Stage::Connecting
                        } else {
                            Stage::WaitingForResponse
                        },
                        after: started.elapsed(),
                    });
                }
                Ok(Err(error)) => {
                    let stage = if phases.is_connecting() {
                        Stage::Connecting
                    } else {
                        Stage::WaitingForResponse
                    };
                    return Err(from_wreq(&error, stage, started.elapsed()));
                }
                Ok(Ok(response)) => response,
            };
        // A plain request goes to the proxy itself, which answers 407 when
        // it does not accept the login.
        if proxy_asked(url, response.status(), response.headers()) {
            return Err(HttpError::ProxyAuth);
        }
        coding::note(&mut response, &method);
        Ok(Incoming {
            response,
            setup: phases.setup(),
            waited: sent.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;

    use bytes::Bytes;
    use encoding_rs::{UTF_8, WINDOWS_1251};
    use kage_core::domain::{Header, Timing};
    use url::Url;

    use super::{CallerHeaders, Fetched, TextCache, across_origins, is_mixed};

    /// The rule is about pages on `https`, as captured; one on this
    /// machine's plain `http` is none, however far a browser trusts it.
    #[test]
    fn only_a_page_on_https_is_kept_from_plain_http() {
        let mixed = |page: &str, target: &str| {
            is_mixed(&Url::parse(page).unwrap(), &Url::parse(target).unwrap())
        };
        assert!(mixed("https://www.kage.test/", "http://api.kage.test/"));
        assert!(!mixed("https://www.kage.test/", "https://api.kage.test/"));
        for page in [
            "http://localhost:3000/",
            "http://127.0.0.1/",
            "http://www.kage.test/",
        ] {
            assert!(!mixed(page, "http://api.kage.test/"), "{page}");
        }
    }

    /// D50, the second line behind the denylist: even headers no persona's
    /// request can be given stop at another origin, and so does every name
    /// nobody knows.
    #[test]
    fn nothing_that_could_be_a_credential_goes_on_to_another_origin() {
        let given = CallerHeaders::parse_plain(&[
            ("Accept", "application/json"),
            ("Authorization", "Bearer t"),
            ("Cookie", "sid=1"),
            ("X-Api-Key", "k"),
            ("X-CSRF-Token", "c"),
            ("If-None-Match", "\"v1\""),
            ("Range", "bytes=0-1"),
            ("X-Requested-With", "XMLHttpRequest"),
            ("X-Trace", "7"),
        ])
        .unwrap();
        let carried = across_origins(given);
        assert_eq!(
            carried
                .names()
                .map(http::HeaderName::as_str)
                .collect::<Vec<_>>(),
            ["accept", "range", "x-requested-with"]
        );
    }

    fn page(body: &'static [u8]) -> Fetched {
        Fetched {
            status: 200,
            final_url: Url::parse("http://shop.kage.test/").unwrap(),
            http_version: "http/1.1",
            headers: vec![Header {
                name: "Content-Type".to_owned(),
                value: "text/html".to_owned(),
            }],
            body: Bytes::from_static(body),
            truncated: false,
            hops: Vec::new(),
            downgraded: false,
            timing: Timing::default(),
            subresources: None,
            text_cache: TextCache::default(),
        }
    }

    /// F567: a second `Content-Type` line is the one that counts, for the
    /// text of a page as for whether it is one.
    #[test]
    fn a_page_is_read_by_its_last_content_type() {
        let mut fetched = page(b"<p>\xf0\xd2\xc9</p>");
        fetched.headers[0].value = "text/html; charset=windows-1251".to_owned();
        fetched.headers.push(Header {
            name: "content-type".to_owned(),
            value: "text/html; charset=koi8-r".to_owned(),
        });
        assert_eq!(fetched.text(), "<p>При</p>");
        assert_eq!(
            fetched.content_type().as_deref(),
            Some("text/html; charset=koi8-r")
        );
    }

    /// F213: the subresource emulation, the classifier and the reader of a
    /// page each asked for its text and each decoded the body again. It is
    /// decoded once, and every clone of the fetch lends the same text.
    #[test]
    fn a_body_is_decoded_once_and_its_clones_share_the_text() {
        let fetched = page(b"<meta charset=windows-1251><p>\xcf\xf0\xe8</p>");
        assert!(fetched.text_cache.0.get().is_none());
        let (text, encoding) = fetched.decoded();
        assert_eq!(encoding, WINDOWS_1251);
        assert!(text.contains("При"), "{text}");
        assert!(fetched.text_cache.0.get().is_some());

        let copy = fetched.clone();
        assert!(Arc::ptr_eq(&fetched.text_cache.0, &copy.text_cache.0));
        let (lent, encoding) = copy.decoded_ref();
        assert!(matches!(lent, Cow::Borrowed(_)));
        assert_eq!((lent.as_ref(), encoding), (text.as_str(), WINDOWS_1251));
        assert_eq!(copy.text(), text);

        // A body put in afterwards is read on its own, never from the
        // cache of the one before.
        let mut changed = fetched.clone();
        changed.body = Bytes::from_static(b"<meta charset=utf-8><p>ok</p>");
        let (other, encoding) = changed.decoded_ref();
        assert!(matches!(other, Cow::Owned(_)));
        assert_eq!(encoding, UTF_8);
        assert!(other.contains("ok"));
        assert_eq!(fetched.text(), text);

        // The cache is not part of the response.
        assert_eq!(page(b"x"), fetched_and_read(page(b"x")));
    }

    fn fetched_and_read(fetched: Fetched) -> Fetched {
        let _ = fetched.text();
        fetched
    }

    /// QA round three's level0-05: the hop that left `https` for `http`
    /// is found, to be recorded, on a guarded chain and on an open one.
    #[test]
    fn the_hop_that_left_https_for_http_is_found() {
        let url = |text: &str| Url::parse(text).unwrap();
        let policy = kage_core::ssrf::SsrfPolicy::default();
        let mut guarded = super::Trail::start(
            &url("https://shop.example/a"),
            &super::Guard::Target(policy),
            10,
        )
        .unwrap();
        assert_eq!(guarded.downgrade(), None);
        assert!(!guarded.note_downgrade());
        guarded.follow("https://shop.example/b").unwrap();
        guarded.follow("http://shop.example/c").unwrap();
        guarded.follow("http://shop.example/d").unwrap();
        let (hop, from, to) = guarded.downgrade().unwrap();
        assert_eq!(
            (hop, from.as_str(), to.as_str()),
            (2, "https://shop.example/b", "http://shop.example/c")
        );
        assert!(guarded.note_downgrade());

        let mut open = super::Trail::start(
            &url("http://hook.example/"),
            &super::Guard::OperatorEndpoint,
            10,
        )
        .unwrap();
        open.follow("https://hook.example/x").unwrap();
        assert_eq!(open.downgrade(), None);
        open.follow("http://hook.example/y").unwrap();
        assert_eq!(open.downgrade().map(|(hop, _, _)| hop), Some(2));
        assert!(open.note_downgrade());
    }
}
