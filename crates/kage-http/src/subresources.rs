//! Subresource emulation (spec §9, `http.fetch_subresources`, off by
//! default): after a page, fetch some of the assets a browser fetches for
//! its first paint.
//!
//! # What this is and is not
//!
//! A client that only ever asks for documents is easy to tell from a
//! browser by its request log. A partial imitation is a different tell: a
//! browser also fetches images, fonts and third-party scripts, and runs the
//! scripts. So this helps against checks of the kind "fetched the page,
//! never an asset" and against nothing that runs JavaScript, and it costs
//! bandwidth. When it is on it is shaped like the start of a real page
//! load:
//!
//! - **What.** Only after a `200` HTML response to a `GET`. In document
//!   order: stylesheets (`<link rel=stylesheet>`), scripts (`<script src>`
//!   without `nomodule` and with a script type), and style, script or
//!   module preloads; once these are done the stylesheets for another
//!   medium than the screen; then the icon (`<link rel~=icon>`, else
//!   `/favicon.ico`).
//!   `<base href>` is honoured. Markup inside comments, scripts, styles,
//!   `<noscript>` and `<template>` is not markup and is skipped. The
//!   markup is read from the document as decoded in its own encoding
//!   ([`crate::charset`]), and an asset's query is written in that
//!   encoding, as a browser writes it (F161).
//! - **The guard.** Each asset and each of its redirects passes the SSRF
//!   guard's URL check, and with a resolver (`security.resolve_on_host`)
//!   its name is resolved on the host and refused when it points into a
//!   denied range, before it is asked for, as the page's own hops are
//!   (F148).
//! - **First-party only.** An asset is fetched when it is on the page's own
//!   site (or origin, by configuration). Never another site's: a CDN, an
//!   analytics host or a bot-management vendor would see a script that is
//!   downloaded and never run, which is worse than not asking.
//! - **Shape.** The assets start 5 to 40 ms after the page's body arrived,
//!   in document order, a few milliseconds apart, at most six in flight,
//!   on the page's own connection where the protocol allows. The icon comes
//!   last, 100 to 600 ms after the others are done. The pauses come from a
//!   seeded generator and the seed is reported.
//! - **Bodies** are read to the end and dropped: abandoning a transfer
//!   half-way is a tell and wastes the connection. Each asset and the page
//!   as a whole have a byte limit.
//! - **Cache.** A returning visitor has these assets cached. The client
//!   keeps each asset's validators and how long it stays fresh
//!   (`Cache-Control`, `Expires`, or a tenth of its age as browsers
//!   estimate). A fresh asset is not asked for again; a stale one is
//!   revalidated with `If-None-Match` or `If-Modified-Since`. A persona's
//!   cache outlives a restart ([`crate::asset_cache`], F26).
//!
//! A failing asset never fails the fetch.
//!
//! # As Firefox asks
//!
//! How the markup asks for an asset decides more than its address
//! ([`Markup`]): a module and an element with `crossorigin` make a request of
//! CORS, which names the page's origin and takes no cookies to another one,
//! and `Priority` depends on the element, its `fetchpriority` and its place.
//! The headers are those the pinned Camoufox was captured sending
//! (`tests/fixtures/http-assets/`, `scripts/capture-browser-assets.sh`); the
//! tests here replay the capture, and the HTTP/2 priority with them. They
//! compare no connections. A `media` with a condition
//! (`(max-width: 600px)`) is taken to hold: the client has no window to
//! measure.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use http::header::LOCATION;
use http::{HeaderMap, Method, StatusCode};
use jiff::Timestamp;
use kage_core::config::SubresourceScope;
use kage_core::seed::Seed;
use kage_core::ssrf::check_url;
use kage_core::urlnorm::join_in;
use tokio::time::Instant;
use url::Url;

use crate::asset_cache::CacheDecision;
use crate::client::HttpClient;
use crate::fetch::{Chain, Fetched, Guard, Outgoing, check_target_addresses, read_body};
use crate::headers::{CallerHeaders, Cors, FetchSite, Hint, Load, Markup, RequestKind, Via};
use crate::preflight::permits_origin;
use crate::site;

/// How much of a page is searched for assets.
const SCAN_LIMIT: usize = 512 * 1024;

/// Redirects followed for one asset.
const ASSET_REDIRECTS: usize = 3;

/// Longest the assets of one page may take together.
const ASSETS_TIMEOUT: Duration = Duration::from_secs(20);

/// The contents of these elements are text, not markup.
const RAW_TEXT: [&str; 9] = [
    "script", "style", "textarea", "title", "noscript", "template", "xmp", "iframe", "noframes",
];

/// The elements that do not end a document's head.
const HEAD: [&str; 13] = [
    "html", "head", "base", "basefont", "bgsound", "link", "meta", "noframes", "noscript",
    "script", "style", "template", "title",
];

/// Every asset is asked for with it.
static GET: Method = Method::GET;

/// A stylesheet or a script the markup names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub kind: RequestKind,
    pub markup: Markup,
    /// The address, as written.
    pub href: String,
}

/// What a page's markup asks a browser to fetch, as written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Discovered {
    /// `<base href>`, the first one.
    pub base: Option<String>,
    /// Stylesheets and scripts in document order.
    pub assets: Vec<Link>,
    /// `<link rel~=icon>`, the first one.
    pub icon: Option<String>,
}

fn lower(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_ascii_lowercase()
}

/// `&amp;` and its relatives, as they appear in an `href`.
fn decode_entities(value: &str) -> String {
    if !value.contains('&') {
        return value.to_owned();
    }
    value
        .replace("&amp;", "&")
        .replace("&#38;", "&")
        .replace("&#x26;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Reads the attributes of a start tag from `at`, the byte after the tag
/// name. Returns them with lowercase names and the index after the `>`.
fn attributes(html: &[u8], mut at: usize) -> (Vec<(String, String)>, usize) {
    let mut found = Vec::new();
    loop {
        while at < html.len() && (html[at].is_ascii_whitespace() || html[at] == b'/') {
            at += 1;
        }
        if at >= html.len() {
            return (found, at);
        }
        if html[at] == b'>' {
            return (found, at + 1);
        }
        let name_start = at;
        while at < html.len()
            && !html[at].is_ascii_whitespace()
            && !matches!(html[at], b'=' | b'>' | b'/')
        {
            at += 1;
        }
        let name = lower(&html[name_start..at]);
        while at < html.len() && html[at].is_ascii_whitespace() {
            at += 1;
        }
        let mut value = String::new();
        if at < html.len() && html[at] == b'=' {
            at += 1;
            while at < html.len() && html[at].is_ascii_whitespace() {
                at += 1;
            }
            if at < html.len() && matches!(html[at], b'"' | b'\'') {
                let quote = html[at];
                at += 1;
                let value_start = at;
                while at < html.len() && html[at] != quote {
                    at += 1;
                }
                value = String::from_utf8_lossy(&html[value_start..at]).into_owned();
                at = (at + 1).min(html.len());
            } else {
                let value_start = at;
                while at < html.len() && !html[at].is_ascii_whitespace() && html[at] != b'>' {
                    at += 1;
                }
                value = String::from_utf8_lossy(&html[value_start..at]).into_owned();
            }
        }
        if !name.is_empty() {
            found.push((name, decode_entities(value.trim())));
        } else if at < html.len() && html[at] == b'=' {
            // A stray `=`: step over it so the loop always advances.
            at += 1;
        }
    }
}

fn find(html: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    html.get(from..)?
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
        .map(|position| from + position)
}

/// How an element with these attributes asks for its asset. A module is
/// always asked for with CORS.
fn markup_of<'a>(attr: impl Fn(&str) -> Option<&'a str>, module: bool, load: Load) -> Markup {
    let lower = |name| attr(name).map(str::to_ascii_lowercase);
    Markup {
        cors: match lower("crossorigin").as_deref() {
            Some("use-credentials") => Cors::Credentials,
            None if !module => Cors::No,
            _ => Cors::Anonymous,
        },
        hint: match lower("fetchpriority").as_deref() {
            Some("high") => Hint::High,
            Some("low") => Hint::Low,
            _ => Hint::Auto,
        },
        load,
    }
}

/// Whether a stylesheet with this `media` is one for the screen. A condition
/// is taken to hold.
fn is_for_the_screen(media: &str) -> bool {
    let media = media.trim().to_ascii_lowercase();
    media.is_empty()
        || media.split(',').any(|query| {
            let mut words = query.split_ascii_whitespace();
            let mut medium = words.next().unwrap_or_default();
            let negated = medium == "not";
            if negated || medium == "only" {
                medium = words.next().unwrap_or_default();
            }
            let screen = medium.starts_with('(') || matches!(medium, "all" | "screen");
            screen != negated || (negated && query.contains('('))
        })
}

/// Whether the text after a `<` is an end tag that ends the head.
fn ends_head(tag: &[u8]) -> bool {
    [&b"/head"[..], b"/body", b"/html"].iter().any(|end| {
        tag.get(..end.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(end))
    })
}

/// Finds what a page asks a browser to fetch for its first paint.
#[allow(clippy::too_many_lines)] // One element after the other.
pub(crate) fn scan(html: &[u8]) -> Discovered {
    let html = &html[..html.len().min(SCAN_LIMIT)];
    let mut discovered = Discovered::default();
    let mut in_head = true;
    let mut at = 0;
    while let Some(open) = find(html, at, b"<") {
        in_head &= html[at..open].trim_ascii().is_empty();
        at = open + 1;
        if html[at..].starts_with(b"!--") {
            match find(html, at, b"-->") {
                Some(end) => at = end + 3,
                None => break,
            }
            continue;
        }
        if matches!(html.get(at), Some(b'/' | b'!' | b'?')) {
            // An end tag or a doctype.
            in_head &= !ends_head(&html[at..]);
            match find(html, at, b">") {
                Some(end) => at = end + 1,
                None => break,
            }
            continue;
        }
        let name_start = at;
        while at < html.len() && html[at].is_ascii_alphanumeric() {
            at += 1;
        }
        if at == name_start {
            // A `<` that is just text.
            continue;
        }
        let name = lower(&html[name_start..at]);
        in_head &= HEAD.contains(&name.as_str());
        let (attrs, after) = attributes(html, at);
        at = after;
        let attr = |wanted: &str| {
            attrs
                .iter()
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| value.as_str())
        };
        match name.as_str() {
            "base" => {
                if discovered.base.is_none()
                    && let Some(href) = attr("href").filter(|href| !href.is_empty())
                {
                    discovered.base = Some(href.to_owned());
                }
            }
            "link" => {
                let Some(href) = attr("href").filter(|href| !href.is_empty()) else {
                    continue;
                };
                let rel = attr("rel").unwrap_or_default().to_ascii_lowercase();
                let rel: Vec<&str> = rel.split_ascii_whitespace().collect();
                if rel.contains(&"stylesheet") {
                    // An alternate stylesheet is only loaded on request,
                    // a disabled one not at all.
                    if !rel.contains(&"alternate") && attr("disabled").is_none() {
                        let load = if attr("media").is_none_or(is_for_the_screen) {
                            Load::Now
                        } else {
                            Load::Later
                        };
                        discovered.assets.push(Link {
                            kind: RequestKind::Style,
                            markup: markup_of(attr, false, load),
                            href: href.to_owned(),
                        });
                    }
                } else if rel.contains(&"preload") || rel.contains(&"modulepreload") {
                    let module = !rel.contains(&"preload");
                    let wanted = attr("as").unwrap_or_default().to_ascii_lowercase();
                    let kind = match wanted.as_str() {
                        "style" if !module => RequestKind::Style,
                        "script" => RequestKind::Script,
                        "" if module => RequestKind::Script,
                        _ => continue,
                    };
                    discovered.assets.push(Link {
                        kind,
                        markup: markup_of(attr, module, Load::Ahead),
                        href: href.to_owned(),
                    });
                } else if rel.contains(&"icon") && discovered.icon.is_none() {
                    discovered.icon = Some(href.to_owned());
                }
            }
            "script" => {
                let kind = attr("type").unwrap_or_default().trim().to_ascii_lowercase();
                let module = kind == "module";
                let runs = kind.is_empty()
                    || module
                    || kind.ends_with("/javascript")
                    || kind.ends_with("/ecmascript");
                if runs
                    && attr("nomodule").is_none()
                    && let Some(src) = attr("src").filter(|src| !src.is_empty())
                {
                    let waited_for =
                        in_head && !module && attr("defer").is_none() && attr("async").is_none();
                    let load = if waited_for { Load::Now } else { Load::Later };
                    discovered.assets.push(Link {
                        kind: RequestKind::Script,
                        markup: markup_of(attr, module, load),
                        href: src.to_owned(),
                    });
                }
            }
            _ => {}
        }
        if RAW_TEXT.contains(&name.as_str()) {
            let close = format!("</{name}");
            match find(html, at, close.as_bytes()) {
                Some(end) => at = end,
                None => break,
            }
        }
    }
    discovered
}

/// One asset to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asset {
    pub kind: RequestKind,
    pub markup: Markup,
    pub url: Url,
}

/// Whether a browser asks for it only when the page has the others: a
/// stylesheet for another medium.
fn waits(kind: RequestKind, markup: Markup) -> bool {
    kind == RequestKind::Style && markup.load == Load::Later
}

/// Turns what the markup of a document written in `encoding` names into
/// the first-party assets to fetch, in document order but for those that
/// wait for the others, and the icon.
pub(crate) fn plan(
    document: &Url,
    discovered: &Discovered,
    scope: SubresourceScope,
    max: usize,
    encoding: &'static encoding_rs::Encoding,
) -> (Vec<Asset>, Option<Asset>) {
    let base = discovered
        .base
        .as_deref()
        .and_then(|href| join_in(document, href.trim(), encoding))
        .filter(|base| matches!(base.scheme(), "http" | "https"))
        .unwrap_or_else(|| document.clone());
    let own = |url: &Url| match scope {
        SubresourceScope::SameSite => site::same_site(document, url),
        SubresourceScope::SameOrigin => site::same_origin(document, url),
    };
    let resolve = |href: &str| -> Option<Url> {
        let href = href.trim();
        if href.is_empty() || href.starts_with('#') {
            return None;
        }
        let mut url = join_in(&base, href, encoding)?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return None;
        }
        url.set_fragment(None);
        // A page over https does not load plain http assets.
        if document.scheme() == "https" && url.scheme() != "https" {
            return None;
        }
        own(&url).then_some(url)
    };

    let icon = match &discovered.icon {
        Some(href) => resolve(href),
        None => document.join("/favicon.ico").ok(),
    }
    .map(|url| Asset {
        kind: RequestKind::Image,
        markup: Markup::default(),
        url,
    });
    let room = max.saturating_sub(usize::from(icon.is_some()));
    let mut seen = HashSet::new();
    let mut assets = Vec::new();
    let (first, last): (Vec<&Link>, Vec<&Link>) =
        (discovered.assets.iter()).partition(|link| !waits(link.kind, link.markup));
    for link in first.into_iter().chain(last) {
        if assets.len() >= room {
            break;
        }
        let Some(url) = resolve(&link.href) else {
            continue;
        };
        if Some(&url) == icon.as_ref().map(|icon| &icon.url) || !seen.insert(url.clone()) {
            continue;
        }
        assets.push(Asset {
            kind: link.kind,
            markup: link.markup,
            url,
        });
    }
    (assets, if max == 0 { None } else { icon })
}

/// What became of one asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRecord {
    /// The asset.
    pub url: Url,
    /// `style`, `script` or `image`.
    pub kind: &'static str,
    /// The status of the response; `None` when no request was sent or it
    /// failed.
    pub status: Option<u16>,
    /// Body bytes read and dropped.
    pub bytes: u64,
    /// Whether the asset was still fresh in the cache and not asked for.
    pub from_cache: bool,
    /// Whether the request carried validators.
    pub revalidated: bool,
    /// Why the asset was not fetched to its end.
    pub error: Option<String>,
}

/// What subresource emulation did for one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceReport {
    /// The seed of the pauses.
    pub seed: Seed,
    /// Every asset considered, in the order they were started.
    pub assets: Vec<AssetRecord>,
    /// Requests actually sent, redirects included.
    pub requests: u32,
    /// Body bytes read for all assets together.
    pub bytes: u64,
    /// From the end of the page's body to the end of the last asset.
    pub duration_ms: u64,
}

fn is_html(fetched: &Fetched) -> bool {
    fetched.header("content-type").is_some_and(|value| {
        let media = value.split(';').next().unwrap_or_default().trim();
        media.eq_ignore_ascii_case("text/html")
            || media.eq_ignore_ascii_case("application/xhtml+xml")
    })
}

/// Whether an answer lets the page that asked with `cors` read it.
///
/// # Errors
///
/// Why it does not.
fn is_permitted(cors: Cors, origin: &str, headers: &HeaderMap) -> Result<(), &'static str> {
    permits_origin(origin, headers)?;
    let is = |name: &str, value: &str| {
        headers
            .get(name)
            .is_some_and(|found| found.as_bytes().trim_ascii() == value.as_bytes())
    };
    if cors == Cors::Credentials
        && (is("access-control-allow-origin", "*")
            || !is("access-control-allow-credentials", "true"))
    {
        return Err("it does not permit cookies");
    }
    Ok(())
}

struct AssetRun<'a> {
    client: &'a HttpClient,
    document: &'a Url,
    guard: Guard,
    budget: &'a AtomicUsize,
    requests: &'a AtomicUsize,
    deadline: Instant,
}

impl AssetRun<'_> {
    async fn fetch(&self, asset: Asset, start_at: Instant) -> AssetRecord {
        tokio::time::sleep_until(start_at).await;
        let mut record = AssetRecord {
            url: asset.url.clone(),
            kind: asset.kind.dest(),
            status: None,
            bytes: 0,
            from_cache: false,
            revalidated: false,
            error: None,
        };
        if let Err(error) = self.request(&asset, &mut record).await {
            record.error = Some(error);
        }
        record
    }

    fn is_the_pages_own(&self, url: &Url) -> bool {
        match self.client.settings.subresources.scope {
            SubresourceScope::SameSite => site::same_site(self.document, url),
            SubresourceScope::SameOrigin => site::same_origin(self.document, url),
        }
    }

    /// What a redirect makes of a request for an asset.
    fn redirected(
        &self,
        cors: Cors,
        (site, mut chain): (FetchSite, Chain),
        from: &Url,
        to: &Url,
    ) -> (FetchSite, Chain) {
        if cors == Cors::No {
            chain.via = Via::Redirect;
        } else {
            chain.follow(self.document, from, to);
        }
        (site.after_redirect(Some(self.document), to), chain)
    }

    /// The request for one address of an asset, `chain` having led there.
    fn outgoing<'o>(
        &'o self,
        asset: &Asset,
        (url, site): (&'o Url, FetchSite),
        chain: Chain,
        caller: &'o CallerHeaders,
    ) -> Outgoing<'o> {
        Outgoing {
            kind: asset.kind,
            markup: asset.markup,
            method: &GET,
            url,
            site,
            referrer: Some(self.document),
            opaque_origin: chain.opaque,
            via: chain.via,
            follows: false,
            credentials: asset.markup.cors != Cors::Anonymous || !chain.crossed,
            body: None,
            caller,
            conditional: &[],
            started: Instant::now(),
            deadline: self.deadline,
        }
    }

    /// Asks for the asset and for what it redirects to, each address by what
    /// the cache has of that address.
    async fn request(&self, asset: &Asset, record: &mut AssetRecord) -> Result<(), String> {
        let started = Instant::now();
        let caller = CallerHeaders::none();
        let mut url = asset.url.clone();
        let mut site = FetchSite::between(self.document, &url);
        let cors = asset.markup.cors;
        let mut chain = Chain::start((cors != Cors::No).then_some(self.document), &url);
        for _ in 0..=ASSET_REDIRECTS {
            let mut outgoing = self.outgoing(asset, (&url, site), chain, &caller);
            let origin = outgoing.origin().filter(|_| chain.crossed);
            let mut sent = self
                .client
                .carried(&outgoing)
                .map_err(|error| error.to_string())?;
            let conditional = match self.client.assets.decide(&url, &sent, Timestamp::now()) {
                CacheDecision::Fresh => {
                    record.from_cache = true;
                    return Ok(());
                }
                CacheDecision::Revalidate(validators) => {
                    record.revalidated = true;
                    validators
                }
                CacheDecision::Fetch => Vec::new(),
            };
            outgoing.conditional = &conditional;
            sent.extend(conditional.iter().cloned());
            if let Guard::Target(policy) = self.guard {
                let target = check_url(&url, policy).map_err(|denial| denial.to_string())?;
                // Under `resolve_on_host` an asset's name is resolved before
                // it is asked for, as every hop of the page is (F148).
                if let Some(resolver) = self.client.resolver() {
                    check_target_addresses(resolver.as_ref(), &target)
                        .await
                        .map_err(|denial| denial.to_string())?;
                }
            }
            let incoming = self
                .client
                .send(outgoing)
                .await
                .map_err(|error| error.to_string())?;
            self.requests.fetch_add(1, Ordering::Relaxed);
            let status = incoming.response.status();
            let headers = incoming.response.headers().clone();
            record.status = Some(status.as_u16());
            let remember = || {
                (self.client.assets).record(&url, &sent, status, &headers, Timestamp::now());
            };
            let has_asset = status == StatusCode::OK || status == StatusCode::NOT_MODIFIED;
            if !has_asset {
                // Whatever its body: what was remembered goes, or for a `410`
                // gives way to it.
                remember();
            }

            let each = self.client.settings.subresources.max_bytes_each;
            let allowance = each.min(self.budget.load(Ordering::Relaxed));
            let (body, truncated) = read_body(incoming.response, allowance, started, self.deadline)
                .await
                .map_err(|error| error.to_string())?;
            self.budget
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                    Some(left.saturating_sub(body.len()))
                })
                .ok();
            record.bytes += u64::try_from(body.len()).unwrap_or(u64::MAX);
            if truncated {
                return Err("larger than the byte limit".to_owned());
            }

            let location = status
                .is_redirection()
                .then(|| headers.get(LOCATION))
                .flatten()
                .filter(|_| status != StatusCode::NOT_MODIFIED)
                .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
            let Some(location) = location else {
                if has_asset {
                    remember();
                }
                return Ok(());
            };
            if let Some(origin) = origin {
                // The browser never asks where this one leads.
                is_permitted(cors, &origin, &headers)
                    .map_err(|reason| format!("a redirect the page may not read: {reason}"))?;
            }
            let next = url
                .join(location.trim())
                .map_err(|_| "redirected to something that is not a URL".to_owned())?;
            if !self.is_the_pages_own(&next) {
                return Err("redirected to another site".to_owned());
            }
            (site, chain) = self.redirected(cors, (site, chain), &url, &next);
            url = next;
        }
        Err("too many redirects".to_owned())
    }
}

impl HttpClient {
    /// Fetches a page's own assets the way the first paint of a browser
    /// would. `None` when the response is not a page such emulation applies
    /// to.
    pub(crate) async fn fetch_assets(
        &self,
        page: &Fetched,
        guard: Guard,
        seed: Option<Seed>,
        fetch_deadline: Instant,
    ) -> Option<SubresourceReport> {
        let settings = self.settings.subresources;
        if page.status != 200 || !is_html(page) || settings.max == 0 {
            return None;
        }
        let document = &page.final_url;
        // The markup as the browser reads it: decoded in the document's
        // own encoding, which an asset's query is written in (F161).
        let (text, encoding) = page.decoded_ref();
        let (mut assets, icon) = plan(
            document,
            &scan(text.as_bytes()),
            settings.scope,
            settings.max,
            encoding,
        );

        let seed = seed.unwrap_or_else(|| {
            let nanos = i64::try_from(Timestamp::now().as_nanosecond()).unwrap_or_default();
            Seed::derive(
                "http-subresources",
                &[document.as_str().as_bytes(), &nanos.to_be_bytes()],
            )
        });
        let mut pauses = seed.child("pauses").rng();
        let began = Instant::now();
        let deadline = fetch_deadline.min(began + ASSETS_TIMEOUT);
        let budget = AtomicUsize::new(settings.max_bytes_total);
        let requests = AtomicUsize::new(0);
        let run = AssetRun {
            client: self,
            document,
            guard,
            budget: &budget,
            requests: &requests,
            deadline,
        };

        let waiting =
            assets.split_off(assets.partition_point(|asset| !waits(asset.kind, asset.markup)));
        let mut records: Vec<AssetRecord> = Vec::new();
        for batch in [assets, waiting] {
            if batch.is_empty() {
                continue;
            }
            // The parser reaches the head's assets a few milliseconds apart.
            let mut start_at =
                Instant::now() + Duration::from_secs_f64(pauses.uniform(0.005, 0.040));
            let mut starts = Vec::with_capacity(batch.len());
            for _ in &batch {
                starts.push(start_at);
                start_at += Duration::from_secs_f64(pauses.uniform(0.0, 0.006));
            }
            let fetched: Vec<AssetRecord> = futures_util::stream::iter(
                batch
                    .into_iter()
                    .zip(starts)
                    .map(|(asset, start_at)| run.fetch(asset, start_at)),
            )
            .buffered(settings.max_concurrent.max(1))
            .collect()
            .await;
            records.extend(fetched);
        }

        if let Some(icon) = icon {
            let pause = Duration::from_secs_f64(pauses.uniform(0.100, 0.600));
            records.push(run.fetch(icon, Instant::now() + pause).await);
        }
        let bytes = records.iter().map(|record| record.bytes).sum();
        Some(SubresourceReport {
            seed,
            assets: records,
            requests: u32::try_from(requests.load(Ordering::Relaxed)).unwrap_or(u32::MAX),
            bytes,
            duration_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use http::header::{HOST, HeaderMap, HeaderName, HeaderValue};
    use jiff::Timestamp;
    use kage_core::config::SubresourceScope;
    use kage_core::domain::{ClaimedOs, ProxyEndpoint, ProxyScheme};
    use kage_core::ids::ProxyId;
    use kage_core::secret::Secret;
    use tokio::time::Instant;
    use url::Url;

    use super::{Asset, AssetRun, Discovered, Link, is_for_the_screen, is_permitted, plan, scan};
    use crate::client::{ClientFactory, ClientSpec, HttpClient, HttpSettings};
    use crate::fetch::{Chain, Guard};
    use crate::headers::{CallerHeaders, Cors, FetchSite, Hint, Load, Markup, RequestKind};
    use crate::profile::ProfileChoice;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn style(href: &str) -> Link {
        Link {
            kind: RequestKind::Style,
            markup: Markup::default(),
            href: href.to_owned(),
        }
    }

    fn script(src: &str) -> Link {
        Link {
            kind: RequestKind::Script,
            ..style(src)
        }
    }

    impl Link {
        fn load(mut self, load: Load) -> Self {
            self.markup.load = load;
            self
        }

        fn cors(mut self, cors: Cors) -> Self {
            self.markup.cors = cors;
            self
        }

        fn hint(mut self, hint: Hint) -> Self {
            self.markup.hint = hint;
            self
        }
    }

    #[test]
    fn a_page_names_its_stylesheets_scripts_and_icon_in_document_order() {
        let found = scan(
            br#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Shop</title>
  <link rel="preconnect" href="https://fonts.example.net">
  <link rel="stylesheet" href="/css/main.css?v=3&amp;theme=dark">
  <link href='/css/print.css' rel='stylesheet' media='print'>
  <LINK REL=StyleSheet HREF=/css/unquoted.css>
  <link rel="preload" as="script" href="/js/early.js">
  <link rel="preload" as="font" href="/fonts/a.woff2" crossorigin>
  <link rel="preload" as="style" href="/css/late.css">
  <link rel="alternate stylesheet" href="/css/alt.css" title="High contrast">
  <link rel="stylesheet" href="/css/off.css" disabled>
  <link rel="shortcut icon" href="/static/favicon.png">
  <link rel="icon" href="/static/second.ico">
  <link rel="canonical" href="https://www.example.org/shop">
  <script src="/js/app.js" defer></script>
  <script type="module" src="/js/module.mjs"></script>
  <script nomodule src="/js/legacy.js"></script>
  <script type="application/ld+json">{"@type": "Store"}</script>
  <script type="text/template" src="/tpl/row.html"></script>
  <script>var inline = 1;</script>
</head>
<body>
  <img src="/img/hero.jpg">
  <script src="/js/body.js"></script>
</body>
</html>"#,
        );

        assert_eq!(found.base, None);
        assert_eq!(
            found.assets,
            [
                style("/css/main.css?v=3&theme=dark"),
                style("/css/print.css").load(Load::Later),
                style("/css/unquoted.css"),
                script("/js/early.js").load(Load::Ahead),
                style("/css/late.css").load(Load::Ahead),
                script("/js/app.js").load(Load::Later),
                script("/js/module.mjs")
                    .load(Load::Later)
                    .cors(Cors::Anonymous),
                script("/js/body.js").load(Load::Later),
            ]
        );
        assert_eq!(found.icon.as_deref(), Some("/static/favicon.png"));
    }

    #[test]
    fn the_markup_says_how_an_asset_is_asked_for() {
        let found = scan(
            b"<!doctype html>\n<!-- text --><script src=/now.js></script>\
              <script async src=/async.js fetchpriority=High></script>\
              <link rel=modulepreload href=/ahead.mjs>\
              <link rel=modulepreload as=style href=/no-module.css>\
              <link rel=stylesheet href=/a.css crossorigin fetchpriority=low>\
              <script src=/b.js crossorigin=anonymous></script>\
              <script src=/c.js crossorigin=USE-CREDENTIALS></script>\
              <script type=module src=/d.mjs crossorigin=use-credentials></script>\
              </head><script src=/after.js></script>",
        );
        assert_eq!(
            found.assets,
            [
                script("/now.js"),
                script("/async.js").load(Load::Later).hint(Hint::High),
                script("/ahead.mjs").load(Load::Ahead).cors(Cors::Anonymous),
                style("/a.css").cors(Cors::Anonymous).hint(Hint::Low),
                script("/b.js").cors(Cors::Anonymous),
                script("/c.js").cors(Cors::Credentials),
                script("/d.mjs").load(Load::Later).cors(Cors::Credentials),
                script("/after.js").load(Load::Later),
            ]
        );

        // Whatever belongs to a body ends the head, said or not.
        for body in ["<body>", "<p>", "text", "</head>", "<img src=/a.png>"] {
            let found =
                scan(format!("<title>t</title>{body}<script src=/a.js></script>").as_bytes());
            assert_eq!(found.assets, [script("/a.js").load(Load::Later)], "{body}");
        }
        for head in [
            "",
            "<meta charset=utf-8>",
            "<style>p{}</style>",
            "<base href=/>",
        ] {
            let found = scan(format!("<head>{head}<script src=/a.js></script>").as_bytes());
            assert_eq!(found.assets, [script("/a.js")], "{head}");
        }
    }

    #[test]
    fn a_stylesheet_for_another_medium_waits_for_the_others() {
        for (media, screen) in [
            ("", true),
            ("all", true),
            ("Screen", true),
            ("only screen and (min-width: 1px)", true),
            ("(max-width: 600px)", true),
            ("print, screen", true),
            ("not print", true),
            ("print", false),
            ("only print and (orientation: landscape)", false),
            ("speech, print", false),
            ("not all", false),
        ] {
            assert_eq!(is_for_the_screen(media), screen, "{media:?}");
        }

        let found = Discovered {
            assets: vec![
                style("/print.css").load(Load::Later),
                script("/later.js").load(Load::Later),
                style("/main.css"),
            ],
            ..Discovered::default()
        };
        let (assets, _) = planned(
            "https://www.example.org/",
            &found,
            SubresourceScope::SameSite,
            12,
        );
        assert_eq!(
            assets,
            [
                "https://www.example.org/later.js",
                "https://www.example.org/main.css",
                "https://www.example.org/print.css",
            ]
        );
    }

    #[test]
    fn a_page_reads_only_what_its_origin_may() {
        let permits = |cors, answer: &[(&'static str, &'static str)]| {
            let headers: HeaderMap = answer
                .iter()
                .map(|(name, value)| {
                    (
                        HeaderName::from_static(name),
                        HeaderValue::from_static(value),
                    )
                })
                .collect();
            is_permitted(cors, "https://www.example.org", &headers).is_ok()
        };
        let any = ("access-control-allow-origin", "*");
        let own = ("access-control-allow-origin", "https://www.example.org");
        let cookies = ("access-control-allow-credentials", "true");

        assert!(!permits(Cors::Anonymous, &[]));
        assert!(permits(Cors::Anonymous, &[any]));
        assert!(permits(Cors::Anonymous, &[own]));
        assert!(!permits(Cors::Credentials, &[any, cookies]));
        assert!(!permits(Cors::Credentials, &[own]));
        assert!(permits(Cors::Credentials, &[own, cookies]));
    }

    /// `tests/fixtures/http-assets/<engine>-<major>.json`.
    #[derive(serde::Deserialize)]
    struct Capture {
        /// The values of the headers a request names without one.
        usual: BTreeMap<String, String>,
        visits: Vec<CapturedVisit>,
    }

    #[derive(serde::Deserialize)]
    struct CapturedVisit {
        site: String,
        page: String,
        again: bool,
        requests: Vec<CapturedRequest>,
        /// What one address was asked for with otherwise: some are reached
        /// from three origins.
        differs: Vec<CapturedRequest>,
    }

    #[derive(serde::Deserialize)]
    struct CapturedRequest {
        /// Host, path and query.
        asset: String,
        http: String,
        /// The priority in its `HEADERS` frame; `None` over HTTP/1.1.
        frame: Option<CapturedPriority>,
        headers: Vec<String>,
    }

    impl Capture {
        fn read() -> Self {
            let path = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/http-assets/firefox-156.json"
            );
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        }

        /// The visits to the page whose script asks another site, or those to
        /// the others.
        fn visits(&self, asks: bool) -> Vec<&CapturedVisit> {
            let of = |visit: &&CapturedVisit| (visit.page == "asks") == asks;
            self.visits.iter().filter(of).collect()
        }
    }

    #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
    struct CapturedPriority {
        exclusive: bool,
        depends_on: u32,
        weight: u16,
    }

    /// A new client as the captured browser, whose proxy nobody is.
    fn client() -> HttpClient {
        let factory = ClientFactory::in_memory(HttpSettings::default());
        let spec =
            ClientSpec::new(ProfileChoice::named("firefox_156", ClaimedOs::Windows).unwrap());
        let nobody = ProxyEndpoint {
            id: ProxyId::new(),
            host: "127.0.0.1".to_owned(),
            port: 9,
            username: Secret::new(""),
            password: Secret::new(""),
            scheme: ProxyScheme::Http,
        };
        factory.ephemeral(&spec, &nobody).unwrap()
    }

    /// The priority level 1 gives a request that is no navigation.
    fn priority(client: &HttpClient, kind: RequestKind, markup: Markup) -> CapturedPriority {
        CapturedPriority {
            exclusive: false,
            depends_on: 0,
            weight: u16::from(client.identity().weight(kind, markup).unwrap()) + 1,
        }
    }

    impl CapturedRequest {
        fn lines(&self, usual: &BTreeMap<String, String>) -> Vec<String> {
            self.headers
                .iter()
                .filter(|line| !line.starts_with(':'))
                .map(|line| match usual.get(&line.to_ascii_lowercase()) {
                    Some(value) => format!("{line}: {value}"),
                    None => line.clone(),
                })
                .collect()
        }

        /// The validators it was asked for with.
        fn conditional(&self) -> Vec<(HeaderName, HeaderValue)> {
            self.headers
                .iter()
                .filter_map(|line| line.split_once(": "))
                .filter(|(name, _)| name.to_ascii_lowercase().starts_with("if-"))
                .map(|(name, value)| (name.parse().unwrap(), value.parse().unwrap()))
                .collect()
        }
    }

    /// The stylesheets and scripts of the captured page `kinds`, as
    /// `capture-assets-bin.ts` writes them; `$` stands for the address.
    const HEAD: [(&str, &str); 21] = [
        ("preload_style.css", "<link rel=preload as=style href=$>"),
        ("preload_script.js", "<link rel=preload as=script href=$>"),
        ("preload_module.js", "<link rel=modulepreload href=$>"),
        ("style.css", "<link rel=stylesheet href=$>"),
        (
            "style_print.css",
            "<link rel=stylesheet media=print href=$>",
        ),
        ("style_cors.css", "<link rel=stylesheet crossorigin href=$>"),
        (
            "style_high.css",
            "<link rel=stylesheet fetchpriority=high href=$>",
        ),
        (
            "style_low.css",
            "<link rel=stylesheet fetchpriority=low href=$>",
        ),
        ("style_moved.css", "<link rel=stylesheet href=$>"),
        ("style_moved_away.css", "<link rel=stylesheet href=$>"),
        ("script.js", "<script src=$></script>"),
        ("script_defer.js", "<script defer src=$></script>"),
        ("script_async.js", "<script async src=$></script>"),
        ("script_cors.js", "<script crossorigin src=$></script>"),
        (
            "script_credentials.js",
            "<script crossorigin=use-credentials src=$></script>",
        ),
        (
            "script_high.js",
            "<script fetchpriority=high src=$></script>",
        ),
        ("script_low.js", "<script fetchpriority=low src=$></script>"),
        ("script_moved.js", "<script src=$></script>"),
        ("script_moved_away.js", "<script src=$></script>"),
        ("module.js", "<script type=module src=$></script>"),
        (
            "module_async.js",
            "<script type=module async src=$></script>",
        ),
    ];
    const BODY: [(&str, &str); 2] = [
        ("script_body.js", "<script src=$></script>"),
        ("script_body_defer.js", "<script defer src=$></script>"),
    ];

    /// A page of the capture, without what Kage does not ask for.
    fn captured_page(page: &str, own: &str, near: &str) -> String {
        if page == "ordinary" {
            return format!(
                "<head><link rel=stylesheet href=/o1.css><script src=/o2.js></script>\
                 <script defer src=/o3.js></script><link rel=stylesheet href={near}/o4.css>\
                 <script async src=/o5.js></script><script type=module src=/o6.js></script>\
                 <script src={near}/o7.js></script></head><body>\
                 <script src=/o9.js></script></body>"
            );
        }
        let tags = |tags: &[(&str, &str)]| {
            tags.iter()
                .flat_map(|(file, tag)| {
                    [own, near].map(|origin| tag.replace('$', &format!("{origin}/{file}")))
                })
                .collect::<String>()
        };
        format!(
            "<head>{}<link rel=icon href=/icon.svg></head><body>{}</body>",
            tags(&HEAD),
            tags(&BODY)
        )
    }

    /// Every header of every stylesheet, script and icon the pinned browser
    /// asked for, in its order, is what level 1 sends for the same markup
    /// (`scripts/capture-browser-assets.sh`).
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One capture, read from front to back.
    async fn assets_are_asked_for_as_the_captured_browser_did() {
        let capture = Capture::read();
        let visits = capture.visits(false);
        let caller = CallerHeaders::none();
        let (budget, requests) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let mut differ = Vec::new();
        let mut compared = 0;

        for visit in &visits {
            let (scheme, host, cookie) = match visit.site.as_str() {
                "bare" => ("https", "bare.test", false),
                "cookie" => ("https", "kage.test", true),
                "http1" => ("https", "h1.test", true),
                "plain" => ("http", "plain.test", true),
                other => panic!("{other} is no site of the capture"),
            };
            let own = format!("{scheme}://www.{host}");
            let near = format!("{scheme}://static.{host}");
            let document = url(&format!("{own}/{}", visit.page));
            let client = client();
            if cookie {
                client.jar().store(
                    &document,
                    &format!("visitor=7; Domain={host}"),
                    Timestamp::now(),
                );
            }
            let run = AssetRun {
                client: &client,
                document: &document,
                guard: Guard::OperatorEndpoint,
                budget: &budget,
                requests: &requests,
                deadline: Instant::now() + Duration::from_secs(60),
            };
            let (assets, icon) = plan(
                &document,
                &scan(captured_page(&visit.page, &own, &near).as_bytes()),
                SubresourceScope::SameSite,
                1000,
                encoding_rs::UTF_8,
            );
            // Why it asks for no icon again, the capture does not say.
            let icon = icon.filter(|_| !visit.again);

            let mut asked = BTreeSet::new();
            for asset in assets.iter().chain(&icon) {
                let mut address = asset.url.clone();
                let mut chain = Chain::start(
                    (asset.markup.cors != Cors::No).then_some(&document),
                    &address,
                );
                let mut site = FetchSite::between(&document, &address);
                loop {
                    let named = &address[url::Position::BeforeHost..];
                    asked.insert(named.to_owned());
                    let seen: Vec<&CapturedRequest> = (visit.requests.iter())
                        .chain(&visit.differs)
                        .filter(|seen| seen.asset == named)
                        .collect();
                    let sent: Vec<Vec<String>> = seen
                        .iter()
                        .map(|seen| {
                            let conditional = seen.conditional();
                            let mut outgoing =
                                run.outgoing(asset, (&address, site), chain, &caller);
                            outgoing.conditional = &conditional;
                            let (_, order) = client.headers_of(&outgoing).unwrap();
                            let mut headers = client.carried(&outgoing).unwrap();
                            if seen.http == "2.0" {
                                order
                                    .http2_names(&headers)
                                    .iter()
                                    .map(|name| {
                                        format!("{name}: {}", headers[name].to_str().unwrap())
                                    })
                                    .collect()
                            } else {
                                let host = address.host_str().unwrap();
                                headers.insert(HOST, host.parse().unwrap());
                                order
                                    .http1_lines(&headers)
                                    .iter()
                                    .map(|(name, value)| format!("{name}: {value}"))
                                    .collect()
                            }
                        })
                        .collect();
                    compared += 1;
                    let priority = priority(&client, asset.kind, asset.markup);
                    if !(seen.iter().zip(&sent)).any(|(seen, sent)| {
                        seen.lines(&capture.usual) == *sent
                            && (seen.http != "2.0" || seen.frame.as_ref() == Some(&priority))
                    }) {
                        differ.push(format!(
                            "{} {} again={} {named} {priority:?}:\n  {sent:?}, not\n  {:?}",
                            visit.site,
                            visit.page,
                            visit.again,
                            seen.iter()
                                .map(|seen| seen.lines(&capture.usual))
                                .collect::<Vec<_>>(),
                        ));
                    }

                    if address.query().is_some() || !address.path().contains("_moved") {
                        break;
                    }
                    let to = if address.path().contains("_moved_away") {
                        &near
                    } else if named.starts_with("www.") {
                        &own
                    } else {
                        &near
                    };
                    let next = url(&format!("{to}{}?landed", address.path()));
                    (site, chain) =
                        run.redirected(asset.markup.cors, (site, chain), &address, &next);
                    address = next;
                }
            }

            // Nothing else of the kind was asked for but what the page's own
            // script and stylesheet did.
            for seen in &visit.requests {
                let path = seen.asset.split('?').next().unwrap_or_default();
                let ours = seen.asset.starts_with(&format!("www.{host}/"))
                    || seen.asset.starts_with(&format!("static.{host}/"));
                if ours
                    && [".css", ".js"].iter().any(|end| path.ends_with(end))
                    && !path.ends_with("/imported.css")
                    && !path.ends_with("/inserted.js")
                    && !asked.contains(&seen.asset)
                {
                    differ.push(format!("{} {}: never asked for", visit.site, seen.asset));
                }
            }
        }
        assert!(differ.is_empty(), "{}", differ.join("\n"));
        assert_eq!(visits.len(), 16);
        assert_eq!(compared, 504);
    }

    /// Of what a page's own script asks another site for, and of the
    /// preflights: level 1 runs no script, and has the same requests of a
    /// caller's. Their headers are replayed from `tests/fixtures/http-preflight/`.
    #[tokio::test]
    async fn a_script_and_its_preflight_have_the_captured_weight() {
        let capture = Capture::read();
        let client = client();
        let mut compared = 0;
        for visit in capture.visits(true) {
            for seen in visit.requests.iter().chain(&visit.differs) {
                let kind = if seen.asset.ends_with("_xhr.json") {
                    RequestKind::Xhr
                } else {
                    RequestKind::Fetch
                };
                let Some(frame) = &seen.frame else {
                    assert_eq!(seen.http, "1.1", "{}", seen.asset);
                    continue;
                };
                let sent = priority(&client, kind, Markup::default());
                assert_eq!(*frame, sent, "{}", seen.asset);
                compared += 1;
            }
        }
        // The preflight and the request of a `fetch()` and of an XHR, to two
        // sites, twice.
        assert_eq!(compared, 16);
    }

    #[test]
    fn markup_inside_comments_scripts_and_inert_elements_is_not_markup() {
        let found = scan(
            br#"<head>
<!-- <link rel="stylesheet" href="/commented.css"> -->
<script>document.write('<link rel="stylesheet" href="/written.css">');
  var s = "<script src='/nested.js'><\/script>";</script>
<style>/* <link rel="stylesheet" href="/in-style.css"> */</style>
<noscript><link rel="stylesheet" href="/noscript.css"></noscript>
<template><script src="/template.js"></script></template>
<textarea><script src="/textarea.js"></script></textarea>
<title><link rel="stylesheet" href="/title.css"></title>
<link rel="stylesheet" href="/real.css">
</head>"#,
        );

        assert_eq!(found.assets, [style("/real.css")]);
    }

    #[test]
    fn malformed_markup_is_survived() {
        for html in [
            &b""[..],
            b"<",
            b"<<<<",
            b"<link",
            b"<link rel=stylesheet href=",
            b"<link rel=\"stylesheet\" href=\"/open",
            b"<script src=/a.js",
            b"<!-- never closed <link rel=stylesheet href=/x.css>",
            b"<script>never closed <link rel=stylesheet href=/x.css>",
            b"<link = = = >",
            b"<link rel=stylesheet href>",
            b"<link rel=stylesheet href=''>",
            b"\xff\xfe<\x00l\x00i\x00n\x00k\x00",
            b"< link rel=stylesheet href=/spaced.css>",
        ] {
            let found = scan(html);
            assert!(
                found.assets.len() <= 1,
                "{:?}: {found:?}",
                String::from_utf8_lossy(html)
            );
        }
        // Unclosed quotes and tags still give up what was complete before.
        let found = scan(b"<link rel=stylesheet href=/first.css><script src=\"/open");
        assert_eq!(found.assets[0], style("/first.css"));
        // Attributes in any case, with odd spacing and self-closing slashes.
        let found =
            scan(b"<LINK\n  HREF = \"/a.css\"\n  REL = \"STYLESHEET\" />\n<base href=\"/sub/\"/>");
        assert_eq!(found.assets, [style("/a.css")]);
        assert_eq!(found.base.as_deref(), Some("/sub/"));
    }

    #[test]
    fn only_the_first_base_and_the_first_icon_count() {
        let found = scan(
            b"<base href='https://cdn.example.org/a/'><base href='/b/'>\
              <link rel=icon href=one.ico><link rel='icon' href=two.ico>",
        );

        assert_eq!(found.base.as_deref(), Some("https://cdn.example.org/a/"));
        assert_eq!(found.icon.as_deref(), Some("one.ico"));
    }

    fn planned(
        document: &str,
        discovered: &Discovered,
        scope: SubresourceScope,
        max: usize,
    ) -> (Vec<String>, Option<String>) {
        let (assets, icon) = plan(&url(document), discovered, scope, max, encoding_rs::UTF_8);
        (
            assets.iter().map(|asset| asset.url.to_string()).collect(),
            icon.map(|icon| icon.url.to_string()),
        )
    }

    #[test]
    fn only_first_party_assets_are_planned() {
        let discovered = Discovered {
            base: None,
            assets: vec![
                style("/css/main.css#section"),
                style("css/relative.css"),
                script("//static.example.org/js/app.js"),
                script("https://cdn.example.net/lib.js"),
                script("https://www.googletagmanager.com/gtm.js?id=X"),
                style("/css/main.css"),
                script("data:text/javascript,alert(1)"),
                script("javascript:void(0)"),
                script("http://www.example.org/js/insecure.js"),
                script("#"),
                script(""),
            ],
            icon: None,
        };

        let (assets, icon) = planned(
            "https://www.example.org/shop/list?page=2",
            &discovered,
            SubresourceScope::SameSite,
            12,
        );
        assert_eq!(
            assets,
            [
                "https://www.example.org/css/main.css",
                "https://www.example.org/shop/css/relative.css",
                "https://static.example.org/js/app.js",
            ]
        );
        // No icon named: a browser asks for /favicon.ico.
        assert_eq!(icon.as_deref(), Some("https://www.example.org/favicon.ico"));

        // Same origin only: the sibling host goes too.
        let (assets, _) = planned(
            "https://www.example.org/shop/list",
            &discovered,
            SubresourceScope::SameOrigin,
            12,
        );
        assert_eq!(
            assets,
            [
                "https://www.example.org/css/main.css",
                "https://www.example.org/shop/css/relative.css",
            ]
        );
    }

    #[test]
    fn the_limit_counts_the_icon_and_a_base_moves_relative_urls() {
        let discovered = Discovered {
            base: Some("/assets/v2/".to_owned()),
            assets: (0..20)
                .map(|index| script(&format!("s{index}.js")))
                .collect(),
            icon: Some("icon.png".to_owned()),
        };

        let (assets, icon) = planned(
            "https://www.example.org/",
            &discovered,
            SubresourceScope::SameSite,
            4,
        );
        assert_eq!(
            assets,
            [
                "https://www.example.org/assets/v2/s0.js",
                "https://www.example.org/assets/v2/s1.js",
                "https://www.example.org/assets/v2/s2.js",
            ]
        );
        assert_eq!(
            icon.as_deref(),
            Some("https://www.example.org/assets/v2/icon.png")
        );

        let (assets, icon) = planned(
            "https://www.example.org/",
            &discovered,
            SubresourceScope::SameSite,
            0,
        );
        assert_eq!(assets, Vec::<String>::new());
        assert_eq!(icon, None);

        // An icon on another site is not fetched, and nothing replaces it.
        let foreign = Discovered {
            base: None,
            assets: Vec::new(),
            icon: Some("https://cdn.example.net/icon.png".to_owned()),
        };
        let (_, icon) = planned(
            "https://www.example.org/",
            &foreign,
            SubresourceScope::SameSite,
            12,
        );
        assert_eq!(icon, None);

        // A base on another site makes every relative asset foreign.
        let moved = Discovered {
            base: Some("https://cdn.example.net/".to_owned()),
            assets: vec![script("app.js"), script("https://www.example.org/own.js")],
            icon: None,
        };
        let (assets, _) = planned(
            "https://www.example.org/",
            &moved,
            SubresourceScope::SameSite,
            12,
        );
        assert_eq!(assets, ["https://www.example.org/own.js"]);

        let plain = plan(
            &url("http://site.kage.test/"),
            &Discovered {
                base: None,
                assets: vec![style("/a.css")],
                icon: None,
            },
            SubresourceScope::SameSite,
            12,
            encoding_rs::UTF_8,
        );
        assert_eq!(
            plain.0,
            [Asset {
                kind: RequestKind::Style,
                markup: Markup::default(),
                url: url("http://site.kage.test/a.css")
            }]
        );
    }

    /// A query is written in the document's encoding, a path in UTF-8, and a
    /// character the encoding lacks as a numeric character reference, as the
    /// URL standard writes them; a UTF-16 document writes UTF-8 (F161).
    #[test]
    fn an_assets_query_is_written_in_the_documents_encoding() {
        let base = url("https://www.example.org/dir/page");
        let joined = |href: &str, encoding| {
            kage_core::urlnorm::join_in(&base, href, encoding)
                .unwrap()
                .to_string()
        };
        assert_eq!(
            joined("für.js?q=für", encoding_rs::WINDOWS_1252),
            "https://www.example.org/dir/f%C3%BCr.js?q=f%FCr"
        );
        assert_eq!(
            joined("/s?q=日本", encoding_rs::SHIFT_JIS),
            "https://www.example.org/s?q=%93%FA%96{"
        );
        assert_eq!(
            joined("/s?q=日", encoding_rs::WINDOWS_1252),
            "https://www.example.org/s?q=%26%2326085%3B"
        );
        assert_eq!(
            joined("/s?q=für", encoding_rs::UTF_16LE),
            "https://www.example.org/s?q=f%C3%BCr"
        );
        assert_eq!(
            joined("/s?q=für", encoding_rs::UTF_8),
            "https://www.example.org/s?q=f%C3%BCr"
        );
    }
}
