//! The headers of a request: which ones, with which values, in which order
//! and spelling (spec §9).
//!
//! kage-http owns the complete header list. A wreq-util profile sends one
//! fixed set, a typed-URL navigation over HTTP/2 to an `https` origin, for
//! every request, and appends whatever a request adds at the end. A browser
//! does neither: its headers depend on what kind of request it is, on where
//! it comes from, on the scheme and on the HTTP version, and `Referer` and
//! `Cookie` sit in the middle of the list. So the profile only supplies the
//! values of the identity headers ([`crate::profile::BaseHeaders`]) and this
//! module decides everything else:
//!
//! - [`build`] returns the header map of one request and a [`HeaderOrder`].
//! - The [`HeaderOrder`] is handed to wreq as the hook that runs when the
//!   request is serialized. On HTTP/2 it sorts the fields; on HTTP/1.1 it
//!   writes them in order with the browser's spelling, adds the connection
//!   header and leaves out the fields a browser only sends on HTTP/2. wreq
//!   itself adds `Host`, `Content-Length`, `Cookie` (from the jar, once it
//!   knows the HTTP version) and, for a plain request through the proxy,
//!   `Proxy-Authorization`; the order puts those in their places too.
//!
//! # What the tables encode
//!
//! One ordered table per browser family and kind of request
//! ([`RequestKind`]), valid for the current generation of each browser (the
//! majors [`crate::profile::mapping_table`] covers). The document tables are
//! checked on the wire by the fingerprint self-test against the in-repo
//! echo. Firefox's subresources are as the pinned Camoufox was captured
//! sending them (`tests/fixtures/http-assets/`, which the tests of
//! [`crate::subresources`] replay), and the `POST` of a form as the pinned
//! browsers of both families were (`tests/fixtures/fingerprints/browser/`,
//! which `tests/forms.rs` compares it with). Chrome's subresource table and
//! the positions of other headers a navigation rarely carries
//! (`Authorization`, the conditional headers) are written from published
//! captures, and no capture of Kage's own confirms them.
//!
//! # What a caller may set
//!
//! [`CallerHeaders::parse`] refuses, with an error naming the header, every
//! header that is part of the persona's identity or of the transport (spec
//! §9 and what a browser itself forbids a page to set). A header the family
//! has a place for goes to that place; any other name goes directly before
//! `Cookie`. In a script's request of Firefox they go where the capture of
//! Camoufox shows them (`tests/fixtures/http-preflight/`): in the order they
//! were given, at a place that differs between a `fetch()`, an
//! `XMLHttpRequest` and a request a redirect caused.
//!
//! # Plain `http://` origins
//!
//! A browser sends client hints and fetch metadata only to a potentially
//! trustworthy origin, and offers `br` and `zstd` only there. The same holds
//! here ([`crate::site::is_trustworthy`]).

use std::borrow::Cow;
use std::fmt::{self, Write as _};

use http::Method;
use http::header::{
    ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, ACCESS_CONTROL_REQUEST_HEADERS,
    ACCESS_CONTROL_REQUEST_METHOD, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap,
    HeaderName, HeaderValue, ORIGIN, PRAGMA, RANGE, REFERER, USER_AGENT,
};
use kage_core::domain::ClaimedOs;
use url::Url;
use wreq_proto::ext::OnPreserveHeaderCallback;

use crate::profile::{ClientHints, Family, ProfileChoice};
use crate::site;

/// Most headers one request may carry on behalf of a caller.
pub const MAX_CALLER_HEADERS: usize = 64;

/// The languages a client prefers when none are given: what both browsers
/// send out of the box in an English (United States) installation.
pub const DEFAULT_LANGUAGES: [&str; 2] = ["en-US", "en"];

/// What a request is for. It decides `Accept`, the fetch metadata and the
/// place of every header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestKind {
    /// A top-level navigation: a typed address, a bookmark or a followed
    /// link.
    Document,
    /// A stylesheet a document links to.
    Style,
    /// A script a document links to.
    Script,
    /// An image a document links to; here, its icon.
    Image,
    /// A `fetch()` call of a page's script. It always has a page behind
    /// it: the `Referer` of the request.
    Fetch,
    /// A request of a page's `XMLHttpRequest`. Chrome sends it as it sends
    /// a `fetch()`; Firefox leaves the priority signal out.
    Xhr,
}

impl RequestKind {
    /// The `Sec-Fetch-Dest` value.
    pub const fn dest(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Style => "style",
            Self::Script => "script",
            Self::Image => "image",
            Self::Fetch | Self::Xhr => "empty",
        }
    }

    /// The `Sec-Fetch-Mode` value.
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Document => "navigate",
            Self::Style | Self::Script | Self::Image => "no-cors",
            Self::Fetch | Self::Xhr => "cors",
        }
    }

    const fn is_document(self) -> bool {
        matches!(self, Self::Document)
    }

    /// What a script calls to make the request.
    const fn api(self) -> &'static str {
        match self {
            Self::Xhr => "XMLHttpRequest",
            _ => "fetch()",
        }
    }

    /// Whether the request is made by a page's script: a `fetch()` or an
    /// `XMLHttpRequest`.
    pub const fn is_scripted(self) -> bool {
        matches!(self, Self::Fetch | Self::Xhr)
    }
}

/// How a page's markup asks for a stylesheet or a script. The default is
/// one the page waits for, and what every other request has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Markup {
    /// Its `crossorigin`.
    pub cors: Cors,
    /// Its `fetchpriority`.
    pub hint: Hint,
    /// When the page needs it.
    pub load: Load,
}

/// The `crossorigin` of an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Cors {
    /// None: any origin may answer, and gets its cookies.
    #[default]
    No,
    /// `anonymous`, and every module without one: the target has to permit
    /// the page's origin, and gets cookies only when it is that origin.
    Anonymous,
    /// `use-credentials`: the same, with cookies.
    Credentials,
}

/// The `fetchpriority` of an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Hint {
    /// None, or `auto`.
    #[default]
    Auto,
    /// `high`.
    High,
    /// `low`.
    Low,
}

/// When a page needs what its markup asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Load {
    /// At once: a stylesheet that applies, a script of the head the parser
    /// stops at.
    #[default]
    Now,
    /// Ahead of its use: `preload` and `modulepreload`.
    Ahead,
    /// Later: a stylesheet for another medium than the screen; a script
    /// that is deferred, asynchronous, a module or in the body.
    Later,
}

/// The `Sec-Fetch-Site` value of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FetchSite {
    /// The user caused it directly: a typed address or a bookmark.
    None,
    /// Initiated by a page of the same origin.
    SameOrigin,
    /// Initiated by a page of the same site but another origin.
    SameSite,
    /// Initiated by a page of another site.
    CrossSite,
}

impl FetchSite {
    /// The header value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SameOrigin => "same-origin",
            Self::SameSite => "same-site",
            Self::CrossSite => "cross-site",
        }
    }

    /// The value for a request to `target` that a page at `initiator`
    /// caused.
    pub fn between(initiator: &Url, target: &Url) -> Self {
        match site::relation(initiator, target) {
            site::Relation::SameOrigin => Self::SameOrigin,
            site::Relation::SameSite => Self::SameSite,
            site::Relation::CrossSite => Self::CrossSite,
        }
    }

    /// The value after a redirect to `target`: a chain is as far from its
    /// initiator as its furthest hop, and a navigation the user caused
    /// directly stays `none`.
    #[must_use]
    pub fn after_redirect(self, initiator: Option<&Url>, target: &Url) -> Self {
        match (self, initiator) {
            (Self::None, _) | (_, None) => self,
            (_, Some(initiator)) => self.max(Self::between(initiator, target)),
        }
    }

    /// Whether a browser treats the request as coming from the target's own
    /// site when it chooses cookies.
    pub const fn is_same_site(self) -> bool {
        !matches!(self, Self::CrossSite)
    }
}

impl fmt::Display for FetchSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a set of headers was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HeaderError {
    /// A caller tried to set a header it may not set.
    #[error("the header {name:?} cannot be set by a caller: {reason}")]
    Denied {
        /// The header, as the caller wrote it.
        name: String,
        /// Why it is refused.
        reason: &'static str,
    },
    /// A header name is not a valid field name.
    #[error("{0:?} is not a valid header name")]
    InvalidName(String),
    /// A header value holds a control character or is not ASCII.
    #[error("the value of the header {name:?} is not a valid field value")]
    InvalidValue {
        /// The header.
        name: String,
    },
    /// The same header was given twice.
    #[error("the header {0:?} is given more than once")]
    Duplicate(String),
    /// A caller's header has no known place in this kind of request.
    #[error("the header {name:?} cannot be sent with a {kind} request: {reason}")]
    Unplaced {
        /// The header, as the caller wrote it.
        name: String,
        /// The kind of request: `fetch()` or `XMLHttpRequest`.
        kind: &'static str,
        /// Why there is no place for it.
        reason: &'static str,
    },
    /// More headers than one request may carry.
    #[error("{count} headers given, at most {max} are allowed")]
    TooMany {
        /// How many were given.
        count: usize,
        /// The limit.
        max: usize,
    },
    /// A language tag is not well formed.
    #[error("{0:?} is not a language tag such as de-DE")]
    InvalidLanguage(String),
    /// The language list is empty.
    #[error("a client needs at least one language")]
    NoLanguages,
    /// The profile's own identity must not be used; one has to be supplied.
    #[error("{profile} needs an explicit {field}: {reason}")]
    IdentityRequired {
        /// The profile.
        profile: String,
        /// What is missing.
        field: &'static str,
        /// Why the profile's own value is refused.
        reason: &'static str,
    },
    /// A supplied identity value is not a valid header value.
    #[error("the supplied {0} is not a valid header value")]
    InvalidIdentity(&'static str),
}

/// Identity values that replace the profile's own. Only code that knows the
/// persona supplies them (milestone M6); a caller of the API never can.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IdentityOverride {
    /// The exact `User-Agent` of the persona's browser.
    pub user_agent: Option<String>,
    /// The exact `sec-ch-ua` brand list of the persona's browser.
    pub client_hint_brands: Option<String>,
}

/// Who a client is: the values behind the identity headers of every request
/// it sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    family: Family,
    user_agent: HeaderValue,
    client_hints: Option<ClientHints>,
    accept_document: HeaderValue,
    accept_encoding: HeaderValue,
    accept_language: HeaderValue,
    /// Whether a request has the weight of its kind ([`Self::weight`]).
    weighs: bool,
}

impl Identity {
    /// The identity of a profile, speaking `languages` (most preferred
    /// first), with the persona's own values where `overrides` has them.
    ///
    /// # Errors
    ///
    /// Fails when the language list is empty or malformed, when an override
    /// is not a valid header value, and when the profile's own `User-Agent`
    /// must not be used: wreq-util's Firefox on Linux claims an Ubuntu build
    /// (`X11; Ubuntu; Linux x86_64`), which no Camoufox persona is, so that
    /// combination needs the persona's `User-Agent`.
    pub fn new<L: AsRef<str>>(
        choice: &ProfileChoice,
        languages: &[L],
        overrides: &IdentityOverride,
    ) -> Result<Self, HeaderError> {
        let base = choice
            .base_headers()
            .map_err(|_| HeaderError::InvalidIdentity("emulation profile"))?;
        let user_agent = match &overrides.user_agent {
            Some(user_agent) => HeaderValue::from_str(user_agent)
                .map_err(|_| HeaderError::InvalidIdentity("User-Agent"))?,
            None if choice.family() == Family::Firefox && choice.os() == ClaimedOs::Linux => {
                return Err(HeaderError::IdentityRequired {
                    profile: choice.to_string(),
                    field: "User-Agent",
                    reason: "the profile's own claims an Ubuntu build of Firefox, which is not \
                             what a persona runs",
                });
            }
            None => base.user_agent,
        };
        let client_hints = match (base.client_hints, &overrides.client_hint_brands) {
            (Some(hints), Some(brands)) => Some(ClientHints {
                brands: HeaderValue::from_str(brands)
                    .map_err(|_| HeaderError::InvalidIdentity("sec-ch-ua"))?,
                ..hints
            }),
            (hints, _) => hints,
        };
        let accept_language = HeaderValue::from_str(&accept_language(languages)?)
            .map_err(|_| HeaderError::InvalidIdentity("Accept-Language"))?;
        Ok(Self {
            family: choice.family(),
            user_agent,
            client_hints,
            accept_document: base.accept_document,
            accept_encoding: base.accept_encoding,
            accept_language,
            weighs: choice.own().is_some_and(|own| own.headers_weight.is_some()),
        })
    }

    /// The weight field of the priority in the HTTP/2 `HEADERS` frame of a
    /// request, as sent (one less than the weight it means), on no stream and
    /// not exclusive. `None`: the connection's own, which is a navigation's
    /// for Kage's own Firefox and every request's for a profile of wreq-util.
    /// As captured from the pinned Camoufox (`tests/fixtures/http-assets/`):
    /// a preflight has its request's.
    pub(crate) const fn weight(&self, kind: RequestKind, markup: Markup) -> Option<u8> {
        if !self.weighs {
            return None;
        }
        match (kind, markup.load, markup.hint) {
            (RequestKind::Document, ..) => None,
            (RequestKind::Style | RequestKind::Script, Load::Ahead, _)
            | (RequestKind::Style, _, Hint::High) => Some(41),
            (RequestKind::Script, _, Hint::High) => Some(31),
            (RequestKind::Script, _, Hint::Low) => Some(11),
            // The only image asked for is the icon.
            _ => Some(21),
        }
    }

    /// The browser family.
    pub const fn family(&self) -> Family {
        self.family
    }

    /// The `User-Agent` value.
    pub const fn user_agent(&self) -> &HeaderValue {
        &self.user_agent
    }

    /// The `Accept-Language` value.
    pub const fn accept_language(&self) -> &HeaderValue {
        &self.accept_language
    }
}

/// The `Accept-Language` value a browser derives from a list of languages,
/// most preferred first.
///
/// Chrome lowers the weight by 0.1 per language and never below 0.1, and so
/// does Firefox since 147 (Mozilla bug 2000765,
/// `rust_prepare_accept_languages`): `de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7`.
/// Firefox 156 sends `en-US,en;q=0.9` (the capture of Camoufox 156.0.1 and a
/// stock Firefox 156.0.1).
///
/// # Errors
///
/// Fails when the list is empty or holds something that is not a language
/// tag.
pub fn accept_language<L: AsRef<str>>(languages: &[L]) -> Result<String, HeaderError> {
    if languages.is_empty() {
        return Err(HeaderError::NoLanguages);
    }
    let mut value = String::new();
    for (index, language) in languages.iter().enumerate() {
        let language = language.as_ref();
        let well_formed = !language.is_empty()
            && language.len() <= 35
            && !language.starts_with('-')
            && !language.ends_with('-')
            && language
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        if !well_formed {
            return Err(HeaderError::InvalidLanguage(language.to_owned()));
        }
        if index > 0 {
            value.push(',');
        }
        value.push_str(language);
        if index == 0 {
            continue;
        }
        let tenths = 10_usize.saturating_sub(index).max(1);
        let _ = write!(value, ";q=0.{tenths}");
    }
    Ok(value)
}

/// The headers a proxy or a load balancer adds to say whose request it
/// passes on (follow-up F34). No browser sends one for a page, so a request
/// that carries one tells the site that it came through a proxy, and names
/// an address at that.
pub const FORWARDING_HEADERS: [&str; 6] = [
    "x-forwarded-for",
    "forwarded",
    "x-real-ip",
    "true-client-ip",
    "x-client-ip",
    "cf-connecting-ip",
];

/// Whether a header, by its lower-case name, is one a proxy adds about the
/// request it forwards: [`FORWARDING_HEADERS`] and the rest of their
/// families.
fn is_forwarding(name: &str) -> bool {
    FORWARDING_HEADERS.contains(&name)
        || name.starts_with("x-forwarded-")
        || matches!(
            name,
            "x-forwarded" | "x-originating-ip" | "x-cluster-client-ip" | "fastly-client-ip"
        )
}

/// Why a caller may not set a header; `None` when it may.
///
/// The names are spec §9's (`User-Agent`, `Sec-CH-*`, `Sec-Fetch-*`,
/// `Accept-Encoding`) and the ones a browser never lets a page set, or that
/// belong to the transport or to the persona.
pub fn denied_reason(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    if name.starts_with("sec-") {
        return Some("Sec- headers describe the browser and the request and are set by Kage");
    }
    if name.starts_with("proxy-") {
        return Some("Proxy- headers belong to the connection to the proxy");
    }
    if name.starts_with("access-control-request-") {
        return Some("it belongs to a preflight request, which only a browser sends");
    }
    if is_forwarding(&name) {
        return Some(
            "it says that a proxy passed the request on; a browser never sends it, and a \
             request that carries one shows the proxy it came through",
        );
    }
    match name.as_str() {
        "user-agent" => Some("it is the persona's identity"),
        "accept-language" => {
            Some("it is the persona's identity; choose a persona from another country instead")
        }
        "accept-encoding" => Some("it is part of the browser fingerprint"),
        "cookie" | "cookie2" => Some("cookies come only from the persona's cookie jar"),
        "authorization" => {
            Some("it is a credential of the caller's own, and a persona has none; level 0 sends it")
        }
        "origin" => Some("it is derived from the Referer"),
        "upgrade-insecure-requests" | "priority" => Some("it is set by the kind of request"),
        "host" | "connection" | "keep-alive" | "content-length" | "transfer-encoding" | "te"
        | "trailer" | "upgrade" | "expect" | "via" => Some("it belongs to the transport"),
        "accept-charset" | "date" | "set-cookie" => Some("a browser never sends it for a page"),
        _ => None,
    }
}

/// Why a caller of a plain request (level 0, spec §25) may not set a
/// header; `None` when it may. A plain client has no persona to protect:
/// what a caller says about itself is the caller's (its `User-Agent`, its
/// `Cookie`, its `Authorization`). What stays Kage's is the transport and
/// the framing, everything addressed to a proxy, the forwarding family (a
/// caller must not make Kage claim another client's address) and
/// `Accept-Encoding` (Kage decodes the body).
pub fn plain_denied_reason(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    if name.starts_with("proxy-") {
        return Some("Proxy- headers belong to the connection to the proxy");
    }
    if is_forwarding(&name) {
        return Some(
            "it says that a proxy passed the request on, about a client address Kage cannot \
             vouch for",
        );
    }
    match name.as_str() {
        "accept-encoding" => Some("Kage decodes the body and says which encodings it can"),
        "host" | "connection" | "keep-alive" | "content-length" | "transfer-encoding" | "te"
        | "trailer" | "upgrade" | "expect" | "via" => Some("it belongs to the transport"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CallerHeader {
    name: HeaderName,
    /// The name as the caller spelled it, for HTTP/1.1.
    spelled: String,
    value: HeaderValue,
}

/// The headers a caller passed, checked against the denylist.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CallerHeaders {
    entries: Vec<CallerHeader>,
}

impl CallerHeaders {
    /// No caller headers.
    pub const fn none() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Checks the headers a caller passed.
    ///
    /// # Errors
    ///
    /// Fails, naming the header, when one is on the denylist, is given
    /// twice, or has a name or value that cannot be sent.
    pub fn parse<N: AsRef<str>, V: AsRef<str>>(pairs: &[(N, V)]) -> Result<Self, HeaderError> {
        Self::parse_with(pairs, denied_reason)
    }

    /// Checks the headers a caller passed for a plain request (level 0),
    /// against [`plain_denied_reason`].
    ///
    /// # Errors
    ///
    /// As [`CallerHeaders::parse`].
    pub fn parse_plain<N: AsRef<str>, V: AsRef<str>>(
        pairs: &[(N, V)],
    ) -> Result<Self, HeaderError> {
        Self::parse_with(pairs, plain_denied_reason)
    }

    fn parse_with<N: AsRef<str>, V: AsRef<str>>(
        pairs: &[(N, V)],
        denied: fn(&str) -> Option<&'static str>,
    ) -> Result<Self, HeaderError> {
        if pairs.len() > MAX_CALLER_HEADERS {
            return Err(HeaderError::TooMany {
                count: pairs.len(),
                max: MAX_CALLER_HEADERS,
            });
        }
        let mut entries: Vec<CallerHeader> = Vec::with_capacity(pairs.len());
        for (name, value) in pairs {
            let spelled = name.as_ref().trim();
            let name = HeaderName::from_bytes(spelled.as_bytes())
                .map_err(|_| HeaderError::InvalidName(spelled.to_owned()))?;
            if let Some(reason) = denied(name.as_str()) {
                return Err(HeaderError::Denied {
                    name: spelled.to_owned(),
                    reason,
                });
            }
            if entries.iter().any(|entry| entry.name == name) {
                return Err(HeaderError::Duplicate(spelled.to_owned()));
            }
            let value = HeaderValue::from_str(value.as_ref().trim()).map_err(|_| {
                HeaderError::InvalidValue {
                    name: spelled.to_owned(),
                }
            })?;
            entries.push(CallerHeader {
                name,
                spelled: spelled.to_owned(),
                value,
            });
        }
        Ok(Self { entries })
    }

    /// The value the caller gave for a header.
    pub fn get(&self, name: &HeaderName) -> Option<&HeaderValue> {
        self.entries
            .iter()
            .find(|entry| entry.name == *name)
            .map(|entry| &entry.value)
    }

    /// The `Referer` the caller gave: the page the request comes from.
    pub fn referer(&self) -> Option<&str> {
        self.get(&REFERER).and_then(|value| value.to_str().ok())
    }

    /// Whether the caller passed no headers.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The names of the headers the caller passed.
    pub fn names(&self) -> impl Iterator<Item = &HeaderName> {
        self.entries.iter().map(|entry| &entry.name)
    }

    /// Every header the caller passed, in the caller's order: its name, the
    /// caller's spelling and its value.
    pub fn entries(&self) -> impl Iterator<Item = (&HeaderName, &str, &HeaderValue)> {
        self.entries
            .iter()
            .map(|entry| (&entry.name, entry.spelled.as_str(), &entry.value))
    }

    /// The same headers without one of them: a redirect that turns a POST
    /// into a GET drops what described the body.
    #[must_use]
    pub fn without(&self, name: &HeaderName) -> Self {
        Self {
            entries: self
                .entries
                .iter()
                .filter(|entry| entry.name != *name)
                .cloned()
                .collect(),
        }
    }
}

/// One place in a header table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// A header: its lowercase name and its spelling on HTTP/1.1.
    H(&'static str, &'static str),
    /// HTTP/1.1 only: `Connection: keep-alive`, or `Proxy-Connection` when
    /// the request goes to the proxy in absolute form.
    Connection,
    /// Where the caller's headers go that the table has no place for.
    Custom,
}

use Slot::{Connection, Custom, H};

/// Chrome, a document navigation. HTTP/2 and HTTP/1.1.
const CHROME_DOCUMENT: &[Slot] = &[
    H("host", "Host"),
    Connection,
    H("proxy-authorization", "Proxy-Authorization"),
    H("content-length", "Content-Length"),
    H("pragma", "Pragma"),
    H("cache-control", "Cache-Control"),
    H("authorization", "Authorization"),
    H("sec-ch-ua", "sec-ch-ua"),
    H("sec-ch-ua-mobile", "sec-ch-ua-mobile"),
    H("sec-ch-ua-platform", "sec-ch-ua-platform"),
    H("upgrade-insecure-requests", "Upgrade-Insecure-Requests"),
    H("content-type", "Content-Type"),
    H("user-agent", "User-Agent"),
    H("origin", "Origin"),
    H("accept", "Accept"),
    H("sec-fetch-site", "Sec-Fetch-Site"),
    H("sec-fetch-mode", "Sec-Fetch-Mode"),
    H("sec-fetch-user", "Sec-Fetch-User"),
    H("sec-fetch-dest", "Sec-Fetch-Dest"),
    H("referer", "Referer"),
    H("accept-encoding", "Accept-Encoding"),
    H("accept-language", "Accept-Language"),
    Custom,
    H("cookie", "Cookie"),
    H("if-none-match", "If-None-Match"),
    H("if-modified-since", "If-Modified-Since"),
    H("range", "Range"),
    H("priority", "Priority"),
];

/// Chrome, a subresource of a document.
const CHROME_SUBRESOURCE: &[Slot] = &[
    H("host", "Host"),
    Connection,
    H("proxy-authorization", "Proxy-Authorization"),
    H("sec-ch-ua-platform", "sec-ch-ua-platform"),
    H("user-agent", "User-Agent"),
    H("sec-ch-ua", "sec-ch-ua"),
    H("sec-ch-ua-mobile", "sec-ch-ua-mobile"),
    H("accept", "Accept"),
    H("origin", "Origin"),
    H("sec-fetch-site", "Sec-Fetch-Site"),
    H("sec-fetch-mode", "Sec-Fetch-Mode"),
    H("sec-fetch-dest", "Sec-Fetch-Dest"),
    H("referer", "Referer"),
    H("accept-encoding", "Accept-Encoding"),
    H("accept-language", "Accept-Language"),
    Custom,
    H("cookie", "Cookie"),
    H("if-none-match", "If-None-Match"),
    H("if-modified-since", "If-Modified-Since"),
    H("priority", "Priority"),
];

/// Firefox, a document navigation.
const FIREFOX_DOCUMENT: &[Slot] = &[
    H("host", "Host"),
    H("user-agent", "User-Agent"),
    H("accept", "Accept"),
    H("accept-language", "Accept-Language"),
    H("accept-encoding", "Accept-Encoding"),
    H("content-type", "Content-Type"),
    H("content-length", "Content-Length"),
    H("origin", "Origin"),
    H("dnt", "DNT"),
    Connection,
    H("proxy-authorization", "Proxy-Authorization"),
    H("referer", "Referer"),
    Custom,
    H("cookie", "Cookie"),
    H("upgrade-insecure-requests", "Upgrade-Insecure-Requests"),
    H("sec-fetch-dest", "Sec-Fetch-Dest"),
    H("sec-fetch-mode", "Sec-Fetch-Mode"),
    H("sec-fetch-site", "Sec-Fetch-Site"),
    H("sec-fetch-user", "Sec-Fetch-User"),
    H("authorization", "Authorization"),
    H("if-modified-since", "If-Modified-Since"),
    H("if-none-match", "If-None-Match"),
    H("range", "Range"),
    H("priority", "Priority"),
    H("pragma", "Pragma"),
    H("cache-control", "Cache-Control"),
    H("te", "TE"),
];

/// Firefox, a subresource of a document.
const FIREFOX_SUBRESOURCE: &[Slot] = &[
    H("host", "Host"),
    H("user-agent", "User-Agent"),
    H("accept", "Accept"),
    H("accept-language", "Accept-Language"),
    H("accept-encoding", "Accept-Encoding"),
    H("origin", "Origin"),
    Connection,
    H("proxy-authorization", "Proxy-Authorization"),
    H("referer", "Referer"),
    Custom,
    H("cookie", "Cookie"),
    H("sec-fetch-dest", "Sec-Fetch-Dest"),
    H("sec-fetch-mode", "Sec-Fetch-Mode"),
    H("sec-fetch-site", "Sec-Fetch-Site"),
    H("if-modified-since", "If-Modified-Since"),
    H("if-none-match", "If-None-Match"),
    H("priority", "Priority"),
    H("te", "TE"),
];

/// Firefox, a subresource a redirect led to: built anew from the request
/// before it, like a script's ([`Via`]). `Origin` is where a redirected
/// `fetch()` across origins has it; no redirected subresource with one was
/// captured.
const FIREFOX_SUBRESOURCE_REDIRECTED: &[Slot] = &[
    H("host", "Host"),
    H("user-agent", "User-Agent"),
    H("accept", "Accept"),
    H("accept-language", "Accept-Language"),
    H("accept-encoding", "Accept-Encoding"),
    H("origin", "Origin"),
    H("referer", "Referer"),
    Connection,
    H("proxy-authorization", "Proxy-Authorization"),
    Custom,
    H("cookie", "Cookie"),
    H("sec-fetch-dest", "Sec-Fetch-Dest"),
    H("sec-fetch-mode", "Sec-Fetch-Mode"),
    H("sec-fetch-site", "Sec-Fetch-Site"),
    H("if-modified-since", "If-Modified-Since"),
    H("if-none-match", "If-None-Match"),
    H("priority", "Priority"),
    H("te", "TE"),
];

/// Chrome, a `fetch()` or an `XMLHttpRequest` of a page's script, as
/// Chrome 155 was captured sending them (`fetch_get`, `fetch_post_json`
/// and `xhr_get` in `tests/fixtures/fingerprints/browser/`).
///
/// There is no place for a header the table does not name. Chrome keeps
/// the headers a script sets in a hash map next to its own client hints,
/// so where one lands depends on its name and on how many there are, and
/// only a capture says where. A header without one is refused
/// ([`HeaderError::Unplaced`]) rather than sent where no Chrome puts it.
const CHROME_FETCH: &[Slot] = &[
    H("host", "Host"),
    Connection,
    H("proxy-authorization", "Proxy-Authorization"),
    H("content-length", "Content-Length"),
    H("sec-ch-ua-platform", "sec-ch-ua-platform"),
    H("user-agent", "User-Agent"),
    H("sec-ch-ua", "sec-ch-ua"),
    H("content-type", "Content-Type"),
    H("sec-ch-ua-mobile", "sec-ch-ua-mobile"),
    H("accept", "Accept"),
    H("origin", "Origin"),
    H("sec-fetch-site", "Sec-Fetch-Site"),
    H("sec-fetch-mode", "Sec-Fetch-Mode"),
    H("sec-fetch-dest", "Sec-Fetch-Dest"),
    H("referer", "Referer"),
    H("accept-encoding", "Accept-Encoding"),
    H("accept-language", "Accept-Language"),
    H("cookie", "Cookie"),
    H("priority", "Priority"),
];

/// What a script's request of Firefox begins with.
const FIREFOX_SCRIPT_HEAD: [Slot; 5] = [
    H("host", "Host"),
    H("user-agent", "User-Agent"),
    H("accept", "Accept"),
    H("accept-language", "Accept-Language"),
    H("accept-encoding", "Accept-Encoding"),
];

/// Where a connection's own headers go in a script's request of Firefox.
const FIREFOX_SCRIPT_CONNECTION: [Slot; 2] =
    [Connection, H("proxy-authorization", "Proxy-Authorization")];

/// How a request of a page's script or for its asset came about, which moves
/// its headers in Firefox: a redirected request is built anew from the one
/// before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Via {
    /// The page or its script asked for this address.
    #[default]
    Asked,
    /// A redirect led here, and the chain never left the page's origin; or
    /// it is no request of CORS, for which that makes no difference.
    Redirect,
    /// A redirect led here, and the chain is or was at another origin than
    /// the page's.
    RedirectAcross,
}

/// The order of a script's request of Firefox, as Camoufox 156 was captured
/// sending it (`tests/fixtures/http-preflight/`). `length` says what its
/// body is, `by_browser` which of `Pragma` and `Cache-Control` the browser
/// adds itself.
fn firefox_script(kind: RequestKind, via: Via, length: Length, by_browser: &[Slot]) -> Vec<Slot> {
    let mut slots = FIREFOX_SCRIPT_HEAD.to_vec();
    let body = [H("content-length", "Content-Length")];
    let referer = [H("referer", "Referer")];
    let origin = [H("origin", "Origin")];
    if via == Via::Asked {
        if kind == RequestKind::Fetch {
            slots.extend(referer);
        }
        slots.push(Custom);
        slots.extend(body.iter().filter(|_| length == Length::Body));
        slots.extend(origin);
        slots.extend(FIREFOX_SCRIPT_CONNECTION);
        if kind != RequestKind::Fetch {
            slots.extend(referer);
        }
    } else {
        // The body's own headers are set first, then the rest.
        if length == Length::Body {
            slots.push(H("content-type", "Content-Type"));
            slots.extend(body);
        }
        if via == Via::RedirectAcross {
            slots.extend(origin);
        }
        slots.push(Custom);
        slots.extend(referer);
        if via == Via::Redirect {
            slots.extend(origin);
        }
        slots.extend(FIREFOX_SCRIPT_CONNECTION);
    }
    slots.push(H("cookie", "Cookie"));
    slots.extend(FIREFOX_SCRIPT_END);
    slots.extend(by_browser);
    slots.extend(body.iter().filter(|_| length == Length::Zero));
    slots.push(H("te", "TE"));
    slots
}

/// What a script's request of Firefox ends with, but for what
/// [`firefox_script`] adds.
const FIREFOX_SCRIPT_END: [Slot; 4] = [
    H("sec-fetch-dest", "Sec-Fetch-Dest"),
    H("sec-fetch-mode", "Sec-Fetch-Mode"),
    H("sec-fetch-site", "Sec-Fetch-Site"),
    H("priority", "Priority"),
];

/// What the length of a script's request says, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    /// Nothing: the request has no body and needs none.
    None,
    /// A `POST` without a body says 0: near its end in a script's request of
    /// Firefox, elsewhere where the length of a body goes.
    Zero,
    /// The length of the body, beside its type.
    Body,
}

/// Firefox, the preflight of a script's request, whichever of the two APIs
/// made it.
fn firefox_preflight(by_browser: &[Slot]) -> Vec<Slot> {
    let mut slots = FIREFOX_SCRIPT_HEAD.to_vec();
    slots.extend([
        H(
            "access-control-request-method",
            "Access-Control-Request-Method",
        ),
        H(
            "access-control-request-headers",
            "Access-Control-Request-Headers",
        ),
        H("referer", "Referer"),
        H("origin", "Origin"),
    ]);
    slots.extend(FIREFOX_SCRIPT_CONNECTION);
    slots.extend(FIREFOX_SCRIPT_END);
    slots.extend(by_browser);
    slots.push(H("te", "TE"));
    slots
}

/// Where Firefox puts the two headers that keep a cache out of a request.
const NOT_FROM_CACHE: [Slot; 2] = [H("pragma", "Pragma"), H("cache-control", "Cache-Control")];

/// The headers with which a script takes the cache into its own hands: a
/// `fetch()` of Firefox that sets one goes past the browser's cache and says
/// so.
const CONDITIONAL: [&str; 5] = [
    "if-modified-since",
    "if-none-match",
    "if-unmodified-since",
    "if-match",
    "if-range",
];

/// Whether Firefox adds `Pragma` and `Cache-Control` to a script's request
/// and to its preflight.
pub(crate) fn goes_past_the_cache(kind: RequestKind, caller: &CallerHeaders) -> bool {
    kind == RequestKind::Fetch
        && caller
            .names()
            .any(|name| CONDITIONAL.contains(&name.as_str()))
}

/// The fixed order of a request. A script's request of Firefox has none of
/// its own here ([`firefox_script`]).
const fn table(family: Family, kind: RequestKind, via: Via) -> &'static [Slot] {
    match (family, kind, via) {
        (Family::Chrome, RequestKind::Document, _) => CHROME_DOCUMENT,
        (Family::Chrome, RequestKind::Fetch | RequestKind::Xhr, _) => CHROME_FETCH,
        (Family::Chrome, ..) => CHROME_SUBRESOURCE,
        (Family::Firefox, RequestKind::Document, _) => FIREFOX_DOCUMENT,
        (Family::Firefox, _, Via::Asked) => FIREFOX_SUBRESOURCE,
        (Family::Firefox, ..) => FIREFOX_SUBRESOURCE_REDIRECTED,
    }
}

/// Checks that every header of a caller has a place in a `fetch()` or an
/// `XMLHttpRequest` of a browser family. `Referer` names the page behind the
/// request.
///
/// # Errors
///
/// [`HeaderError::Unplaced`], naming the first that has none: for Chrome
/// everything its captures do not name, for Firefox what a script cannot
/// set and what the capture does not settle. `Authorization` never gets
/// here: it is on the denylist (D50).
pub(crate) fn check_scripted(
    family: Family,
    kind: RequestKind,
    has_body: bool,
    caller: &CallerHeaders,
) -> Result<(), HeaderError> {
    for (name, spelled, value) in caller.entries() {
        let reason = match (family, name.as_str()) {
            (Family::Chrome, name) if !is_slotted(CHROME_FETCH, name) => {
                "no capture of a real browser says where it goes"
            }
            (
                Family::Firefox,
                "dnt" | "x-http-method" | "x-http-method-override" | "x-method-override",
            ) => "a page's script cannot always set it",
            (Family::Firefox, "content-type")
                if kind == RequestKind::Xhr
                    && match sent_type(value) {
                        None => true,
                        // Captured with a body only.
                        Some(sent) => !has_body && sent != *value,
                    } =>
            {
                "the browser may write its charset anew, and no capture says how"
            }
            _ => continue,
        };
        return Err(HeaderError::Unplaced {
            name: spelled.to_owned(),
            kind: kind.api(),
            reason,
        });
    }
    Ok(())
}

/// The `Content-Type` an `XMLHttpRequest` of Firefox sends for the one its
/// script set: the text of the body goes out as UTF-8, so a type that names
/// another charset is written anew. `None` where that is not known: only a
/// type whose one parameter is its charset was captured.
fn sent_type(value: &HeaderValue) -> Option<HeaderValue> {
    let text = value.to_str().ok()?;
    let mut parts = text.split(';');
    let essence = parts.next().unwrap_or_default().trim();
    let parameters: Vec<&str> = parts.collect();
    let charset_of = |parameter: &str| {
        let (name, value) = parameter.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"').to_owned())
    };
    let Some(charset) = parameters.iter().find_map(|one| charset_of(one)) else {
        return Some(value.clone());
    };
    if charset.eq_ignore_ascii_case("utf-8") {
        return Some(value.clone());
    }
    let token = |text: &str| !text.is_empty() && text.bytes().all(is_token_byte);
    let (kind, subtype) = essence.split_once('/')?;
    if parameters.len() != 1 || !token(kind) || !token(subtype) || !token(&charset) {
        return None;
    }
    HeaderValue::from_str(&format!("{};charset=UTF-8", essence.to_ascii_lowercase())).ok()
}

/// Whether a byte may stand in a token (RFC 9110 §5.6.2): a header's name or
/// a method.
pub(crate) const fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// The headers a family sends on HTTP/2 only.
const fn http2_only(family: Family) -> &'static [&'static str] {
    match family {
        // Chrome puts its priority signal into the header only where the
        // protocol has stream priorities.
        Family::Chrome => &["priority"],
        Family::Firefox => &["te"],
    }
}

/// What a browser offers a non-trustworthy (`http://`) origin.
const PLAIN_ACCEPT_ENCODING: HeaderValue = HeaderValue::from_static("gzip, deflate");

fn accept_for(identity: &Identity, kind: RequestKind) -> HeaderValue {
    match (identity.family, kind) {
        (_, RequestKind::Document) => identity.accept_document.clone(),
        (_, RequestKind::Style) => HeaderValue::from_static("text/css,*/*;q=0.1"),
        (_, RequestKind::Script | RequestKind::Fetch | RequestKind::Xhr) => {
            HeaderValue::from_static("*/*")
        }
        (Family::Chrome, RequestKind::Image) => HeaderValue::from_static(
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        ),
        (Family::Firefox, RequestKind::Image) => HeaderValue::from_static(
            "image/avif,image/webp,image/png,image/svg+xml,image/*;q=0.8,*/*;q=0.5",
        ),
    }
}

/// The priority signal of a request; `None` where the browser sends none.
fn priority_for(family: Family, kind: RequestKind, markup: Markup) -> Option<HeaderValue> {
    Some(HeaderValue::from_static(match (family, kind) {
        (_, RequestKind::Document) => "u=0, i",
        (Family::Chrome, RequestKind::Style) => "u=0",
        (Family::Chrome, RequestKind::Script) => "u=1",
        (Family::Chrome, RequestKind::Image | RequestKind::Fetch | RequestKind::Xhr) => "u=1, i",
        (Family::Firefox, RequestKind::Style) => match (markup.load, markup.hint) {
            (Load::Ahead, _) | (_, Hint::High) => "u=0",
            (Load::Later, _) => "u=4",
            _ => "u=2",
        },
        (Family::Firefox, RequestKind::Script) => match (markup.load, markup.hint) {
            (Load::Ahead, _) | (_, Hint::High) => "u=1",
            // `u=3`, which a request without the header has.
            (Load::Later, _) | (_, Hint::Low) => return None,
            _ => "u=2",
        },
        (Family::Firefox, RequestKind::Image) => "u=6",
        (Family::Firefox, RequestKind::Fetch) => "u=4",
        // Firefox gives an XMLHttpRequest no priority header.
        (Family::Firefox, RequestKind::Xhr) => return None,
    }))
}

/// Everything that decides the headers of one request.
#[derive(Debug, Clone, Copy)]
pub struct HeaderPlan<'a> {
    /// Who the client is.
    pub identity: &'a Identity,
    /// What the request is for.
    pub kind: RequestKind,
    /// How the page's markup asks for it.
    pub markup: Markup,
    /// The method.
    pub method: &'a Method,
    /// The target.
    pub url: &'a Url,
    /// How the target relates to the page that caused the request.
    pub site: FetchSite,
    /// The `Referer` value, already cut down to what the page would send.
    pub referer: Option<&'a str>,
    /// The origin of the page that caused the request: sent with a
    /// navigation that carries a body, and with a scripted request or one of
    /// CORS that is not a same-origin `GET` or `HEAD`.
    pub origin: Option<&'a str>,
    /// How a script's request or an asset's came to this target; a
    /// navigation's place for a header does not depend on it.
    pub via: Via,
    /// Whether the request carries a body.
    pub has_body: bool,
    /// The caller's headers.
    pub caller: &'a CallerHeaders,
    /// Headers Kage itself adds: the validators of a cached subresource.
    pub conditional: &'a [(HeaderName, HeaderValue)],
}

/// The headers of one request and the order they go on the wire in.
///
/// # Errors
///
/// Fails when a referer or origin is not a valid header value.
#[allow(clippy::too_many_lines)] // Every header of a request, slot by slot.
pub fn build(plan: &HeaderPlan<'_>) -> Result<(HeaderMap, HeaderOrder), HeaderError> {
    let identity = plan.identity;
    let family = identity.family;
    let trustworthy = site::is_trustworthy(plan.url);
    if plan.kind.is_scripted() {
        check_scripted(family, plan.kind, plan.has_body, plan.caller)?;
    }
    let mut headers = HeaderMap::with_capacity(24);

    headers.insert(USER_AGENT, identity.user_agent.clone());
    if trustworthy && let Some(hints) = &identity.client_hints {
        headers.insert("sec-ch-ua", hints.brands.clone());
        headers.insert("sec-ch-ua-mobile", hints.mobile.clone());
        headers.insert("sec-ch-ua-platform", hints.platform.clone());
    }
    headers.insert(ACCEPT, accept_for(identity, plan.kind));
    headers.insert(
        ACCEPT_ENCODING,
        if trustworthy {
            identity.accept_encoding.clone()
        } else {
            PLAIN_ACCEPT_ENCODING
        },
    );
    headers.insert(ACCEPT_LANGUAGE, identity.accept_language.clone());
    if plan.kind.is_document() {
        headers.insert("upgrade-insecure-requests", HeaderValue::from_static("1"));
    }
    if trustworthy {
        headers.insert(
            "sec-fetch-site",
            HeaderValue::from_static(plan.site.as_str()),
        );
        let mode = match plan.markup.cors {
            Cors::No => plan.kind.mode(),
            Cors::Anonymous | Cors::Credentials => "cors",
        };
        headers.insert("sec-fetch-mode", HeaderValue::from_static(mode));
        headers.insert("sec-fetch-dest", HeaderValue::from_static(plan.kind.dest()));
        if plan.kind.is_document() {
            // A navigation is always the user's doing here: a typed
            // address or a followed link.
            headers.insert("sec-fetch-user", HeaderValue::from_static("?1"));
        }
    }
    if let Some(priority) = priority_for(family, plan.kind, plan.markup) {
        headers.insert("priority", priority);
    }
    if family == Family::Firefox {
        headers.insert("te", HeaderValue::from_static("trailers"));
    }
    if let Some(referer) = plan.referer {
        headers.insert(
            REFERER,
            HeaderValue::from_str(referer).map_err(|_| HeaderError::InvalidValue {
                name: "Referer".to_owned(),
            })?,
        );
    }
    if *plan.method == Method::POST && plan.kind.is_document() {
        // Only a form makes a navigation a POST.
        if let Some(origin) = plan.origin {
            headers.insert(
                ORIGIN,
                HeaderValue::from_str(origin).map_err(|_| HeaderError::InvalidValue {
                    name: "Origin".to_owned(),
                })?,
            );
        }
        if !plan.has_body {
            // A form without fields says what it would have sent. A type of
            // the caller's takes its place below.
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(FORM));
        }
        if family == Family::Chrome {
            // Chrome marks a form submission as not to be served from cache.
            headers.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=0"));
        }
    }
    if plan.kind.is_scripted() || plan.markup.cors != Cors::No {
        // A request of CORS names its page's origin whenever it changes
        // something or leaves the origin.
        let safe = matches!(*plan.method, Method::GET | Method::HEAD);
        if (!safe || plan.site != FetchSite::SameOrigin)
            && let Some(origin) = plan.origin
        {
            headers.insert(
                ORIGIN,
                HeaderValue::from_str(origin).map_err(|_| HeaderError::InvalidValue {
                    name: "Origin".to_owned(),
                })?,
            );
        }
    }
    for (name, value) in plan.conditional {
        headers.insert(name.clone(), value.clone());
    }
    if length_of(plan) == Length::Zero {
        // wreq says it over HTTP/2 only; a browser always does (F663).
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("0"));
    }

    let slots = if family == Family::Firefox && plan.kind.is_scripted() {
        Cow::Owned(firefox_scripted(plan, &mut headers))
    } else {
        Cow::Borrowed(table(family, plan.kind, plan.via))
    };
    let mut custom = Vec::new();
    for entry in &plan.caller.entries {
        // The Referer is the page the request comes from; `plan.referer`
        // already holds what that page would send.
        if entry.name == REFERER {
            continue;
        }
        if !is_slotted(&slots, entry.name.as_str()) {
            custom.push((entry.name.clone(), entry.spelled.clone()));
        }
        let value = if plan.kind == RequestKind::Xhr
            && family == Family::Firefox
            && entry.name == CONTENT_TYPE
        {
            sent_type(&entry.value)
        } else {
            None
        };
        headers.insert(
            entry.name.clone(),
            value.unwrap_or_else(|| entry.value.clone()),
        );
    }

    Ok((
        headers,
        HeaderOrder {
            family,
            slots,
            custom,
            connection: connection_name(family, plan.url),
        },
    ))
}

/// The type of what a form sends that names none.
const FORM: &str = "application/x-www-form-urlencoded";

const fn length_of(plan: &HeaderPlan<'_>) -> Length {
    if plan.has_body {
        Length::Body
    } else if matches!(*plan.method, Method::POST) {
        Length::Zero
    } else {
        Length::None
    }
}

/// The order of a script's request of Firefox, and what the browser adds to
/// it because of what the script set.
fn firefox_scripted(plan: &HeaderPlan<'_>, headers: &mut HeaderMap) -> Vec<Slot> {
    let caller = plan.caller;
    let length = length_of(plan);
    if caller.get(&RANGE).is_some() {
        // A part of a coded body is of no use.
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }
    let mut by_browser = Vec::new();
    if goes_past_the_cache(plan.kind, caller) {
        // One the script set itself stays the script's.
        for (name, slot) in [PRAGMA, CACHE_CONTROL].into_iter().zip(NOT_FROM_CACHE) {
            if caller.get(&name).is_none() {
                headers.insert(name, HeaderValue::from_static("no-cache"));
                by_browser.push(slot);
            }
        }
    }
    firefox_script(plan.kind, plan.via, length, &by_browser)
}

/// What decides the headers of a preflight.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PreflightPlan<'a> {
    pub identity: &'a Identity,
    pub url: &'a Url,
    /// How the target relates to the page, whatever redirects led to it.
    pub site: FetchSite,
    pub referer: Option<&'a str>,
    pub origin: &'a str,
    /// The method of the request that is asked for.
    pub method: &'a Method,
    /// The names of its headers beyond the safelist, as they are sent.
    pub names: &'a str,
    /// Whether that request goes past the browser's cache.
    pub past_the_cache: bool,
}

/// The headers of the preflight Firefox sends and their order.
pub(crate) fn build_preflight(
    plan: &PreflightPlan<'_>,
) -> Result<(HeaderMap, HeaderOrder), HeaderError> {
    let value = |name: &str, text: &str| {
        HeaderValue::from_str(text).map_err(|_| HeaderError::InvalidValue {
            name: name.to_owned(),
        })
    };
    let nothing = CallerHeaders::none();
    let (mut headers, _) = build(&HeaderPlan {
        identity: plan.identity,
        kind: RequestKind::Fetch,
        markup: Markup::default(),
        method: &Method::OPTIONS,
        url: plan.url,
        site: plan.site,
        referer: plan.referer,
        origin: Some(plan.origin),
        via: Via::Asked,
        has_body: false,
        caller: &nothing,
        conditional: &[],
    })?;
    headers.insert(
        ACCESS_CONTROL_REQUEST_METHOD,
        value("Access-Control-Request-Method", plan.method.as_str())?,
    );
    headers.insert(
        ACCESS_CONTROL_REQUEST_HEADERS,
        value("Access-Control-Request-Headers", plan.names)?,
    );
    let mut by_browser: &[Slot] = &[];
    if plan.past_the_cache {
        headers.insert(PRAGMA, HeaderValue::from_static("no-cache"));
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        by_browser = &NOT_FROM_CACHE;
    }
    let family = plan.identity.family;
    Ok((
        headers,
        HeaderOrder {
            family,
            slots: Cow::Owned(firefox_preflight(by_browser)),
            custom: Vec::new(),
            connection: connection_name(family, plan.url),
        },
    ))
}

/// The name of the HTTP/1.1 connection header. A plain request is sent to
/// the proxy in absolute form; Chrome then names the header after the proxy.
fn connection_name(family: Family, url: &Url) -> &'static str {
    match family {
        Family::Chrome if url.scheme() == "http" => "Proxy-Connection",
        _ => "Connection",
    }
}

fn is_slotted(slots: &[Slot], name: &str) -> bool {
    slots
        .iter()
        .any(|slot| matches!(slot, H(lower, _) if *lower == name))
}

/// `x-requested-with` as `X-Requested-With`.
fn title_case(name: &str) -> String {
    let mut spelled = String::with_capacity(name.len());
    let mut start = true;
    for character in name.chars() {
        if start {
            spelled.push(character.to_ascii_uppercase());
        } else {
            spelled.push(character);
        }
        start = character == '-';
    }
    spelled
}

/// The order and spelling of one request's headers on the wire. wreq calls
/// it when it serializes the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderOrder {
    family: Family,
    slots: Cow<'static, [Slot]>,
    /// The caller's headers without a place in the table, in the caller's
    /// order, each with the caller's spelling.
    custom: Vec<(HeaderName, String)>,
    /// The name of the HTTP/1.1 connection header.
    connection: &'static str,
}

impl HeaderOrder {
    /// Headers present that are neither in the table nor announced by the
    /// caller. Nothing adds such a header today; if something does, it is
    /// sent at the caller's place rather than lost.
    fn strays(&self, headers: &HeaderMap) -> Vec<HeaderName> {
        headers
            .keys()
            .filter(|name| {
                !is_slotted(&self.slots, name.as_str())
                    && !self.custom.iter().any(|(custom, _)| custom == *name)
            })
            .cloned()
            .collect()
    }

    /// The header names in the order they go out on HTTP/2, for a map that
    /// holds what wreq will have added by then. For tests and evidence.
    pub fn http2_names(&self, headers: &HeaderMap) -> Vec<String> {
        let mut sorted = headers.clone();
        self.call(&mut sorted);
        let mut names: Vec<String> = Vec::new();
        for name in sorted.keys() {
            names.push(name.as_str().to_owned());
        }
        names
    }

    /// The header lines as they go out on HTTP/1.1, for a map that holds
    /// what wreq will have added by then. For tests and evidence.
    pub fn http1_lines(&self, headers: &HeaderMap) -> Vec<(String, String)> {
        let mut remaining = headers.clone();
        let mut lines = Vec::new();
        self.call_visit(&mut remaining, &mut |name, value| {
            lines.push((
                String::from_utf8_lossy(name.as_ref()).into_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            ));
        });
        lines
    }
}

impl OnPreserveHeaderCallback for HeaderOrder {
    /// HTTP/2: sorts the fields into the table's order.
    fn call(&self, headers: &mut HeaderMap) {
        let strays = self.strays(headers);
        let mut sorted = HeaderMap::with_capacity(headers.len());
        let mut take = |headers: &mut HeaderMap, name: &HeaderName| {
            for value in headers.get_all(name) {
                sorted.append(name.clone(), value.clone());
            }
            headers.remove(name);
        };
        for slot in self.slots.iter() {
            match slot {
                H(lower, _) => {
                    // `host` is never a field on HTTP/2; the authority is a
                    // pseudo-header.
                    if let Ok(name) = HeaderName::from_bytes(lower.as_bytes()) {
                        take(headers, &name);
                    }
                }
                Connection => {}
                Custom => {
                    for (name, _) in &self.custom {
                        take(headers, name);
                    }
                    for name in &strays {
                        take(headers, name);
                    }
                }
            }
        }
        *headers = sorted;
    }

    /// HTTP/1.1: writes the fields in the table's order with the browser's
    /// spelling, adds the connection header, and leaves out what the family
    /// sends on HTTP/2 only.
    fn call_visit(
        &self,
        headers: &mut HeaderMap,
        dst: &mut dyn FnMut(&dyn AsRef<[u8]>, &HeaderValue),
    ) {
        let strays = self.strays(headers);
        let keep_alive = HeaderValue::from_static("keep-alive");
        for slot in self.slots.iter() {
            match slot {
                H(lower, spelled) => {
                    if !http2_only(self.family).contains(lower) {
                        for value in headers.get_all(*lower) {
                            dst(spelled, value);
                        }
                    }
                    headers.remove(*lower);
                }
                Connection => dst(&self.connection, &keep_alive),
                Custom => {
                    for (name, spelled) in &self.custom {
                        for value in headers.get_all(name) {
                            dst(spelled, value);
                        }
                        headers.remove(name);
                    }
                    for name in &strays {
                        let spelled = title_case(name.as_str());
                        for value in headers.get_all(name) {
                            dst(&spelled, value);
                        }
                        headers.remove(name);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use http::Method;
    use http::header::{COOKIE, HOST, HeaderMap, HeaderName, HeaderValue, REFERER};
    use kage_core::domain::ClaimedOs;
    use url::Url;

    use super::{
        CallerHeaders, DEFAULT_LANGUAGES, FORWARDING_HEADERS, FetchSite, HeaderError, HeaderPlan,
        Identity, IdentityOverride, MAX_CALLER_HEADERS, Markup, RequestKind, Via, accept_language,
        build, check_scripted, denied_reason, sent_type, title_case,
    };
    use crate::profile::{Family, ProfileChoice};

    const FIREFOX_LINUX_UA: &str =
        "Mozilla/5.0 (X11; Linux x86_64; rv:151.0) Gecko/20100101 Firefox/151.0";

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn identity(profile: &str, os: ClaimedOs, languages: &[&str]) -> Identity {
        Identity::new(
            &ProfileChoice::named(profile, os).unwrap(),
            languages,
            &IdentityOverride::default(),
        )
        .unwrap()
    }

    fn chrome() -> Identity {
        identity("chrome_149", ClaimedOs::Windows, &DEFAULT_LANGUAGES)
    }

    fn firefox() -> Identity {
        identity("firefox_151", ClaimedOs::Windows, &DEFAULT_LANGUAGES)
    }

    struct Case<'a> {
        identity: &'a Identity,
        kind: RequestKind,
        method: Method,
        url: &'a str,
        site: FetchSite,
        referer: Option<&'a str>,
        origin: Option<&'a str>,
        has_body: bool,
        caller: CallerHeaders,
    }

    impl<'a> Case<'a> {
        fn navigation(identity: &'a Identity, url: &'a str) -> Self {
            Self {
                identity,
                kind: RequestKind::Document,
                method: Method::GET,
                url,
                site: FetchSite::None,
                referer: None,
                origin: None,
                has_body: false,
                caller: CallerHeaders::none(),
            }
        }

        fn built(&self) -> (HeaderMap, super::HeaderOrder) {
            let target = url(self.url);
            build(&HeaderPlan {
                identity: self.identity,
                kind: self.kind,
                markup: Markup::default(),
                method: &self.method,
                url: &target,
                site: self.site,
                referer: self.referer,
                origin: self.origin,
                via: Via::Asked,
                has_body: self.has_body,
                caller: &self.caller,
                conditional: &[],
            })
            .unwrap()
        }

        /// The HTTP/2 field names once wreq has added the cookies.
        fn http2(&self, with_cookie: bool) -> Vec<String> {
            let (mut headers, order) = self.built();
            if with_cookie {
                headers.append(COOKIE, HeaderValue::from_static("a=1"));
                headers.append(COOKIE, HeaderValue::from_static("b=2"));
            }
            if self.has_body {
                headers.insert("content-length", HeaderValue::from_static("7"));
            }
            order.http2_names(&headers)
        }

        /// The HTTP/1.1 header lines once wreq has added host and cookies.
        fn http1(&self, with_cookie: bool) -> Vec<(String, String)> {
            let (mut headers, order) = self.built();
            headers.insert(HOST, HeaderValue::from_static("example.org"));
            if with_cookie {
                headers.insert(COOKIE, HeaderValue::from_static("a=1; b=2"));
            }
            if self.has_body {
                headers.insert("content-length", HeaderValue::from_static("7"));
            }
            order.http1_lines(&headers)
        }
    }

    fn names(lines: &[(String, String)]) -> Vec<&str> {
        lines.iter().map(|(name, _)| name.as_str()).collect()
    }

    fn value<'a>(lines: &'a [(String, String)], name: &str) -> Option<&'a str> {
        lines
            .iter()
            .find(|(found, _)| found == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn a_typed_chrome_navigation_over_http2_is_the_profiles_own_set() {
        let chrome = chrome();
        let case = Case::navigation(&chrome, "https://example.org/");

        assert_eq!(
            case.http2(false),
            [
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "upgrade-insecure-requests",
                "user-agent",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-user",
                "sec-fetch-dest",
                "accept-encoding",
                "accept-language",
                "priority",
            ]
        );
        let (headers, _) = case.built();
        assert_eq!(headers["sec-fetch-site"], "none");
        assert_eq!(headers["sec-fetch-mode"], "navigate");
        assert_eq!(headers["sec-fetch-user"], "?1");
        assert_eq!(headers["sec-fetch-dest"], "document");
        assert_eq!(headers["accept-encoding"], "gzip, deflate, br, zstd");
        assert_eq!(headers["accept-language"], "en-US,en;q=0.9");
        assert_eq!(headers["priority"], "u=0, i");
        assert_eq!(headers["sec-ch-ua-platform"], "\"Windows\"");
    }

    #[test]
    fn chrome_puts_the_referer_after_the_fetch_metadata_and_cookies_before_priority() {
        let chrome = chrome();
        let mut case = Case::navigation(&chrome, "https://example.org/item/9");
        case.site = FetchSite::SameOrigin;
        case.referer = Some("https://example.org/list");

        assert_eq!(
            case.http2(true),
            [
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "upgrade-insecure-requests",
                "user-agent",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-user",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "cookie",
                "priority",
            ]
        );
        let (headers, _) = case.built();
        assert_eq!(headers["sec-fetch-site"], "same-origin");
        assert_eq!(headers[REFERER], "https://example.org/list");
        // A followed link is still a navigation the user caused.
        assert_eq!(headers["sec-fetch-mode"], "navigate");
        assert_eq!(headers["sec-fetch-user"], "?1");
    }

    #[test]
    fn a_typed_firefox_navigation_over_http2_is_the_profiles_own_set() {
        let firefox = firefox();
        let case = Case::navigation(&firefox, "https://example.org/");

        assert_eq!(
            case.http2(false),
            [
                "user-agent",
                "accept",
                "accept-language",
                "accept-encoding",
                "upgrade-insecure-requests",
                "sec-fetch-dest",
                "sec-fetch-mode",
                "sec-fetch-site",
                "sec-fetch-user",
                "priority",
                "te",
            ]
        );
        let (headers, _) = case.built();
        // Firefox 151 weights its languages the way Chrome does (since 147).
        assert_eq!(headers["accept-language"], "en-US,en;q=0.9");
        assert_eq!(headers["te"], "trailers");
        assert!(!headers.contains_key("sec-ch-ua"));
    }

    #[test]
    fn firefox_puts_referer_and_cookies_before_upgrade_insecure_requests() {
        let firefox = firefox();
        let mut case = Case::navigation(&firefox, "https://shop.example.org/");
        case.site = FetchSite::SameSite;
        case.referer = Some("https://www.example.org/");

        assert_eq!(
            case.http2(true),
            [
                "user-agent",
                "accept",
                "accept-language",
                "accept-encoding",
                "referer",
                "cookie",
                "upgrade-insecure-requests",
                "sec-fetch-dest",
                "sec-fetch-mode",
                "sec-fetch-site",
                "sec-fetch-user",
                "priority",
                "te",
            ]
        );
        assert_eq!(case.built().0["sec-fetch-site"], "same-site");
    }

    #[test]
    fn every_cookie_crumb_keeps_its_place_on_http2() {
        let chrome = chrome();
        let case = Case::navigation(&chrome, "https://example.org/");
        let (mut headers, order) = case.built();
        headers.append(COOKIE, HeaderValue::from_static("a=1"));
        headers.append(COOKIE, HeaderValue::from_static("b=2"));
        headers.append(COOKIE, HeaderValue::from_static("c=3"));

        let mut sorted = headers.clone();
        wreq_proto::ext::OnPreserveHeaderCallback::call(&order, &mut sorted);

        let crumbs: Vec<&str> = sorted
            .get_all(COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect();
        assert_eq!(crumbs, ["a=1", "b=2", "c=3"]);
        assert_eq!(sorted.len(), headers.len());
        let flat: Vec<&str> = sorted.iter().map(|(name, _)| name.as_str()).collect();
        let first_cookie = flat.iter().position(|name| *name == "cookie").unwrap();
        assert_eq!(
            &flat[first_cookie..],
            ["cookie", "cookie", "cookie", "priority"]
        );
    }

    #[test]
    fn chrome_over_http1_inside_a_tunnel_uses_its_own_spelling_and_no_priority() {
        let chrome = chrome();
        let mut case = Case::navigation(&chrome, "https://example.org/item/9");
        case.site = FetchSite::CrossSite;
        case.referer = Some("https://www.example.com/");

        let lines = case.http1(true);

        assert_eq!(
            names(&lines),
            [
                "Host",
                "Connection",
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "Upgrade-Insecure-Requests",
                "User-Agent",
                "Accept",
                "Sec-Fetch-Site",
                "Sec-Fetch-Mode",
                "Sec-Fetch-User",
                "Sec-Fetch-Dest",
                "Referer",
                "Accept-Encoding",
                "Accept-Language",
                "Cookie",
            ]
        );
        assert_eq!(value(&lines, "Connection"), Some("keep-alive"));
        assert_eq!(value(&lines, "Sec-Fetch-Site"), Some("cross-site"));
        assert_eq!(value(&lines, "Cookie"), Some("a=1; b=2"));
    }

    #[test]
    fn a_plain_http_origin_gets_no_client_hints_no_fetch_metadata_and_no_brotli() {
        let chrome = chrome();
        let mut case = Case::navigation(&chrome, "http://site.kage.test/list");
        case.site = FetchSite::SameOrigin;
        case.referer = Some("http://site.kage.test/");

        let lines = case.http1(true);

        assert_eq!(
            names(&lines),
            [
                "Host",
                "Proxy-Connection",
                "Upgrade-Insecure-Requests",
                "User-Agent",
                "Accept",
                "Referer",
                "Accept-Encoding",
                "Accept-Language",
                "Cookie",
            ]
        );
        assert_eq!(value(&lines, "Accept-Encoding"), Some("gzip, deflate"));
        assert_eq!(value(&lines, "Proxy-Connection"), Some("keep-alive"));

        let firefox = firefox();
        let lines = Case::navigation(&firefox, "http://site.kage.test/").http1(false);
        assert_eq!(
            names(&lines),
            [
                "Host",
                "User-Agent",
                "Accept",
                "Accept-Language",
                "Accept-Encoding",
                "Connection",
                "Upgrade-Insecure-Requests",
                "Priority",
            ]
        );
        assert_eq!(value(&lines, "Accept-Encoding"), Some("gzip, deflate"));
    }

    #[test]
    fn this_machine_is_trustworthy_even_over_plain_http() {
        let chrome = chrome();
        let lines = Case::navigation(&chrome, "http://127.0.0.1:8080/ip").http1(false);

        assert!(names(&lines).contains(&"sec-ch-ua"));
        assert_eq!(value(&lines, "Sec-Fetch-Site"), Some("none"));
        assert_eq!(
            value(&lines, "Accept-Encoding"),
            Some("gzip, deflate, br, zstd")
        );
    }

    #[test]
    fn firefox_over_http1_keeps_priority_and_drops_te() {
        let firefox = firefox();
        let mut case = Case::navigation(&firefox, "https://example.org/a");
        case.site = FetchSite::SameOrigin;
        case.referer = Some("https://example.org/");

        let lines = case.http1(true);

        assert_eq!(
            names(&lines),
            [
                "Host",
                "User-Agent",
                "Accept",
                "Accept-Language",
                "Accept-Encoding",
                "Connection",
                "Referer",
                "Cookie",
                "Upgrade-Insecure-Requests",
                "Sec-Fetch-Dest",
                "Sec-Fetch-Mode",
                "Sec-Fetch-Site",
                "Sec-Fetch-User",
                "Priority",
            ]
        );
    }

    #[test]
    fn a_form_submission_carries_length_origin_and_type_in_the_browsers_places() {
        let caller =
            CallerHeaders::parse(&[("Content-Type", "application/x-www-form-urlencoded")]).unwrap();
        let chrome = chrome();
        let mut case = Case::navigation(&chrome, "https://example.org/login");
        case.method = Method::POST;
        case.has_body = true;
        case.site = FetchSite::SameOrigin;
        case.referer = Some("https://example.org/login");
        case.origin = Some("https://example.org");
        case.caller = caller.clone();

        assert_eq!(
            case.http2(false),
            [
                "content-length",
                "cache-control",
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "upgrade-insecure-requests",
                "content-type",
                "user-agent",
                "origin",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-user",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "priority",
            ]
        );
        assert_eq!(case.built().0["cache-control"], "max-age=0");

        let firefox = firefox();
        let mut case = Case::navigation(&firefox, "https://example.org/login");
        case.method = Method::POST;
        case.has_body = true;
        case.site = FetchSite::SameOrigin;
        case.referer = Some("https://example.org/login");
        case.origin = Some("https://example.org");
        case.caller = caller;
        assert_eq!(
            case.http2(true),
            [
                "user-agent",
                "accept",
                "accept-language",
                "accept-encoding",
                "content-type",
                "content-length",
                "origin",
                "referer",
                "cookie",
                "upgrade-insecure-requests",
                "sec-fetch-dest",
                "sec-fetch-mode",
                "sec-fetch-site",
                "sec-fetch-user",
                "priority",
                "te",
            ]
        );
        assert!(!case.built().0.contains_key("cache-control"));
    }

    #[test]
    fn subresources_have_their_own_accept_metadata_and_order() {
        let chrome = chrome();
        for (kind, accept, dest, priority) in [
            (RequestKind::Style, "text/css,*/*;q=0.1", "style", "u=0"),
            (RequestKind::Script, "*/*", "script", "u=1"),
            (
                RequestKind::Image,
                "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
                "image",
                "u=1, i",
            ),
        ] {
            let mut case = Case::navigation(&chrome, "https://example.org/static/a");
            case.kind = kind;
            case.site = FetchSite::SameOrigin;
            case.referer = Some("https://example.org/");
            let (headers, _) = case.built();

            assert_eq!(headers["accept"], accept);
            assert_eq!(headers["sec-fetch-dest"], dest);
            assert_eq!(headers["sec-fetch-mode"], "no-cors");
            assert_eq!(headers["priority"], priority);
            assert!(!headers.contains_key("upgrade-insecure-requests"));
            assert!(!headers.contains_key("sec-fetch-user"));
            assert_eq!(
                case.http2(true),
                [
                    "sec-ch-ua-platform",
                    "user-agent",
                    "sec-ch-ua",
                    "sec-ch-ua-mobile",
                    "accept",
                    "sec-fetch-site",
                    "sec-fetch-mode",
                    "sec-fetch-dest",
                    "referer",
                    "accept-encoding",
                    "accept-language",
                    "cookie",
                    "priority",
                ]
            );
        }

        let firefox = firefox();
        let mut case = Case::navigation(&firefox, "https://example.org/static/a.css");
        case.kind = RequestKind::Style;
        case.site = FetchSite::SameOrigin;
        case.referer = Some("https://example.org/");
        assert_eq!(
            case.http2(true),
            [
                "user-agent",
                "accept",
                "accept-language",
                "accept-encoding",
                "referer",
                "cookie",
                "sec-fetch-dest",
                "sec-fetch-mode",
                "sec-fetch-site",
                "priority",
                "te",
            ]
        );
        assert_eq!(case.built().0["priority"], "u=2");
    }

    #[test]
    fn caller_headers_go_to_the_familys_place_and_unknown_names_before_the_cookies() {
        let caller = CallerHeaders::parse(&[
            ("X-Requested-With", "XMLHttpRequest"),
            ("accept", "application/json"),
            ("If-None-Match", "\"v1\""),
            ("x-trace", "7"),
            ("Referer", "https://example.org/whole/page?q=1"),
        ])
        .unwrap();
        let chrome = chrome();
        let mut case = Case::navigation(&chrome, "https://example.org/api");
        case.caller = caller.clone();
        case.site = FetchSite::SameOrigin;
        case.referer = Some("https://example.org/whole/page?q=1");

        assert_eq!(
            case.http2(true),
            [
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "upgrade-insecure-requests",
                "user-agent",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-user",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "x-requested-with",
                "x-trace",
                "cookie",
                "if-none-match",
                "priority",
            ]
        );
        let (headers, _) = case.built();
        assert_eq!(headers["accept"], "application/json");

        // On HTTP/1.1 a custom name keeps the caller's spelling.
        let lines = case.http1(true);
        let position = |name: &str| names(&lines).iter().position(|found| *found == name);
        assert!(position("X-Requested-With").is_some());
        assert!(position("x-trace").is_some());
        assert!(position("x-trace") < position("Cookie"));

        let firefox = firefox();
        let mut case = Case::navigation(&firefox, "https://example.org/api");
        case.caller = caller;
        let order = case.http2(true);
        let position = |name: &str| order.iter().position(|found| found == name).unwrap();
        assert!(position("x-requested-with") < position("cookie"));
        assert!(position("if-none-match") < position("priority"));
    }

    #[test]
    fn a_header_nobody_announced_is_sent_at_the_callers_place() {
        let chrome = chrome();
        let case = Case::navigation(&chrome, "https://example.org/");
        let (mut headers, order) = case.built();
        headers.insert("x-added-later", HeaderValue::from_static("1"));
        headers.insert(COOKIE, HeaderValue::from_static("a=1"));

        let names = order.http2_names(&headers);
        let position = |name: &str| names.iter().position(|found| found == name).unwrap();
        assert!(position("x-added-later") > position("accept-language"));
        assert!(position("x-added-later") < position("cookie"));

        headers.insert(HOST, HeaderValue::from_static("example.org"));
        let lines = order.http1_lines(&headers);
        assert!(lines.iter().any(|(name, _)| name == "X-Added-Later"));
        assert_eq!(title_case("x-requested-with"), "X-Requested-With");
    }

    #[test]
    fn the_denylist_names_what_it_refuses() {
        for name in [
            "User-Agent",
            "user-agent",
            "Sec-CH-UA",
            "sec-ch-ua-platform",
            "Sec-Fetch-Site",
            "sec-fetch-dest",
            "Sec-GPC",
            "Accept-Encoding",
            "Accept-Language",
            "Cookie",
            "Authorization",
            "Host",
            "Connection",
            "Content-Length",
            "Transfer-Encoding",
            "TE",
            "Upgrade",
            "Keep-Alive",
            "Proxy-Authorization",
            "Proxy-Connection",
            "Priority",
            "Upgrade-Insecure-Requests",
            "Origin",
            "Expect",
            "Via",
            "Access-Control-Request-Method",
        ] {
            assert!(denied_reason(name).is_some(), "{name} should be denied");
            let error = CallerHeaders::parse(&[(name, "x")]).unwrap_err();
            assert!(
                matches!(&error, HeaderError::Denied { name: found, .. } if found == name),
                "{name}: {error:?}"
            );
            assert!(error.to_string().contains(name), "{error}");
        }
        for name in [
            "Accept",
            "Referer",
            "Content-Type",
            "Cache-Control",
            "Pragma",
            "If-None-Match",
            "If-Modified-Since",
            "Range",
            "DNT",
            "X-Requested-With",
            "X-Api-Key",
            "Secret-Token",
            "Security",
        ] {
            assert_eq!(denied_reason(name), None, "{name} should be allowed");
        }
    }

    /// D50: a credential of the caller's own is level 0's to send, and the
    /// refusal says so.
    #[test]
    fn a_callers_authorization_is_refused_and_the_refusal_names_level_0() {
        for name in ["Authorization", "authorization", "AUTHORIZATION"] {
            let error = CallerHeaders::parse(&[(name, "Bearer t")]).unwrap_err();
            assert!(
                matches!(&error, HeaderError::Denied { name: found, .. } if found == name),
                "{error:?}"
            );
            assert!(error.to_string().contains("level 0"), "{error}");
        }
        assert!(CallerHeaders::parse_plain(&[("Authorization", "Bearer t")]).is_ok());
    }

    /// One test per forwarding header (follow-up F34): it is refused by
    /// name however it is spelled, and nothing is built with it.
    macro_rules! forwarding_header_is_denied {
        ($( $test:ident => $name:literal, )+) => {
            $(
                #[test]
                fn $test() {
                    assert!(FORWARDING_HEADERS.contains(&$name.to_ascii_lowercase().as_str()));
                    for spelled in [$name.to_owned(), $name.to_ascii_lowercase(), $name.to_ascii_uppercase()] {
                        let reason = denied_reason(&spelled).unwrap();
                        assert!(reason.contains("a browser never sends it"), "{reason}");
                        let error = CallerHeaders::parse(&[(spelled.as_str(), "203.0.113.7")]).unwrap_err();
                        assert!(
                            matches!(&error, HeaderError::Denied { name: found, .. } if *found == spelled),
                            "{spelled}: {error:?}"
                        );
                        assert!(error.to_string().contains(&spelled), "{error}");
                    }
                }
            )+
        };
    }

    forwarding_header_is_denied! {
        x_forwarded_for_is_denied => "X-Forwarded-For",
        forwarded_is_denied => "Forwarded",
        x_real_ip_is_denied => "X-Real-IP",
        true_client_ip_is_denied => "True-Client-IP",
        x_client_ip_is_denied => "X-Client-IP",
        cf_connecting_ip_is_denied => "CF-Connecting-IP",
    }

    #[test]
    fn the_rest_of_the_forwarding_families_is_denied_too() {
        for name in [
            "X-Forwarded-Host",
            "X-Forwarded-Proto",
            "X-Forwarded-Port",
            "X-Forwarded-Server",
            "X-Forwarded",
            "X-Originating-IP",
            "X-Cluster-Client-IP",
            "Fastly-Client-IP",
        ] {
            assert!(denied_reason(name).is_some(), "{name} should be denied");
        }
        // A name that only looks alike is a caller's own.
        for name in [
            "X-Forward",
            "Forwarded-By-Me",
            "X-Real-Name",
            "X-Client-Version",
        ] {
            assert_eq!(denied_reason(name), None, "{name} should be allowed");
        }
    }

    #[test]
    fn malformed_duplicate_and_too_many_headers_are_refused() {
        assert_eq!(
            CallerHeaders::parse(&[("X Bad", "1")]).unwrap_err(),
            HeaderError::InvalidName("X Bad".to_owned())
        );
        assert_eq!(
            CallerHeaders::parse(&[("X-Ok", "line\r\nInjected: 1")]).unwrap_err(),
            HeaderError::InvalidValue {
                name: "X-Ok".to_owned()
            }
        );
        assert_eq!(
            CallerHeaders::parse(&[("X-Ok", "1"), ("x-ok", "2")]).unwrap_err(),
            HeaderError::Duplicate("x-ok".to_owned())
        );
        let many: Vec<(String, String)> = (0..=MAX_CALLER_HEADERS)
            .map(|index| (format!("x-{index}"), "1".to_owned()))
            .collect();
        assert_eq!(
            CallerHeaders::parse(&many).unwrap_err(),
            HeaderError::TooMany {
                count: MAX_CALLER_HEADERS + 1,
                max: MAX_CALLER_HEADERS
            }
        );

        let parsed = CallerHeaders::parse(&[(" Referer ", " https://example.org/a ")]).unwrap();
        assert_eq!(parsed.referer(), Some("https://example.org/a"));
        assert!(!parsed.is_empty());
        assert!(CallerHeaders::none().is_empty());
        assert_eq!(CallerHeaders::none().referer(), None);
        assert_eq!(
            parsed.get(&HeaderName::from_static("referer")),
            Some(&HeaderValue::from_static("https://example.org/a"))
        );
    }

    #[test]
    fn accept_language_is_written_the_way_the_browsers_write_it() {
        let written = |languages: &[&str]| accept_language(languages).unwrap();
        assert_eq!(written(&["en-US", "en"]), "en-US,en;q=0.9");
        assert_eq!(
            written(&["de-DE", "de", "en-US", "en"]),
            "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7"
        );
        assert_eq!(written(&["fr"]), "fr");
        // The documented example of `rust_prepare_accept_languages`.
        assert_eq!(written(&["en", "ja", "fr-CA"]), "en,ja;q=0.9,fr-CA;q=0.8");
        let twelve: Vec<String> = (0..12).map(|index| format!("x{index}")).collect();
        assert!(
            accept_language(&twelve)
                .unwrap()
                .ends_with("x9;q=0.1,x10;q=0.1,x11;q=0.1")
        );

        assert_eq!(accept_language::<&str>(&[]), Err(HeaderError::NoLanguages));
        for bad in ["", "de DE", "de_DE", "-de", "de-", "en;q=1", "en,de"] {
            assert_eq!(
                accept_language(&[bad]),
                Err(HeaderError::InvalidLanguage(bad.to_owned())),
                "{bad}"
            );
        }
    }

    /// The identity of a client writes `Accept-Language` as its browser does:
    /// the fixtures record header names only.
    #[test]
    fn a_clients_languages_are_written_as_its_browser_writes_them() {
        // The `firefox_156` value is what the shipped Camoufox 156.0.1 sent
        // for these four languages to Kage's echo (2026-12-21, a one-off
        // run of the capture; ADR 0017).
        let languages = ["de-DE", "de", "en-US", "en"];
        for profile in ["firefox_151", "firefox_156", "chrome_149"] {
            let identity = identity(profile, ClaimedOs::Windows, &languages);
            assert_eq!(
                identity.accept_language(),
                "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7",
                "{profile}"
            );
        }
    }

    #[test]
    fn the_persona_can_supply_its_own_user_agent_and_brand_list() {
        let choice = ProfileChoice::named("chrome_149", ClaimedOs::Macos).unwrap();
        let overrides = IdentityOverride {
            user_agent: Some("Mozilla/5.0 (Macintosh) Persona/1".to_owned()),
            client_hint_brands: Some("\"Persona\";v=\"1\"".to_owned()),
        };
        let identity = Identity::new(&choice, &["de-DE", "de"], &overrides).unwrap();

        assert_eq!(identity.user_agent(), "Mozilla/5.0 (Macintosh) Persona/1");
        assert_eq!(identity.accept_language(), "de-DE,de;q=0.9");
        assert_eq!(identity.family(), Family::Chrome);
        let case = Case::navigation(&identity, "https://example.org/");
        let (headers, _) = case.built();
        assert_eq!(headers["sec-ch-ua"], "\"Persona\";v=\"1\"");
        assert_eq!(headers["sec-ch-ua-platform"], "\"macOS\"");
        assert_eq!(headers["user-agent"], "Mozilla/5.0 (Macintosh) Persona/1");

        for (field, overrides) in [
            (
                "User-Agent",
                IdentityOverride {
                    user_agent: Some("bad\nvalue".to_owned()),
                    client_hint_brands: None,
                },
            ),
            (
                "sec-ch-ua",
                IdentityOverride {
                    user_agent: None,
                    client_hint_brands: Some("bad\nvalue".to_owned()),
                },
            ),
        ] {
            assert_eq!(
                Identity::new(&choice, &DEFAULT_LANGUAGES, &overrides).unwrap_err(),
                HeaderError::InvalidIdentity(field)
            );
        }
        assert_eq!(
            Identity::new(&choice, &["not a tag"], &IdentityOverride::default()).unwrap_err(),
            HeaderError::InvalidLanguage("not a tag".to_owned())
        );
    }

    /// Consult 2: wreq-util's Firefox on Linux claims an Ubuntu build. It is
    /// refused rather than sent; the persona's own User-Agent is required.
    #[test]
    fn firefox_on_linux_is_refused_without_the_personas_user_agent() {
        let choice = ProfileChoice::named("firefox_151", ClaimedOs::Linux).unwrap();
        assert!(
            choice
                .base_headers()
                .unwrap()
                .user_agent
                .to_str()
                .unwrap()
                .contains("Ubuntu"),
            "the reason for the rule is gone: wreq-util no longer claims Ubuntu"
        );

        let error =
            Identity::new(&choice, &DEFAULT_LANGUAGES, &IdentityOverride::default()).unwrap_err();
        assert!(
            matches!(
                &error,
                HeaderError::IdentityRequired {
                    field: "User-Agent",
                    ..
                }
            ),
            "{error:?}"
        );
        assert!(
            error.to_string().contains("firefox_151 on linux"),
            "{error}"
        );

        let identity = Identity::new(
            &choice,
            &DEFAULT_LANGUAGES,
            &IdentityOverride {
                user_agent: Some(FIREFOX_LINUX_UA.to_owned()),
                client_hint_brands: None,
            },
        )
        .unwrap();
        assert_eq!(identity.user_agent(), FIREFOX_LINUX_UA);

        // Every other combination has a usable identity of its own.
        for (profile, os) in [
            ("firefox_151", ClaimedOs::Windows),
            ("firefox_151", ClaimedOs::Macos),
            ("chrome_149", ClaimedOs::Linux),
        ] {
            let choice = ProfileChoice::named(profile, os).unwrap();
            assert!(
                Identity::new(&choice, &DEFAULT_LANGUAGES, &IdentityOverride::default()).is_ok(),
                "{profile} {os}"
            );
        }
    }

    #[test]
    fn fetch_site_follows_the_initiator_over_a_redirect_chain() {
        let page = url("https://www.example.org/list");

        assert_eq!(
            FetchSite::between(&page, &url("https://www.example.org/a")),
            FetchSite::SameOrigin
        );
        assert_eq!(
            FetchSite::between(&page, &url("https://api.example.org/a")),
            FetchSite::SameSite
        );
        assert_eq!(
            FetchSite::between(&page, &url("https://example.com/")),
            FetchSite::CrossSite
        );

        // A chain is as far from its initiator as its furthest hop.
        let start = FetchSite::between(&page, &url("https://www.example.org/out"));
        let left = start.after_redirect(Some(&page), &url("https://tracker.example.net/r"));
        assert_eq!(left, FetchSite::CrossSite);
        let back = left.after_redirect(Some(&page), &url("https://www.example.org/in"));
        assert_eq!(back, FetchSite::CrossSite);
        let near = start.after_redirect(Some(&page), &url("https://api.example.org/r"));
        assert_eq!(near, FetchSite::SameSite);
        assert_eq!(
            near.after_redirect(Some(&page), &url("https://www.example.org/in")),
            FetchSite::SameSite
        );
        // A typed navigation stays `none` wherever it is sent.
        assert_eq!(
            FetchSite::None.after_redirect(None, &url("https://example.com/")),
            FetchSite::None
        );
        assert_eq!(
            FetchSite::None.after_redirect(Some(&page), &url("https://example.com/")),
            FetchSite::None
        );

        assert!(FetchSite::None.is_same_site());
        assert!(FetchSite::SameOrigin.is_same_site());
        assert!(FetchSite::SameSite.is_same_site());
        assert!(!FetchSite::CrossSite.is_same_site());
        assert_eq!(FetchSite::CrossSite.to_string(), "cross-site");
        assert_eq!(RequestKind::Document.mode(), "navigate");
        assert_eq!(RequestKind::Image.dest(), "image");
    }

    /// What a real browser was captured sending for one kind of request:
    /// the header names in wire order, and the values by name.
    fn captured(engine: &str, major: u32, request: &str) -> Vec<(String, String)> {
        crate::selftest::browser_capture(engine, major)
            .unwrap_or_else(|| panic!("no capture of {engine} {major}"))
            .requests
            .get(request)
            .unwrap_or_else(|| panic!("{engine} {major}: no {request} was captured"))
            .headers
            .clone()
    }

    /// A script's request of the page the captures were made from.
    fn scripted(identity: &Identity, kind: RequestKind, post: bool) -> Case<'_> {
        Case {
            identity,
            kind,
            method: if post { Method::POST } else { Method::GET },
            url: "https://echo.kage.test:18443/echo",
            site: FetchSite::SameOrigin,
            referer: Some("https://echo.kage.test:18443/browser"),
            origin: Some("https://echo.kage.test:18443"),
            has_body: post,
            caller: if post {
                CallerHeaders::parse(&[("Content-Type", "application/json")]).unwrap()
            } else {
                CallerHeaders::none()
            },
        }
    }

    #[test]
    fn a_fetch_and_an_xhr_go_out_as_the_real_browsers_were_captured_sending_them() {
        let chrome = identity("chrome_149", ClaimedOs::Linux, &DEFAULT_LANGUAGES);
        let firefox = firefox();
        for (engine, major, identity) in [("chromium", 155, &chrome), ("firefox", 156, &firefox)] {
            for (request, kind, post) in [
                ("fetch_get", RequestKind::Fetch, false),
                ("fetch_post_json", RequestKind::Fetch, true),
                ("xhr_get", RequestKind::Xhr, false),
            ] {
                let capture = captured(engine, major, request);
                let case = scripted(identity, kind, post);

                // The names, in the order they left the browser.
                let expected: Vec<&str> = capture.iter().map(|(name, _)| name.as_str()).collect();
                assert_eq!(case.http2(false), expected, "{engine} {request}");

                // And the values that say what kind of request it is.
                let (headers, _) = case.built();
                for name in [
                    "accept",
                    "sec-fetch-site",
                    "sec-fetch-mode",
                    "sec-fetch-dest",
                    "referer",
                    "origin",
                    "priority",
                    "content-type",
                    "accept-encoding",
                    "te",
                ] {
                    let sent = headers.get(name).and_then(|value| value.to_str().ok());
                    let seen = capture
                        .iter()
                        .find(|(found, _)| found == name)
                        .map(|(_, value)| value.as_str());
                    assert_eq!(sent, seen, "{engine} {request}: {name}");
                }
                // Nothing of a navigation is left in it.
                assert!(!headers.contains_key("upgrade-insecure-requests"));
                assert!(!headers.contains_key("sec-fetch-user"));
            }
        }
    }

    #[test]
    fn a_scripts_request_names_its_origin_when_it_changes_something_or_leaves_home() {
        let chrome = chrome();
        let origin_of = |case: &Case<'_>| {
            case.built()
                .0
                .get("origin")
                .map(|value| value.to_str().unwrap().to_owned())
        };

        // A same-origin GET names none; a HEAD neither.
        let mut get = scripted(&chrome, RequestKind::Fetch, false);
        assert_eq!(origin_of(&get), None);
        get.method = Method::HEAD;
        assert_eq!(origin_of(&get), None);
        // A POST always does.
        let post = scripted(&chrome, RequestKind::Fetch, true);
        assert_eq!(
            origin_of(&post).as_deref(),
            Some("https://echo.kage.test:18443")
        );
        // So does a GET to another origin, of the same site or not, at
        // Chrome's place for it: after `accept`.
        for site in [FetchSite::SameSite, FetchSite::CrossSite] {
            let mut cross = scripted(&chrome, RequestKind::Xhr, false);
            cross.site = site;
            assert_eq!(
                origin_of(&cross).as_deref(),
                Some("https://echo.kage.test:18443")
            );
            let names = cross.http2(true);
            let at = |name: &str| names.iter().position(|found| found == name).unwrap();
            assert_eq!(at("origin"), at("accept") + 1, "{names:?}");
            assert_eq!(
                cross.built().0["sec-fetch-site"],
                site.as_str(),
                "{names:?}"
            );
            // Cookies, when the request carries any, come before the
            // priority signal, as in every Chrome request.
            assert_eq!(at("cookie") + 1, at("priority"), "{names:?}");
        }
        // After a chain that crossed origins twice the origin is opaque.
        let mut opaque = scripted(&chrome, RequestKind::Fetch, false);
        opaque.site = FetchSite::CrossSite;
        opaque.origin = Some("null");
        assert_eq!(origin_of(&opaque).as_deref(), Some("null"));
    }

    /// Whether a script's request of the family may carry one header.
    fn placed(family: Family, kind: RequestKind, name: &str, value: &str) -> bool {
        let caller = CallerHeaders::parse(&[(name, value)]).unwrap();
        match check_scripted(family, kind, true, &caller) {
            Ok(()) => true,
            Err(HeaderError::Unplaced { name: refused, .. }) => {
                assert_eq!(refused, name);
                false
            }
            Err(other) => panic!("{other}"),
        }
    }

    #[test]
    fn a_header_without_a_captured_place_is_refused_in_a_scripts_request() {
        let chrome = chrome();
        let mut case = scripted(&chrome, RequestKind::Fetch, false);
        case.caller = CallerHeaders::parse(&[("X-Requested-With", "XMLHttpRequest")]).unwrap();
        let target = url(case.url);
        let refused = build(&HeaderPlan {
            identity: case.identity,
            kind: case.kind,
            markup: Markup::default(),
            method: &case.method,
            url: &target,
            site: case.site,
            referer: case.referer,
            origin: case.origin,
            via: Via::Asked,
            has_body: false,
            caller: &case.caller,
            conditional: &[],
        })
        .unwrap_err();
        assert!(
            matches!(&refused, HeaderError::Unplaced { name, kind: "fetch()", .. }
                if name == "X-Requested-With"),
            "{refused:?}"
        );
        assert!(refused.to_string().contains("no capture"), "{refused}");

        // Chrome has places for what its captures name, Firefox for all a
        // script can set.
        for (name, value, chrome, firefox) in [
            ("Referer", "https://example.org/", true, true),
            ("accept", "application/json", true, true),
            ("Content-Type", "application/json", true, true),
            ("X-Requested-With", "XMLHttpRequest", false, true),
            ("X-CSRF-Token", "abc", false, true),
            ("Range", "bytes=0-1", false, true),
            ("DNT", "1", false, false),
            ("X-HTTP-Method-Override", "PUT", false, false),
        ] {
            for kind in [RequestKind::Fetch, RequestKind::Xhr] {
                assert_eq!(placed(Family::Chrome, kind, name, value), chrome, "{name}");
                assert_eq!(
                    placed(Family::Firefox, kind, name, value),
                    firefox,
                    "{name}"
                );
            }
        }

        // An `Accept` of the script's own takes the browser's place for it.
        for identity in [&chrome, &firefox()] {
            let mut case = scripted(identity, RequestKind::Fetch, false);
            case.caller = CallerHeaders::parse(&[("Accept", "application/json")]).unwrap();
            let plain = scripted(identity, RequestKind::Fetch, false);
            assert_eq!(case.http2(false), plain.http2(false));
            assert_eq!(case.built().0["accept"], "application/json");
        }
        // The same header is welcome in a navigation, before the cookies.
        let mut navigation = Case::navigation(&chrome, "https://example.org/");
        navigation.caller =
            CallerHeaders::parse(&[("X-Requested-With", "XMLHttpRequest")]).unwrap();
        assert!(
            navigation
                .http2(true)
                .contains(&"x-requested-with".to_owned())
        );
        assert_eq!(RequestKind::Fetch.dest(), "empty");
        assert_eq!(RequestKind::Xhr.mode(), "cors");
        assert!(RequestKind::Xhr.is_scripted() && !RequestKind::Document.is_scripted());
    }

    /// Every captured XHR whose charset was written anew had a body.
    #[test]
    fn a_foreign_charset_of_an_xhr_without_a_body_is_refused() {
        let allowed = |kind: RequestKind, has_body: bool, value: &str| {
            let caller = CallerHeaders::parse(&[("Content-Type", value)]).unwrap();
            check_scripted(Family::Firefox, kind, has_body, &caller).is_ok()
        };
        let foreign = "application/json; charset=iso-8859-1";
        assert!(allowed(RequestKind::Xhr, true, foreign));
        assert!(!allowed(RequestKind::Xhr, false, foreign));
        assert!(allowed(
            RequestKind::Xhr,
            false,
            "text/plain; charset=utf-8"
        ));
        assert!(allowed(RequestKind::Fetch, false, foreign));
    }

    #[test]
    fn an_xhr_names_utf_8_for_the_text_it_sends_and_a_fetch_leaves_the_type_alone() {
        let sent = |value: &str| {
            sent_type(&HeaderValue::from_str(value).unwrap())
                .map(|value| value.to_str().unwrap().to_owned())
        };
        // As captured.
        assert_eq!(
            sent("application/json; charset=iso-8859-1").as_deref(),
            Some("application/json;charset=UTF-8")
        );
        for kept in [
            "application/json",
            "text/plain;charset=utf-8",
            "text/plain; charset=UTF-8",
            "text/plain; charset=\"utf-8\"",
            "multipart/form-data; boundary=x",
        ] {
            assert_eq!(sent(kept).as_deref(), Some(kept));
        }
        // Not captured, so refused for an XMLHttpRequest and no other.
        for unknown in [
            "text/plain; charset=latin1; format=flowed",
            "text/plain; format=flowed; charset=latin1",
            "nonsense; charset=latin1",
        ] {
            assert_eq!(sent(unknown), None, "{unknown}");
            assert!(!placed(
                Family::Firefox,
                RequestKind::Xhr,
                "Content-Type",
                unknown
            ));
            assert!(placed(
                Family::Firefox,
                RequestKind::Fetch,
                "Content-Type",
                unknown
            ));
        }
    }
}
