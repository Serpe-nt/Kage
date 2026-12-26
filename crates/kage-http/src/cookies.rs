//! The cookie jar of one client (spec §6.4, §9): storing what responses
//! set and choosing what a request carries, by a browser's rules.
//!
//! A server can tell a browser from an HTTP library by its cookies: a
//! library sends a `SameSite=Strict` cookie along with a request that came
//! from another site, accepts a cookie for `co.uk`, or returns cookies in
//! the order it happens to hold them. This jar follows the rules both
//! browsers follow (RFC 6265bis and Chromium's cookie store):
//!
//! - **Storing.** `Domain` must match the host and may not be a public
//!   suffix; `Secure` and a name with a prefix such as `__Secure-` need a
//!   secure origin; an insecure origin cannot replace a secure cookie;
//!   `SameSite=None` needs `Secure`; `Max-Age` wins over `Expires`; a
//!   lifetime is cut to 400 days; a name and value over 4096 bytes are
//!   refused; at most 180 cookies per site and 3000 in all, the least
//!   recently used go first.
//! - **Sending.** Host-only cookies go to their exact host; `Secure`
//!   cookies only to secure origins; `SameSite=Strict` only with requests
//!   from the cookie's own site, `Lax` (also when the attribute is missing)
//!   additionally with a top-level navigation by a safe method; the order is
//!   longest path first, then oldest first. A cookie set again after it was
//!   gone is a new one. One that is replaced keeps its age, in Chrome only
//!   where its value stays the same.
//!
//! # The browser's side
//!
//! The persona's browser has cookies of its own, and the jar knows them as
//! they were when they were last read (spec §6.4). What a response of the
//! http path stores or deletes after that is a [`CookieChange`]: the only
//! thing the browser is ever given ([`CookieJar::unseen`]), and with it what
//! the browser held before, so that a browser that moved on keeps its own.
//! What the browser holds replaces the jar's ([`CookieJar::absorb`]).
//!
//! # Persistence
//!
//! A jar is loaded from and saved to a [`CookieBackend`], keyed by its
//! [`JarOwner`]: the proxy the client leaves through and the persona the
//! client is. [`StoreCookies`] keeps jars in Postgres and refuses the jar
//! of a retired proxy or persona: cookies must never follow a persona to a
//! new address, and a new persona behind an old address never inherits
//! any.
//!
//! Session cookies are persisted too, because a restart of Kage is not the
//! user closing the browser. They are dropped when the jar is loaded after
//! it sat idle for longer than `http.session_cookie_idle`: the browser was
//! closed overnight.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use http::{HeaderValue, Uri, Version};
use jiff::{SignedDuration, Timestamp, civil};
use kage_core::domain::{CookieChange, CookieSameSite, HeldCookie, HttpCookie, OfferedCookie};
use kage_core::ids::{PersonaId, ProxyId};
use kage_core::persona::place::utc_instant;
use kage_store::{Store, StoreError};
use url::Url;
use wreq::cookie::{CookieStore, Cookies};

use crate::firefox_date;
use crate::profile::Family;
use crate::site;

/// Longest name plus value of one cookie, in bytes.
pub const MAX_COOKIE_BYTES: usize = 4096;

/// Longest value of one cookie attribute, in bytes.
const MAX_ATTRIBUTE_BYTES: usize = 1024;

/// Most cookies of one site (registrable domain).
pub const MAX_COOKIES_PER_SITE: usize = 180;

/// Most cookies in one jar.
pub const MAX_COOKIES: usize = 3000;

/// Longest lifetime a cookie can ask for.
const MAX_LIFETIME_DAYS: i64 = 400;

/// A cookie's last-use time is persisted only when it moved this far, so
/// that reading cookies does not rewrite the jar on every request.
const TOUCH_GRANULARITY_MINUTES: i64 = 5;

/// What a request is, as far as cookies care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CookieContext {
    /// Whether the request comes from the target's own site, or directly
    /// from the user. `false` for a request a page of another site caused.
    pub same_site: bool,
    /// Whether the request is a top-level navigation.
    pub top_level_navigation: bool,
    /// Whether the method is safe (`GET`, `HEAD`).
    pub safe_method: bool,
}

impl CookieContext {
    /// A navigation the user caused directly: every cookie applies.
    pub const DIRECT: Self = Self {
        same_site: true,
        top_level_navigation: true,
        safe_method: true,
    };
}

/// What became of a `Set-Cookie` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetCookieVerdict {
    /// The cookie was stored, or replaced an older one.
    Stored,
    /// The header asked to delete a cookie (it was already expired).
    Removed,
    /// The cookie's name or value is no text, and Kage cannot send it as the
    /// client's browser would. An older one of its name is gone.
    LeftOut,
    /// The header was ignored.
    Rejected(&'static str),
}

struct Entry {
    cookie: HttpCookie,
    /// Breaks ties between cookies created in the same instant.
    sequence: u64,
}

impl Entry {
    /// Its place in the order cookies of one path length are sent in.
    const fn place(&self) -> (Timestamp, u64) {
        (self.cookie.created_at, self.sequence)
    }
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    /// What the http path changed and the browser has not been given.
    changes: Vec<CookieChange>,
    next_sequence: u64,
    dirty: bool,
}

impl State {
    fn position(&self, cookie: &HttpCookie) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.cookie.same_as(cookie))
    }

    /// Notes that a response is about to change `cookie`, with what the
    /// browser held of it: what the jar holds, unless the http path changed
    /// that already.
    fn note_change(&mut self, cookie: &HttpCookie, now: Timestamp) {
        if self.changes.iter().any(|change| change.is_of(cookie)) {
            return;
        }
        let held = self
            .position(cookie)
            .map(|index| &self.entries[index].cookie)
            .filter(|held| !held.is_expired(now));
        let change = CookieChange {
            domain: cookie.domain.clone(),
            host_only: cookie.host_only,
            path: cookie.path.clone(),
            name: cookie.name.clone(),
            secure: held.map_or(cookie.secure, |held| held.secure),
            held: held.map(HeldCookie::of),
            offered: None,
            moved: false,
        };
        self.changes.push(change);
        if self.changes.len() > MAX_COOKIES {
            // The browser's own cookie stands.
            self.changes.remove(0);
        }
    }

    /// Drops the changes that came to nothing: cookies the browser never
    /// held or was sent, and which are gone from the jar as well.
    fn drop_moot_changes(&mut self, now: Timestamp) {
        let entries = &self.entries;
        self.changes.retain(|change| {
            change.held.is_some()
                || change.offered.is_some()
                || entries
                    .iter()
                    .any(|entry| change.is_of(&entry.cookie) && !entry.cookie.is_expired(now))
        });
    }

    /// Every unexpired cookie, oldest first.
    fn live(&self, now: Timestamp) -> Vec<HttpCookie> {
        let mut entries: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|entry| !entry.cookie.is_expired(now))
            .collect();
        entries.sort_by_key(|entry| entry.place());
        entries.iter().map(|entry| entry.cookie.clone()).collect()
    }

    /// Notes what a response is about to do to `cookie`. A `Partitioned`
    /// one is not to be handed over: a browser can only be given cookies
    /// outside its partitions, where this one would stand beside its own.
    fn note_response(&mut self, cookie: &HttpCookie, partitioned: bool, now: Timestamp) {
        if partitioned {
            self.forget_change(cookie);
        } else {
            self.note_change(cookie, now);
        }
    }

    /// Whether the http path put `cookie` at the end of the order since the
    /// browser held it.
    fn has_moved(&self, cookie: &HttpCookie) -> bool {
        self.changes
            .iter()
            .any(|change| change.is_of(cookie) && change.moved)
    }

    fn forget_change(&mut self, cookie: &HttpCookie) {
        self.changes.retain(|change| !change.is_of(cookie));
    }

    /// Puts a cookie in as it is, in the place of the same cookie or at the
    /// end.
    fn put(&mut self, cookie: HttpCookie) {
        if let Some(index) = self.position(&cookie) {
            self.entries[index].cookie = cookie;
        } else {
            self.push(cookie);
        }
    }

    /// Puts a cookie the jar does not hold behind those of its time.
    fn push(&mut self, cookie: HttpCookie) {
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.entries.push(Entry { cookie, sequence });
    }

    /// Puts the cookies in `order`, which the jar holds, in the order they
    /// are named in, among those of one path length: only there does the
    /// order decide what is sent. One that is not behind the one before it
    /// was moved to the end since, and is given the time `now`.
    fn arrange(&mut self, order: &[HttpCookie], now: Timestamp) {
        let mut last: HashMap<usize, (Timestamp, u64)> = HashMap::new();
        for cookie in order {
            let Some(index) = self.position(cookie) else {
                continue;
            };
            let fresh = self.next_sequence;
            let entry = &mut self.entries[index];
            let before = last.get(&cookie.path.len()).copied();
            if let Some(before) = before
                && entry.place() <= before
            {
                entry.cookie.created_at = now.max(before.0);
                entry.sequence = fresh;
                self.next_sequence += 1;
            }
            last.insert(cookie.path.len(), entry.place());
        }
    }
}

/// A cookie the browser has not been given, and what it held of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unseen {
    /// The cookie as the http path left it; expired when it is gone.
    pub cookie: HttpCookie,
    /// What the browser held when the http path first changed the cookie;
    /// `None` when it held none, as far as the jar knew.
    pub held: Option<HeldCookie>,
    /// What was sent to the browser with no answer read, if anything.
    pub offered: Option<OfferedCookie>,
}

/// What a persona's browser holds of some cookies, as its engine lists them.
#[derive(Debug, Clone, Copy)]
pub struct Listing<'a> {
    /// The browser.
    pub family: Family,
    /// The cookies it holds.
    pub cookies: &'a [HttpCookie],
    /// Whether they are in the order the browser sends them in. Chrome lists
    /// them so. Of Firefox the engine knows the order from what the browser
    /// sent, so not before it loaded a page of the host.
    pub in_order: bool,
    /// Whether it can be made to take a cookie it holds for a new one, with
    /// no request going out without it meanwhile.
    pub sets_anew: bool,
}

impl Listing<'_> {
    fn of(&self, cookie: &HttpCookie) -> Option<&HttpCookie> {
        self.cookies.iter().find(|held| held.same_as(cookie))
    }

    /// Whether the browser puts `cookie` at the end of the order by itself
    /// as it is given it: it holds none, or is Chrome and holds another value.
    fn puts_last(&self, cookie: &HttpCookie) -> bool {
        self.of(cookie)
            .is_none_or(|held| self.family == Family::Chrome && held.value != cookie.value)
    }

    /// Whether `cookie` is to be ended in the browser before it is set: it
    /// was gone at level 1 (`moved`), and the browser would leave it in its
    /// old place.
    fn is_set_anew(&self, cookie: &HttpCookie, moved: bool) -> bool {
        self.sets_anew && moved && !self.puts_last(cookie)
    }
}

/// The cookies of one client.
#[derive(Default)]
pub struct CookieJar {
    state: Mutex<State>,
}

impl fmt::Debug for CookieJar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the values: they are session identifiers.
        f.debug_struct("CookieJar")
            .field("cookies", &self.len())
            .finish()
    }
}

/// The fields of one `Set-Cookie` header.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSetCookie {
    name: String,
    value: String,
    domain: Option<String>,
    path: Option<String>,
    expires: Option<Timestamp>,
    max_age: Option<i64>,
    secure: bool,
    http_only: bool,
    same_site: Option<CookieSameSite>,
    partitioned: bool,
    /// What of it Kage cannot send as the client's browser would.
    unsendable: Option<Unsendable>,
}

/// The part of a cookie whose bytes are no text and which the client's
/// browser sends in a way a jar of texts cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unsendable {
    Name,
    Value,
}

fn has_control(text: &[u8]) -> bool {
    text.iter()
        .copied()
        .any(|byte| (byte < 0x20 && byte != b'\t') || byte == 0x7f)
}

/// `text` up to its first `=` and after it; `None` without one.
fn split_pair(text: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = text.iter().position(|byte| *byte == b'=')?;
    Some((&text[..at], &text[at + 1..]))
}

/// Whether a tab stands inside a name or a value of a header's `part`, the
/// cookie's own or an attribute's; one around them does not count.
fn has_inner_tab(part: &[u8]) -> bool {
    let (name, value) = split_pair(part).unwrap_or((part, b""));
    [name, value]
        .iter()
        .any(|text| text.trim_ascii().contains(&b'\t'))
}

/// Why a client of `family` refuses a cookie without a name, if it does.
/// Firefox knows none. Chrome refuses one that a server would read as a
/// cookie with a name, or as one of a prefix that vouches for it.
fn nameless_refusal(value: &[u8], family: Option<Family>) -> Option<&'static str> {
    const VOUCHED: [&[u8]; 3] = [b"__secure-", b"__host-", b"__http-"];
    let lower = value.to_ascii_lowercase();
    if value.is_empty() {
        Some("the cookie has neither a name nor a value")
    } else if family == Some(Family::Firefox) {
        Some("the cookie has no name")
    } else if family == Some(Family::Chrome)
        && (value.contains(&b'=') || VOUCHED.iter().any(|prefix| lower.starts_with(prefix)))
    {
        Some("the cookie has no name, and its value looks like one")
    } else {
        None
    }
}

/// Reads a `Set-Cookie` header as a browser of `family` does. Its sizes are
/// those of the bytes the site wrote.
fn parse_set_cookie(
    header: &[u8],
    family: Option<Family>,
) -> Result<ParsedSetCookie, &'static str> {
    let mut parts = header.split(|byte| *byte == b';');
    if family == Some(Family::Chrome) && parts.clone().any(has_inner_tab) {
        return Err("the header holds a tab");
    }
    let pair = parts.next().unwrap_or_default();
    // Without `=` it is all name in Firefox and all value otherwise.
    let (name, value) = split_pair(pair).unwrap_or(match family {
        Some(Family::Firefox) => (pair, b""),
        Some(Family::Chrome) | None => (b"", pair),
    });
    let (name, value) = (name.trim_ascii(), value.trim_ascii());
    if name.is_empty()
        && let Some(reason) = nameless_refusal(value, family)
    {
        return Err(reason);
    }
    if has_control(name) || has_control(value) {
        return Err("the cookie holds a control character");
    }
    if name.len() + value.len() > MAX_COOKIE_BYTES {
        return Err("the cookie is larger than 4096 bytes");
    }
    let is_text = |bytes| std::str::from_utf8(bytes).is_ok();
    let unsendable = if !is_text(name) {
        Some(Unsendable::Name)
    } else if family != Some(Family::Firefox) && !is_text(value) {
        Some(Unsendable::Value)
    } else {
        None
    };
    let mut parsed = ParsedSetCookie {
        name: String::from_utf8_lossy(name).into_owned(),
        value: String::from_utf8_lossy(value).into_owned(),
        domain: None,
        path: None,
        expires: None,
        max_age: None,
        secure: false,
        http_only: false,
        same_site: None,
        partitioned: false,
        unsendable,
    };
    for attribute in parts {
        let (key, value) = split_pair(attribute).unwrap_or((attribute, b""));
        // Any other space, a no-break space say, is a character as others are.
        let (key, value) = (key.trim_ascii(), value.trim_ascii());
        if value.len() > MAX_ATTRIBUTE_BYTES {
            continue;
        }
        let (key, value) = (String::from_utf8_lossy(key), String::from_utf8_lossy(value));
        let value = value.as_ref();
        // The last occurrence of an attribute wins.
        match key.to_ascii_lowercase().as_str() {
            // Firefox reads the last one, and that alone.
            "expires" if family == Some(Family::Firefox) => {
                parsed.expires = firefox_date::read(value);
            }
            "expires" => parsed.expires = parse_http_date(value).or(parsed.expires),
            "max-age" => {
                let digits = value.strip_prefix('-').unwrap_or(value);
                if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                    // More digits than fit is "for ever" or "long ago".
                    parsed.max_age = Some(value.parse().unwrap_or(if value.starts_with('-') {
                        i64::MIN
                    } else {
                        i64::MAX
                    }));
                }
            }
            "domain" => {
                let domain = value
                    .strip_prefix('.')
                    .unwrap_or(value)
                    .to_ascii_lowercase();
                parsed.domain = (!domain.is_empty()).then_some(domain);
            }
            "path" => {
                parsed.path = value.starts_with('/').then(|| value.to_owned());
            }
            "secure" => parsed.secure = true,
            "httponly" => parsed.http_only = true,
            "partitioned" => parsed.partitioned = true,
            "samesite" => {
                parsed.same_site = match value.to_ascii_lowercase().as_str() {
                    "strict" => Some(CookieSameSite::Strict),
                    "lax" => Some(CookieSameSite::Lax),
                    "none" => Some(CookieSameSite::None),
                    _ => None,
                };
            }
            _ => {}
        }
    }
    // Firefox keeps a tab everywhere else, and no URL has a path with one.
    if parsed.path.as_ref().is_some_and(|path| path.contains('\t')) {
        return Err("the Path attribute holds a tab");
    }
    Ok(parsed)
}

/// Reads a date from a header the lenient way browsers read a cookie date
/// (RFC 6265 §5.1.1): the tokens may come in any order, and only a time, a
/// day, a month name and a year need to be found. Every HTTP date format is
/// read by this. A year before 1601, which the RFC refuses, is long ago, as
/// in both browsers. For Firefox's own reader of a cookie's date see
/// [`firefox_date`].
pub(crate) fn parse_http_date(text: &str) -> Option<Timestamp> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mut time: Option<(i8, i8, i8)> = None;
    let mut day: Option<i8> = None;
    let mut month: Option<i8> = None;
    let mut year: Option<i16> = None;
    let is_delimiter =
        |character: char| matches!(character, '\t' | ' '..='/' | ';'..='@' | '['..='`' | '{'..='~');
    for token in text.split(is_delimiter).filter(|token| !token.is_empty()) {
        if time.is_none() && token.contains(':') {
            let mut fields = token.split(':').map(|field| {
                let digits: String = field.chars().take_while(char::is_ascii_digit).collect();
                (!digits.is_empty() && digits.len() <= 2)
                    .then(|| digits.parse::<i8>().ok())
                    .flatten()
            });
            if let (Some(Some(hour)), Some(Some(minute)), Some(Some(second))) =
                (fields.next(), fields.next(), fields.next())
            {
                time = Some((hour, minute, second));
                continue;
            }
        }
        let digits: String = token.chars().take_while(char::is_ascii_digit).collect();
        if day.is_none() && (1..=2).contains(&digits.len()) {
            day = digits.parse().ok();
            continue;
        }
        if month.is_none()
            && let Some(prefix) = token.get(..3)
            && let Some(index) = MONTHS
                .iter()
                .position(|name| name.eq_ignore_ascii_case(prefix))
        {
            month = i8::try_from(index + 1).ok();
            continue;
        }
        if year.is_none() && (2..=4).contains(&digits.len()) {
            year = digits.parse().ok();
        }
    }
    let (hour, minute, second) = time?;
    let year = match year? {
        year @ 70..=99 => year + 1900,
        year @ 0..=69 => year + 2000,
        year => year,
    };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // The last days of the year 9999, which a site writes for "never", are
    // past the last moment a timestamp has: they are that moment.
    let date = civil::Date::new(year, month?, day?).ok()?;
    Some(utc_instant(date.at(hour, minute, second, 0)))
}

/// Whether `host` is `domain` or a subdomain of it (RFC 6265 §5.1.3).
fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || (!site::is_ip_literal(host)
            && host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

/// The path a cookie without a `Path` attribute gets (RFC 6265 §5.1.4).
fn default_path(request_path: &str) -> &str {
    if !request_path.starts_with('/') {
        return "/";
    }
    match request_path.rfind('/') {
        Some(0) | None => "/",
        Some(last) => &request_path[..last],
    }
}

/// Whether a cookie for `cookie_path` is sent with a request to
/// `request_path` (RFC 6265 §5.1.4).
fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    request_path == cookie_path
        || (request_path.starts_with(cookie_path)
            && (cookie_path.ends_with('/')
                || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')))
}

/// A `Set-Cookie` header a response may send.
struct Admitted {
    cookie: HttpCookie,
    /// Whether it came from an origin that may set a `Secure` cookie.
    secure_origin: bool,
    /// Whether it is for the partition of the site alone (`Partitioned`).
    partitioned: bool,
    /// What of it Kage cannot send as the client's browser would.
    unsendable: Option<Unsendable>,
}

/// Decides, from the header and the response's URL alone, whether a client
/// of `family` accepts a `Set-Cookie` header, and what cookie it describes.
fn admit(
    url: &Url,
    header: &[u8],
    family: Option<Family>,
    now: Timestamp,
) -> Result<Admitted, &'static str> {
    let parsed = parse_set_cookie(header, family)?;
    let host = site::host_of(url).ok_or("the response has no host")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("the response is not from an http(s) URL");
    }
    let secure_origin = site::is_trustworthy(url);

    // A Domain attribute that is a public suffix is only acceptable when it
    // is the host itself, and then the cookie is host-only.
    let (domain, host_only) = match parsed.domain {
        None => (host, true),
        Some(domain) if site::is_public_suffix(&domain) || site::is_ip_literal(&domain) => {
            if domain != host {
                return Err("the Domain attribute is a public suffix or another address");
            }
            (host, true)
        }
        Some(domain) => {
            if !domain_matches(&host, &domain) {
                return Err("the Domain attribute is another site's");
            }
            (domain, false)
        }
    };
    let path = parsed
        .path
        .unwrap_or_else(|| default_path(url.path()).to_owned());

    if parsed.secure && !secure_origin {
        return Err("a Secure cookie from an insecure origin");
    }
    let name_lower = parsed.name.to_ascii_lowercase();
    if name_lower.starts_with("__secure-") && !(parsed.secure && secure_origin) {
        return Err("a __Secure- cookie must be Secure");
    }
    if name_lower.starts_with("__host-")
        && !(parsed.secure && secure_origin && host_only && path == "/")
    {
        return Err("a __Host- cookie must be Secure, host-only and for the path /");
    }
    if ["__http-", "__host-http-"]
        .iter()
        .any(|prefix| name_lower.starts_with(prefix))
        && !(parsed.secure && secure_origin && parsed.http_only)
    {
        return Err("a __Http- or __Host-Http- cookie must be Secure and HttpOnly");
    }
    if parsed.same_site == Some(CookieSameSite::None) && !parsed.secure {
        return Err("SameSite=None needs Secure");
    }

    let limit = now + SignedDuration::from_hours(MAX_LIFETIME_DAYS * 24);
    let expires_at = match (parsed.max_age, parsed.expires) {
        (Some(seconds), _) if seconds <= 0 => Some(now),
        (Some(seconds), _) => Some(
            now.checked_add(SignedDuration::from_secs(seconds))
                .map_or(limit, |at| at.min(limit)),
        ),
        (None, Some(expires)) => Some(expires.min(limit)),
        (None, None) => None,
    };
    Ok(Admitted {
        cookie: HttpCookie {
            domain,
            host_only,
            path,
            name: parsed.name,
            value: parsed.value,
            secure: parsed.secure,
            http_only: parsed.http_only,
            same_site: parsed.same_site,
            expires_at,
            created_at: now,
            last_used_at: now,
        },
        secure_origin,
        partitioned: parsed.partitioned,
        unsendable: parsed.unsendable,
    })
}

/// The site a cookie counts toward for the per-site limit.
fn site_key(domain: &str) -> String {
    site::registrable_domain(domain).unwrap_or_else(|| domain.to_owned())
}

impl CookieJar {
    /// An empty jar.
    pub fn new() -> Self {
        Self::default()
    }

    /// A jar holding stored cookies. Expired cookies are left out, and so
    /// are session cookies when nothing in the jar was used for longer than
    /// `session_idle`: the browser has been closed in between. A session
    /// cookie that goes this way takes its change with it: nobody deleted
    /// it. A cookie that expired does not: the browser is to lose what it
    /// replaced.
    pub fn from_stored(
        cookies: Vec<HttpCookie>,
        changes: Vec<CookieChange>,
        now: Timestamp,
        session_idle: std::time::Duration,
    ) -> Self {
        let loaded = cookies.len();
        let last_activity = cookies.iter().map(|cookie| cookie.last_used_at).max();
        let idle_limit = SignedDuration::try_from(session_idle).unwrap_or(SignedDuration::MAX);
        let session_over = last_activity.is_some_and(|last| now - last > idle_limit);
        let mut state = State {
            changes,
            ..State::default()
        };
        for cookie in cookies {
            if cookie.is_expired(now) {
                continue;
            }
            if session_over && cookie.is_session() {
                state.forget_change(&cookie);
                continue;
            }
            state.entries.push(Entry {
                cookie,
                sequence: state.next_sequence,
            });
            state.next_sequence += 1;
        }
        // What was dropped must also go from the store.
        state.dirty = state.entries.len() != loaded;
        state.drop_moot_changes(now);
        Self {
            state: Mutex::new(state),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores what one `Set-Cookie` header of a response from `url` asks
    /// for, as a client that is no browser's does.
    pub fn store(&self, url: &Url, header: &str, now: Timestamp) -> SetCookieVerdict {
        self.store_header(url, header.as_bytes(), None, now)
    }

    /// Stores what the `Set-Cookie` headers of a response from `url` ask
    /// for, as a browser of `family` would; `None` is no browser's client.
    ///
    /// A site can write bytes that are no UTF-8 (a word in Latin-1). Chrome
    /// keeps and sends them as they are, Firefox those of a name; of those of
    /// a value it makes U+FFFD. A jar holds text: a cookie it cannot send as
    /// the browser does is left out, since a site is better sent no cookie
    /// than a wrong one, and how many those were is logged, never which.
    pub fn store_headers(
        &self,
        url: &Url,
        headers: &mut dyn Iterator<Item = &HeaderValue>,
        family: Option<Family>,
        now: Timestamp,
    ) {
        let mut left_out = 0_usize;
        for header in headers {
            match self.store_header(url, header.as_bytes(), family, now) {
                SetCookieVerdict::LeftOut => left_out += 1,
                SetCookieVerdict::Rejected(reason) => {
                    tracing::debug!(host = url.host_str(), reason, "ignored a Set-Cookie header");
                }
                SetCookieVerdict::Stored | SetCookieVerdict::Removed => {}
            }
        }
        if left_out > 0 {
            tracing::warn!(
                host = url.host_str(),
                cookies = left_out,
                "left out cookies whose name or value is not UTF-8"
            );
        }
    }

    /// One header of [`Self::store_headers`].
    fn store_header(
        &self,
        url: &Url,
        header: &[u8],
        family: Option<Family>,
        now: Timestamp,
    ) -> SetCookieVerdict {
        let Admitted {
            cookie,
            secure_origin,
            partitioned,
            unsendable,
        } = match admit(url, header, family, now) {
            Ok(admitted) => admitted,
            Err(reason) => return SetCookieVerdict::Rejected(reason),
        };
        let expired = cookie.is_expired(now);
        let gone = if expired {
            SetCookieVerdict::Removed
        } else {
            SetCookieVerdict::LeftOut
        };
        if unsendable == Some(Unsendable::Name) {
            // No cookie of the jar has this name.
            return gone;
        }

        let mut state = self.lock();
        if !secure_origin
            && state.entries.iter().any(|entry| {
                let other = &entry.cookie;
                other.secure
                    && !other.is_expired(now)
                    && other.name == cookie.name
                    && (domain_matches(&cookie.domain, &other.domain)
                        || domain_matches(&other.domain, &cookie.domain))
                    && path_matches(&cookie.path, &other.path)
            })
        {
            return SetCookieVerdict::Rejected("an insecure origin cannot replace a Secure cookie");
        }

        // One that ran out is gone: what is set again after it is new.
        let existing = state.position(&cookie);
        if expired || unsendable.is_some() {
            if let Some(index) = existing {
                state.note_response(&cookie, partitioned, now);
                state.entries.remove(index);
                // One the browser never held is nothing to delete there.
                state.drop_moot_changes(now);
                state.dirty = true;
            }
            return gone;
        }
        state.note_response(&cookie, partitioned, now);
        if let Some(index) = existing {
            // A replaced cookie keeps its age, and so its place in the order
            // it is sent in; in Chrome only with the same value.
            let entry = &mut state.entries[index];
            if !entry.cookie.is_expired(now)
                && (family != Some(Family::Chrome) || entry.cookie.value == cookie.value)
            {
                entry.cookie = HttpCookie {
                    created_at: entry.cookie.created_at,
                    ..cookie
                };
                state.dirty = true;
                return SetCookieVerdict::Stored;
            }
            state.entries.remove(index);
        }
        if let Some(change) = state
            .changes
            .iter_mut()
            .find(|change| change.is_of(&cookie))
        {
            change.moved = true;
        }
        let site = site_key(&cookie.domain);
        state.push(cookie);
        evict(&mut state, &site, now);
        state.dirty = true;
        SetCookieVerdict::Stored
    }

    /// The cookies a request to `url` carries, as `(name, value)` pairs in
    /// the order a browser sends them.
    pub fn matching(
        &self,
        url: &Url,
        context: CookieContext,
        now: Timestamp,
    ) -> Vec<(String, String)> {
        let Some(host) = site::host_of(url) else {
            return Vec::new();
        };
        if !matches!(url.scheme(), "http" | "https") {
            return Vec::new();
        }
        let secure_origin = site::is_trustworthy(url);
        let path = if url.path().is_empty() {
            "/"
        } else {
            url.path()
        };
        let granularity = SignedDuration::from_mins(TOUCH_GRANULARITY_MINUTES);

        let mut state = self.lock();
        let mut touched = false;
        let mut chosen: Vec<(usize, Timestamp, u64, String, String)> = Vec::new();
        for entry in &mut state.entries {
            let cookie = &mut entry.cookie;
            let applies = !cookie.is_expired(now)
                && (if cookie.host_only {
                    host == cookie.domain
                } else {
                    domain_matches(&host, &cookie.domain)
                })
                && path_matches(path, &cookie.path)
                && (!cookie.secure || secure_origin)
                && match cookie.same_site {
                    Some(CookieSameSite::None) => true,
                    Some(CookieSameSite::Strict) => context.same_site,
                    // A missing attribute is treated as Lax.
                    Some(CookieSameSite::Lax) | None => {
                        context.same_site || (context.top_level_navigation && context.safe_method)
                    }
                };
            if !applies {
                continue;
            }
            if now - cookie.last_used_at >= granularity {
                cookie.last_used_at = now;
                touched = true;
            }
            chosen.push((
                cookie.path.len(),
                cookie.created_at,
                entry.sequence,
                cookie.name.clone(),
                cookie.value.clone(),
            ));
        }
        state.dirty |= touched;
        drop(state);
        chosen.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then(left.1.cmp(&right.1))
                .then(left.2.cmp(&right.2))
        });
        chosen
            .into_iter()
            .map(|(_, _, _, name, value)| (name, value))
            .collect()
    }

    /// Every unexpired cookie, oldest first.
    pub fn snapshot(&self, now: Timestamp) -> Vec<HttpCookie> {
        self.lock().live(now)
    }

    /// What is persisted: the cookies and what the browser has not been
    /// given, as they are at one moment.
    pub fn stored(&self, now: Timestamp) -> StoredJar {
        let state = self.lock();
        StoredJar {
            cookies: state.live(now),
            changes: state.changes.clone(),
        }
    }

    /// What the browser has not been given.
    pub fn changes(&self) -> Vec<CookieChange> {
        self.lock().changes.clone()
    }

    /// Puts a cookie of the browser's into the jar as it is, replacing the
    /// same cookie.
    pub fn import(&self, cookie: HttpCookie) {
        let mut state = self.lock();
        state.forget_change(&cookie);
        state.put(cookie);
        state.dirty = true;
    }

    /// What the http path stored or deleted and the browser has not been
    /// given, of the cookies `covers` picks. A cookie that is gone from the
    /// jar, deleted or expired, comes as one that expired by `now`.
    pub fn unseen(&self, covers: impl Fn(&HttpCookie) -> bool, now: Timestamp) -> Vec<Unseen> {
        let state = self.lock();
        state
            .changes
            .iter()
            .map(|change| Unseen {
                cookie: state
                    .entries
                    .iter()
                    .find(|entry| change.is_of(&entry.cookie))
                    .map_or_else(|| change.deletion(now), |entry| entry.cookie.clone()),
                held: change.held.clone(),
                offered: change.offered.clone(),
            })
            .filter(|unseen| {
                let moot = unseen.held.is_none()
                    && unseen.offered.is_none()
                    && unseen.cookie.is_expired(now);
                !moot && covers(&unseen.cookie)
            })
            .collect()
    }

    /// Replaces what the jar holds of the cookies `covers` picks with what
    /// the browser's `listing` has of them: a cookie the browser no longer has
    /// goes, and a change of the http path the browser was not given is over.
    /// Only the cookies in `newer` stay as the http path left them.
    ///
    /// The cookies are then in the order the browser sends them in: the
    /// listing's where it has that, the jar's otherwise. Those in `newer` are
    /// where the browser will have them once it is given them
    /// ([`Self::to_hand_over`]).
    ///
    /// A browser lists the cookies of its partitions (those a frame in
    /// another site got) without saying so. One it lists twice has two
    /// values, and nobody can say which is the site's own: the jar keeps the
    /// one it has where it is one of them, and none otherwise.
    pub fn absorb(
        &self,
        covers: impl Fn(&HttpCookie) -> bool,
        listing: Listing<'_>,
        newer: &[HttpCookie],
        now: Timestamp,
    ) {
        let holds = listing.cookies;
        let mut state = self.lock();
        let is_newer = |cookie: &HttpCookie| newer.iter().any(|other| other.same_as(cookie));
        let times = |cookie: &HttpCookie| holds.iter().filter(|held| held.same_as(cookie)).count();
        let stays = |cookie: &HttpCookie| {
            !covers(cookie)
                || is_newer(cookie)
                || match times(cookie) {
                    0 => false,
                    1 => true,
                    _ => holds
                        .iter()
                        .any(|held| held.same_as(cookie) && held.value == cookie.value),
                }
        };
        state.entries.retain(|entry| stays(&entry.cookie));
        state.changes.retain(|change| {
            let cookie = change.deletion(Timestamp::UNIX_EPOCH);
            !covers(&cookie) || is_newer(&cookie)
        });
        let once: Vec<HttpCookie> = holds
            .iter()
            .filter(|cookie| !is_newer(cookie) && times(cookie) == 1)
            .cloned()
            .collect();
        for mut cookie in once {
            state.forget_change(&cookie);
            if let Some(index) = state.position(&cookie) {
                cookie.created_at = state.entries[index].cookie.created_at;
            }
            state.put(cookie);
        }
        let own = state.live(now);
        let (last, own): (Vec<_>, Vec<_>) = own
            .into_iter()
            .filter(|cookie| covers(cookie))
            .partition(|cookie| {
                is_newer(cookie)
                    && (listing.puts_last(cookie)
                        || listing.is_set_anew(cookie, state.has_moved(cookie)))
            });
        let mut order = own;
        if listing.in_order {
            let at = |cookie: &HttpCookie| holds.iter().position(|held| held.same_as(cookie));
            order.sort_by_key(at);
        }
        order.extend(last);
        state.arrange(&order, now);
        state.dirty = true;
    }

    /// The cookies in `newer` as the jar has them, in its order, and what the
    /// browser with this `listing` is to be sent so that it has them in the
    /// same order: right before a cookie to be set anew stands its deletion.
    pub fn to_hand_over(
        &self,
        newer: &[HttpCookie],
        listing: Listing<'_>,
        now: Timestamp,
    ) -> (Vec<HttpCookie>, Vec<HttpCookie>) {
        let state = self.lock();
        let mut given: Vec<HttpCookie> = newer
            .iter()
            .filter(|cookie| cookie.is_expired(now))
            .cloned()
            .collect();
        given.extend(
            state
                .live(now)
                .into_iter()
                .filter(|cookie| newer.iter().any(|other| other.same_as(cookie))),
        );
        let mut sent = Vec::new();
        for cookie in &given {
            if !cookie.is_expired(now)
                && listing.is_set_anew(cookie, state.has_moved(cookie))
                && let Some(change) = state.changes.iter().find(|change| change.is_of(cookie))
            {
                sent.push(change.deletion(now));
            }
            sent.push(cookie.clone());
        }
        (given, sent)
    }

    /// Notes that the cookies in `newer` are about to be sent to the
    /// browser, which `holds` these now: to be saved before they are.
    pub fn offered(&self, newer: &[HttpCookie], holds: &[HttpCookie], now: Timestamp) {
        let mut state = self.lock();
        for change in &mut state.changes {
            let Some(cookie) = newer.iter().find(|cookie| change.is_of(cookie)) else {
                continue;
            };
            let held = holds.iter().find(|cookie| change.is_of(cookie));
            change.secure = held.map_or(change.secure, |held| held.secure);
            change.held = held.map(HeldCookie::of);
            change.offered = Some(if cookie.is_expired(now) {
                OfferedCookie::Deletion
            } else {
                OfferedCookie::Cookie {
                    state: HeldCookie::of(cookie),
                    secure: cookie.secure,
                }
            });
        }
        state.dirty = true;
    }

    /// Notes that the cookies in `newer` were certainly not sent after all.
    pub fn not_sent(&self, newer: &[HttpCookie]) {
        let mut state = self.lock();
        for change in &mut state.changes {
            if newer.iter().any(|cookie| change.is_of(cookie)) {
                change.offered = None;
            }
        }
        state.dirty = true;
    }

    /// Notes that the browser answered for the cookies in `given`, which it
    /// now holds, or lost where they had expired by `now`; one it refused is
    /// over too, its own stands. What the http path changed again in the
    /// meantime stays to be handed over.
    pub fn handed_over(&self, given: &[HttpCookie], now: Timestamp) {
        let mut state = self.lock();
        for cookie in given {
            let gone = cookie.is_expired(now);
            let place = state
                .position(cookie)
                .map(|index| state.entries[index].cookie.created_at);
            let unchanged = match state.position(cookie) {
                Some(index) => {
                    let current = &state.entries[index].cookie;
                    current.value == cookie.value
                        && current.expires_at == cookie.expires_at
                        && current.created_at == cookie.created_at
                }
                None => gone,
            };
            if unchanged {
                state.forget_change(cookie);
            } else if let Some(change) =
                state.changes.iter_mut().find(|change| change.is_of(cookie))
            {
                change.offered = None;
                change.secure = cookie.secure;
                change.held = (!gone).then(|| HeldCookie::of(cookie));
                change.moved = place != Some(cookie.created_at);
            }
        }
        state.dirty = true;
    }

    /// Whether the jar changed since this was last asked. Asking resets it.
    pub fn take_dirty(&self) -> bool {
        std::mem::take(&mut self.lock().dirty)
    }

    /// Marks the jar as changed, after a save that did not go through.
    pub fn mark_dirty(&self) {
        self.lock().dirty = true;
    }

    /// How many cookies the jar holds, expired ones included until they are
    /// next looked at.
    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    /// Whether the jar holds no cookie.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Drops expired cookies, then the least recently used ones of `site` and
/// of the jar until both are within their limits.
fn evict(state: &mut State, site: &str, now: Timestamp) {
    let before = state.entries.len();
    state.entries.retain(|entry| !entry.cookie.is_expired(now));
    if state.entries.len() != before {
        state.drop_moot_changes(now);
    }
    let oldest = |entries: &[Entry], only_site: Option<&str>| {
        entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                only_site.is_none_or(|site| site_key(&entry.cookie.domain) == site)
            })
            .min_by_key(|(_, entry)| (entry.cookie.last_used_at, entry.sequence))
            .map(|(index, _)| index)
    };
    while state
        .entries
        .iter()
        .filter(|entry| site_key(&entry.cookie.domain) == site)
        .count()
        > MAX_COOKIES_PER_SITE
    {
        match oldest(&state.entries, Some(site)) {
            Some(index) => {
                // Pushed out, not deleted: the browser keeps its own.
                let pushed_out = state.entries.remove(index);
                state.forget_change(&pushed_out.cookie);
            }
            None => break,
        }
    }
    while state.entries.len() > MAX_COOKIES {
        match oldest(&state.entries, None) {
            Some(index) => {
                // Pushed out, not deleted: the browser keeps its own.
                let pushed_out = state.entries.remove(index);
                state.forget_change(&pushed_out.cookie);
            }
            None => break,
        }
    }
}

/// The jar as wreq sees it for one request: wreq asks it for the `Cookie`
/// header once it knows whether the connection speaks HTTP/2, and hands it
/// the `Set-Cookie` headers of the response.
pub(crate) struct HopCookies {
    jar: Arc<CookieJar>,
    url: Url,
    context: CookieContext,
    /// The browser the client is.
    family: Family,
    /// Whether the request carries cookies at all.
    credentials: bool,
}

impl HopCookies {
    pub(crate) const fn new(
        jar: Arc<CookieJar>,
        url: Url,
        context: CookieContext,
        family: Family,
    ) -> Self {
        Self {
            jar,
            url,
            context,
            family,
            credentials: true,
        }
    }

    /// With `false`: a request that neither sends cookies nor keeps the
    /// ones its response sets, as a script's request to another origin.
    #[must_use]
    pub(crate) const fn with_credentials(mut self, credentials: bool) -> Self {
        self.credentials = credentials;
        self
    }
}

impl HopCookies {
    /// The cookies of the request, each as `name=value`, in the order sent.
    fn crumbs(&self) -> Vec<String> {
        let pairs = self.jar.matching(&self.url, self.context, Timestamp::now());
        pairs
            .into_iter()
            .map(|(name, value)| {
                if name.is_empty() {
                    value
                } else {
                    format!("{name}={value}")
                }
            })
            .collect()
    }

    /// The cookies of the request as one header; `None` without any.
    pub(crate) fn joined(&self) -> Option<HeaderValue> {
        let crumbs = self.crumbs();
        (!crumbs.is_empty())
            .then(|| HeaderValue::from_str(&crumbs.join("; ")).ok())
            .flatten()
    }
}

impl CookieStore for HopCookies {
    fn set_cookies(&self, cookie_headers: &mut dyn Iterator<Item = &HeaderValue>, _uri: &Uri) {
        if !self.credentials {
            return;
        }
        self.jar.store_headers(
            &self.url,
            cookie_headers,
            Some(self.family),
            Timestamp::now(),
        );
    }

    fn cookies(&self, _uri: &Uri, version: Version) -> Cookies {
        crate::reuse::connection_taken();
        if !self.credentials {
            return Cookies::Empty;
        }
        let crumbs = self.crumbs();
        if crumbs.is_empty() {
            return Cookies::Empty;
        }
        if matches!(version, Version::HTTP_2 | Version::HTTP_3) {
            // Both browsers send one field per cookie on HTTP/2, which
            // compresses better.
            Cookies::Uncompressed(
                crumbs
                    .iter()
                    .filter_map(|crumb| HeaderValue::from_str(crumb).ok())
                    .collect(),
            )
        } else {
            HeaderValue::from_str(&crumbs.join("; ")).map_or(Cookies::Empty, Cookies::Compressed)
        }
    }
}

/// Why a jar could not be loaded or saved.
#[derive(Debug, thiserror::Error)]
pub enum CookieBackendError {
    /// The proxy is retired: its cookies must not be used again.
    #[error("proxy {0} is retired; its cookies are not loaded")]
    ProxyRetired(ProxyId),
    /// The proxy is not in the store.
    #[error("proxy {0} is not known")]
    UnknownProxy(ProxyId),
    /// The persona is retired, or lives behind another proxy: its cookies
    /// must not be used here.
    #[error(
        "persona {0} is retired or does not live behind this proxy; its cookies are not loaded"
    )]
    PersonaGone(PersonaId),
    /// The persona is not in the store.
    #[error("persona {0} is not known")]
    UnknownPersona(PersonaId),
    /// The store failed.
    #[error("cookie store: {0}")]
    Store(#[from] StoreError),
}

/// Whose jar it is: the proxy the cookies were earned behind, and the
/// persona that earned them (spec §6.4). Until a persona is named the
/// proxy stands for it; with one, a jar is only ever that persona's, so a
/// persona generated behind the same address never sends its predecessor's
/// cookies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JarOwner {
    /// The proxy the client leaves through.
    pub proxy: ProxyId,
    /// The persona the client is.
    pub persona: Option<PersonaId>,
}

impl JarOwner {
    /// The jar behind a proxy that no persona owns.
    pub const fn proxy(proxy: ProxyId) -> Self {
        Self {
            proxy,
            persona: None,
        }
    }

    /// The jar of a persona behind its proxy.
    pub const fn persona(proxy: ProxyId, persona: PersonaId) -> Self {
        Self {
            proxy,
            persona: Some(persona),
        }
    }
}

/// A jar as it is kept: its cookies, oldest first, and what of them the
/// browser has not been given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredJar {
    /// The cookies.
    pub cookies: Vec<HttpCookie>,
    /// What the http path changed since the browser's cookies were last
    /// read.
    pub changes: Vec<CookieChange>,
}

/// Where jars are kept between clients and across restarts.
#[async_trait]
pub trait CookieBackend: Send + Sync + fmt::Debug {
    /// The stored jar of `owner`.
    ///
    /// # Errors
    ///
    /// Fails when the jar must not or cannot be loaded.
    async fn load(&self, owner: JarOwner) -> Result<StoredJar, CookieBackendError>;

    /// Replaces the stored jar of `owner`.
    ///
    /// # Errors
    ///
    /// Fails when the jar cannot be saved.
    async fn save(&self, owner: JarOwner, jar: &StoredJar) -> Result<(), CookieBackendError>;
}

/// Jars kept in memory: for probes, tests and tools that must leave no
/// trace.
#[derive(Debug, Default)]
pub struct MemoryCookies {
    jars: Mutex<HashMap<JarOwner, StoredJar>>,
}

impl MemoryCookies {
    /// No jars.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CookieBackend for MemoryCookies {
    async fn load(&self, owner: JarOwner) -> Result<StoredJar, CookieBackendError> {
        Ok(self
            .jars
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&owner)
            .cloned()
            .unwrap_or_default())
    }

    async fn save(&self, owner: JarOwner, jar: &StoredJar) -> Result<(), CookieBackendError> {
        self.jars
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(owner, jar.clone());
        Ok(())
    }
}

/// Jars kept in Postgres, in `http_cookies` and `http_cookie_changes`.
#[derive(Debug, Clone)]
pub struct StoreCookies {
    store: Store,
}

impl StoreCookies {
    /// Jars in this store.
    pub const fn new(store: Store) -> Self {
        Self { store }
    }

    /// A jar is used only while its proxy belongs to the pool and its
    /// persona, when it has one, lives behind that proxy.
    async fn live(&self, owner: JarOwner) -> Result<(), CookieBackendError> {
        match self.store.proxies().get(owner.proxy).await? {
            None => return Err(CookieBackendError::UnknownProxy(owner.proxy)),
            Some(found) if !found.state.is_live() => {
                return Err(CookieBackendError::ProxyRetired(owner.proxy));
            }
            Some(_) => {}
        }
        let Some(persona) = owner.persona else {
            return Ok(());
        };
        match self.store.personas().get(persona).await? {
            None => Err(CookieBackendError::UnknownPersona(persona)),
            Some(found) if !found.is_live() || found.proxy_id != owner.proxy => {
                Err(CookieBackendError::PersonaGone(persona))
            }
            Some(_) => Ok(()),
        }
    }
}

#[async_trait]
impl CookieBackend for StoreCookies {
    async fn load(&self, owner: JarOwner) -> Result<StoredJar, CookieBackendError> {
        self.live(owner).await?;
        let jars = self.store.http_cookies();
        // The changes first: a jar another process saves in between is then
        // newer than they are, and what it no longer holds is gone indeed.
        let changes = jars.changes(owner.proxy, owner.persona).await?;
        let cookies = jars.list(owner.proxy, owner.persona).await?;
        Ok(StoredJar { cookies, changes })
    }

    async fn save(&self, owner: JarOwner, jar: &StoredJar) -> Result<(), CookieBackendError> {
        // A proxy or a persona retired while a request was in flight keeps
        // nothing.
        self.live(owner).await?;
        Ok(self
            .store
            .http_cookies()
            .replace_with_changes(owner.proxy, owner.persona, &jar.cookies, &jar.changes)
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration as StdDuration;

    use http::{HeaderValue, Uri, Version};
    use jiff::{SignedDuration, Timestamp};
    use kage_core::domain::{CookieSameSite, HeldCookie, HttpCookie, OfferedCookie};
    use kage_core::ids::{PersonaId, ProxyId};
    use url::Url;
    use wreq::cookie::{CookieStore, Cookies};

    use super::{
        CookieBackend, CookieContext, CookieJar, HopCookies, JarOwner, Listing,
        MAX_COOKIES_PER_SITE, MemoryCookies, SetCookieVerdict, StoredJar, default_path,
        domain_matches, parse_http_date, parse_set_cookie, path_matches,
    };
    use crate::profile::Family;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn now() -> Timestamp {
        "2026-10-09T12:00:00Z".parse::<Timestamp>().unwrap()
    }

    const CROSS_SITE_LINK: CookieContext = CookieContext {
        same_site: false,
        top_level_navigation: true,
        safe_method: true,
    };
    const CROSS_SITE_POST: CookieContext = CookieContext {
        same_site: false,
        top_level_navigation: true,
        safe_method: false,
    };
    const CROSS_SITE_SUBRESOURCE: CookieContext = CookieContext {
        same_site: false,
        top_level_navigation: false,
        safe_method: true,
    };

    fn names(jar: &CookieJar, target: &str, context: CookieContext) -> Vec<String> {
        jar.matching(&url(target), context, now())
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    fn stored(jar: &CookieJar, from: &str, header: &str) -> SetCookieVerdict {
        jar.store(&url(from), header, now())
    }

    fn read(header: &str) -> Result<super::ParsedSetCookie, &'static str> {
        parse_set_cookie(header.as_bytes(), None)
    }

    #[test]
    fn a_set_cookie_header_is_read_with_all_its_attributes() {
        let parsed = read(
            "sid = abc123 ; Domain=.Example.ORG; Path=/shop; Max-Age=3600; \
             Expires=Wed, 21 Oct 2026 07:28:00 GMT; Secure; HttpOnly; SameSite=Lax; Unknown=1",
        )
        .unwrap();

        assert_eq!(parsed.name, "sid");
        assert_eq!(parsed.value, "abc123");
        assert_eq!(parsed.domain.as_deref(), Some("example.org"));
        assert_eq!(parsed.path.as_deref(), Some("/shop"));
        assert_eq!(parsed.max_age, Some(3600));
        assert_eq!(
            parsed.expires,
            Some("2026-10-21T07:28:00Z".parse::<Timestamp>().unwrap())
        );
        assert!(parsed.secure && parsed.http_only);
        assert_eq!(parsed.same_site, Some(CookieSameSite::Lax));

        // A value may hold `=`; the last attribute wins; odd values are
        // ignored, not fatal.
        let parsed = read(
            "token=a=b==; path=relative; Path=/a; path=/b; max-age=soon; samesite=whatever; \
             domain=; secure=yes",
        )
        .unwrap();
        assert_eq!(parsed.value, "a=b==");
        assert_eq!(parsed.path.as_deref(), Some("/b"));
        assert_eq!(parsed.max_age, None);
        assert_eq!(parsed.same_site, None);
        assert_eq!(parsed.domain, None);
        assert!(parsed.secure);

        assert_eq!(read("flag").unwrap().name, "");
        assert_eq!(read("flag").unwrap().value, "flag");
        assert_eq!(read("a=1; Max-Age=-5").unwrap().max_age, Some(-5));
        assert_eq!(
            read("a=1; Max-Age=99999999999999999999999")
                .unwrap()
                .max_age,
            Some(i64::MAX)
        );
        // Around an attribute's name and value spaces and tabs count for
        // nothing, and no other space is one.
        for space in [" ", "\t", "\u{a0}", "\u{2003}", "\u{3000}"] {
            let skipped = space.is_ascii();
            for header in [
                "a=1; Max-Age=0_",
                "a=1; Max-Age=_0",
                "a=1; _Max-Age=0",
                "a=1; Max-Age_=0",
            ] {
                let parsed = read(&header.replace('_', space)).unwrap();
                assert_eq!(parsed.max_age, skipped.then_some(0), "{header} {space:?}");
            }
            let parsed = read(&"a=1; Secure_; _HttpOnly; Path=_/b".replace('_', space)).unwrap();
            assert_eq!((parsed.secure, parsed.http_only), (skipped, skipped));
            assert_eq!(parsed.path.as_deref(), skipped.then_some("/b"));
            let parsed = read(&"a=1; Domain=example.org_; Path=/b_".replace('_', space)).unwrap();
            let end = if skipped { "" } else { space };
            assert_eq!(parsed.domain, Some(format!("example.org{end}")));
            assert_eq!(parsed.path, Some(format!("/b{end}")));
            // A date is read past what is none of it.
            let date = "a=1; Expires=_Wed, 21 Oct 2026 07:28:00 GMT_".replace('_', space);
            assert!(read(&date).unwrap().expires.is_some());
        }
        assert!(read("").is_err());
        assert!(read("=; Path=/").is_err());
        assert!(read("a=b\u{1}c").is_err());
        assert!(read(&format!("a={}", "x".repeat(4096))).is_err());
        assert!(read(&format!("a={}", "x".repeat(4095))).is_ok());
        // An attribute value that is too long is skipped, the cookie is kept.
        let long = read(&format!("a=1; Path=/{}", "p".repeat(1024))).unwrap();
        assert_eq!(long.path, None);
    }

    #[test]
    fn cookie_dates_are_read_leniently() {
        let expected = "2026-10-21T07:28:00Z".parse::<Timestamp>().unwrap();
        for text in [
            "Wed, 21 Oct 2026 07:28:00 GMT",
            "Wed, 21-Oct-2026 07:28:00 GMT",
            "Wednesday, 21-Oct-26 07:28:00 GMT",
            "Wed Oct 21 07:28:00 2026",
            "21 October 2026 07:28:00",
            "07:28:00 21 oct 2026",
        ] {
            assert_eq!(parse_http_date(text), Some(expected), "{text}");
        }
        assert_eq!(
            parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"),
            Some("1970-01-01T00:00:00Z".parse::<Timestamp>().unwrap())
        );
        assert_eq!(
            parse_http_date("Tue, 19 Jan 38 03:14:07 GMT"),
            Some("2038-01-19T03:14:07Z".parse::<Timestamp>().unwrap())
        );
        assert_eq!(
            parse_http_date("Thu, 01 Jan 1600 00:00:00 GMT"),
            Some("1600-01-01T00:00:00Z".parse::<Timestamp>().unwrap())
        );
        // "Never": past the last moment a timestamp has, and still a date.
        for never in [
            "Fri, 31 Dec 9999 23:59:59 GMT",
            "Fri, 31-Dec-9999 00:00:00 GMT",
        ] {
            assert_eq!(parse_http_date(never), Some(Timestamp::MAX), "{never}");
        }
        for text in [
            "",
            "tomorrow",
            "Wed, 21 Oct 2026",
            "Wed, 32 Oct 2026 07:28:00 GMT",
            "Wed, 21 Foo 2026 07:28:00 GMT",
            "Wed, 21 Oct 2026 25:28:00 GMT",
            "30 Feb 2026 07:28:00",
        ] {
            assert_eq!(parse_http_date(text), None, "{text}");
        }
    }

    #[test]
    fn domain_and_path_matching_follow_the_rfc() {
        assert!(domain_matches("example.org", "example.org"));
        assert!(domain_matches("www.example.org", "example.org"));
        assert!(domain_matches("a.b.example.org", "example.org"));
        assert!(!domain_matches("badexample.org", "example.org"));
        assert!(!domain_matches("example.org", "www.example.org"));
        assert!(!domain_matches("203.0.113.9", "0.113.9"));
        assert!(domain_matches("203.0.113.9", "203.0.113.9"));

        assert_eq!(default_path("/"), "/");
        assert_eq!(default_path("/index.html"), "/");
        assert_eq!(default_path("/shop/item"), "/shop");
        assert_eq!(default_path("/shop/item/"), "/shop/item");
        assert_eq!(default_path(""), "/");

        assert!(path_matches("/shop", "/shop"));
        assert!(path_matches("/shop/item", "/shop"));
        assert!(path_matches("/shop/item", "/shop/"));
        assert!(path_matches("/anything", "/"));
        assert!(!path_matches("/shopping", "/shop"));
        assert!(!path_matches("/", "/shop"));
    }

    #[test]
    fn host_only_and_domain_cookies_reach_the_right_hosts() {
        let jar = CookieJar::new();
        assert_eq!(
            stored(&jar, "https://www.example.org/", "host=1"),
            SetCookieVerdict::Stored
        );
        assert_eq!(
            stored(
                &jar,
                "https://www.example.org/",
                "site=1; Domain=example.org"
            ),
            SetCookieVerdict::Stored
        );

        assert_eq!(
            names(&jar, "https://www.example.org/", CookieContext::DIRECT),
            ["host", "site"]
        );
        assert_eq!(
            names(&jar, "https://api.example.org/", CookieContext::DIRECT),
            ["site"]
        );
        assert_eq!(
            names(&jar, "https://example.org/", CookieContext::DIRECT),
            ["site"]
        );
        assert_eq!(
            names(&jar, "https://example.com/", CookieContext::DIRECT),
            Vec::<String>::new()
        );
        assert_eq!(
            names(&jar, "https://notexample.org/", CookieContext::DIRECT),
            Vec::<String>::new()
        );
        assert_eq!(jar.len(), 2);
        assert!(!jar.is_empty());
        assert_eq!(format!("{jar:?}"), "CookieJar { cookies: 2 }");
    }

    #[test]
    fn a_cookie_for_another_site_or_a_public_suffix_is_refused() {
        let jar = CookieJar::new();

        for (from, header) in [
            ("https://www.example.org/", "a=1; Domain=example.com"),
            ("https://www.example.org/", "a=1; Domain=other.example.org"),
            ("https://www.example.co.uk/", "a=1; Domain=co.uk"),
            ("https://www.example.org/", "a=1; Domain=org"),
            ("https://alice.github.io/", "a=1; Domain=github.io"),
            ("https://203.0.113.9/", "a=1; Domain=113.9"),
        ] {
            assert!(
                matches!(stored(&jar, from, header), SetCookieVerdict::Rejected(_)),
                "{from} {header}"
            );
        }
        assert!(jar.is_empty());

        // A public suffix that is the host itself gets a host-only cookie.
        assert_eq!(
            stored(&jar, "https://github.io/", "a=1; Domain=github.io"),
            SetCookieVerdict::Stored
        );
        assert_eq!(
            names(&jar, "https://github.io/", CookieContext::DIRECT),
            ["a"]
        );
        assert_eq!(
            names(&jar, "https://alice.github.io/", CookieContext::DIRECT),
            Vec::<String>::new()
        );
        // The same for an address.
        assert_eq!(
            stored(&jar, "https://203.0.113.9/", "b=1; Domain=203.0.113.9"),
            SetCookieVerdict::Stored
        );
    }

    #[test]
    fn secure_cookies_and_prefixes_need_a_secure_origin() {
        let jar = CookieJar::new();

        for header in [
            "a=1; Secure",
            "__Secure-a=1; Secure",
            "__Secure-a=1",
            "__Host-a=1; Secure; Path=/",
            "__Http-a=1; Secure; HttpOnly",
        ] {
            assert!(
                matches!(
                    stored(&jar, "http://www.example.org/", header),
                    SetCookieVerdict::Rejected(_)
                ),
                "{header}"
            );
        }
        for header in [
            "__Secure-a=1",
            "__Host-a=1; Secure",
            "__Host-a=1; Secure; Path=/; Domain=example.org",
            "__host-b=1; Path=/",
            "__Http-a=1; Secure",
            "__HTTP-a=1; HttpOnly",
            "__Host-Http-a=1; Secure; Path=/",
            "__host-http-a=1; HttpOnly; Path=/",
            "__Host-Http-a=1; Secure; HttpOnly",
            "__Host-Http-a=1; Secure; HttpOnly; Path=/; Domain=example.org",
            "c=1; SameSite=None",
        ] {
            assert!(
                matches!(
                    stored(&jar, "https://www.example.org/dir/page", header),
                    SetCookieVerdict::Rejected(_)
                ),
                "{header}"
            );
        }
        assert!(jar.is_empty());

        for header in [
            "__Secure-a=1; Secure",
            "__Host-b=1; Secure; Path=/",
            "c=1; SameSite=None; Secure",
            "__Http-d=1; Secure; HttpOnly; Domain=example.org",
            "__Host-Http-e=1; Secure; HttpOnly; Path=/",
            "__Httpf=1; Secure",
        ] {
            assert_eq!(
                stored(&jar, "https://www.example.org/dir/page", header),
                SetCookieVerdict::Stored,
                "{header}"
            );
        }
        // A secure cookie is never sent over plain http.
        assert_eq!(
            names(
                &jar,
                "http://www.example.org/dir/other",
                CookieContext::DIRECT
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            names(
                &jar,
                "https://www.example.org/dir/other",
                CookieContext::DIRECT
            ),
            [
                "__Secure-a",
                "c",
                "__Http-d",
                "__Httpf",
                "__Host-b",
                "__Host-Http-e"
            ]
        );
        // Without a Path attribute a cookie belongs to the directory it was
        // set from.
        assert_eq!(
            names(&jar, "https://www.example.org/", CookieContext::DIRECT),
            ["__Host-b", "__Host-Http-e"]
        );
        // This machine counts as secure, as it does in a browser.
        assert_eq!(
            stored(&jar, "http://127.0.0.1:8080/", "local=1; Secure"),
            SetCookieVerdict::Stored
        );
    }

    #[test]
    fn an_insecure_origin_cannot_replace_a_secure_cookie() {
        let jar = CookieJar::new();
        assert_eq!(
            stored(
                &jar,
                "https://www.example.org/",
                "sid=secure; Secure; Domain=example.org"
            ),
            SetCookieVerdict::Stored
        );

        assert!(matches!(
            stored(
                &jar,
                "http://www.example.org/",
                "sid=evil; Domain=example.org"
            ),
            SetCookieVerdict::Rejected(_)
        ));
        assert!(matches!(
            stored(&jar, "http://www.example.org/", "sid=evil"),
            SetCookieVerdict::Rejected(_)
        ));
        // Another name is fine.
        assert_eq!(
            stored(&jar, "http://www.example.org/", "other=1"),
            SetCookieVerdict::Stored
        );
        assert_eq!(
            jar.matching(
                &url("https://www.example.org/"),
                CookieContext::DIRECT,
                now()
            ),
            [
                ("sid".to_owned(), "secure".to_owned()),
                ("other".to_owned(), "1".to_owned())
            ]
        );
    }

    #[test]
    fn same_site_decides_what_a_request_from_another_site_carries() {
        let jar = CookieJar::new();
        for header in [
            "strict=1; SameSite=Strict",
            "lax=1; SameSite=Lax",
            "unset=1",
            "none=1; SameSite=None; Secure",
        ] {
            assert_eq!(
                stored(&jar, "https://www.example.org/", header),
                SetCookieVerdict::Stored
            );
        }
        let target = "https://www.example.org/";

        // From the site itself, or typed by the user: everything.
        assert_eq!(
            names(&jar, target, CookieContext::DIRECT),
            ["strict", "lax", "unset", "none"]
        );
        // A link on another site: not the strict one.
        assert_eq!(
            names(&jar, target, CROSS_SITE_LINK),
            ["lax", "unset", "none"]
        );
        // A form on another site, or a subresource: only SameSite=None.
        assert_eq!(names(&jar, target, CROSS_SITE_POST), ["none"]);
        assert_eq!(names(&jar, target, CROSS_SITE_SUBRESOURCE), ["none"]);
    }

    #[test]
    fn cookies_are_sent_longest_path_first_then_oldest_first() {
        let jar = CookieJar::new();
        let base = now();
        let from = url("https://www.example.org/shop/cart/view");
        for (offset, header) in [
            (0, "root_old=1; Path=/"),
            (1, "deep=1; Path=/shop/cart"),
            (2, "mid=1; Path=/shop"),
            (3, "root_new=1; Path=/"),
            (4, "default=1"),
        ] {
            assert_eq!(
                jar.store(&from, header, base + SignedDuration::from_secs(offset)),
                SetCookieVerdict::Stored
            );
        }

        assert_eq!(
            names(
                &jar,
                "https://www.example.org/shop/cart/view",
                CookieContext::DIRECT
            ),
            ["deep", "default", "mid", "root_old", "root_new"]
        );
        assert_eq!(
            names(
                &jar,
                "https://www.example.org/shop/other",
                CookieContext::DIRECT
            ),
            ["mid", "root_old", "root_new"]
        );
        assert_eq!(
            names(&jar, "https://www.example.org/", CookieContext::DIRECT),
            ["root_old", "root_new"]
        );

        // Replacing a cookie keeps its age, and so its place.
        assert_eq!(
            jar.store(
                &from,
                "root_old=2; Path=/",
                base + SignedDuration::from_secs(60)
            ),
            SetCookieVerdict::Stored
        );
        assert_eq!(
            jar.matching(
                &url("https://www.example.org/"),
                CookieContext::DIRECT,
                now()
            ),
            [
                ("root_old".to_owned(), "2".to_owned()),
                ("root_new".to_owned(), "1".to_owned())
            ]
        );
    }

    #[test]
    fn expiry_follows_max_age_then_expires_and_is_capped() {
        let jar = CookieJar::new();
        let from = url("https://www.example.org/");

        jar.store(&from, "short=1; Max-Age=60", now());
        jar.store(
            &from,
            "both=1; Max-Age=120; Expires=Wed, 21 Oct 2099 07:28:00 GMT",
            now(),
        );
        jar.store(
            &from,
            "dated=1; Expires=Sat, 10 Oct 2026 12:00:00 GMT",
            now(),
        );
        jar.store(&from, "forever=1; Max-Age=99999999999", now());
        jar.store(&from, "far=1; Expires=Wed, 21 Oct 2099 07:28:00 GMT", now());
        jar.store(&from, "session=1", now());

        let by_name = |name: &str| {
            jar.snapshot(now())
                .into_iter()
                .find(|cookie| cookie.name == name)
                .unwrap()
        };
        assert_eq!(
            by_name("short").expires_at,
            Some(now() + SignedDuration::from_secs(60))
        );
        assert_eq!(
            by_name("both").expires_at,
            Some(now() + SignedDuration::from_secs(120))
        );
        assert_eq!(
            by_name("dated").expires_at,
            Some(now() + SignedDuration::from_hours(24))
        );
        assert_eq!(
            by_name("forever").expires_at,
            Some(now() + SignedDuration::from_hours(400 * 24))
        );
        assert_eq!(
            by_name("far").expires_at,
            Some(now() + SignedDuration::from_hours(400 * 24))
        );
        assert_eq!(by_name("session").expires_at, None);
        assert!(by_name("session").is_session());

        // Time passes: the short one is neither sent nor saved.
        let later = now() + SignedDuration::from_secs(90);
        let sent: Vec<String> = jar
            .matching(&from, CookieContext::DIRECT, later)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(sent, ["both", "dated", "forever", "far", "session"]);
        assert_eq!(jar.snapshot(later).len(), 5);
    }

    #[test]
    fn an_expired_set_cookie_deletes_the_cookie() {
        let jar = CookieJar::new();
        stored(&jar, "https://www.example.org/", "sid=1; Path=/");
        stored(&jar, "https://www.example.org/", "keep=1; Path=/");
        assert!(jar.take_dirty());
        assert!(!jar.take_dirty());

        assert_eq!(
            stored(&jar, "https://www.example.org/", "sid=; Path=/; Max-Age=0"),
            SetCookieVerdict::Removed
        );
        assert!(jar.take_dirty());
        assert_eq!(
            names(&jar, "https://www.example.org/", CookieContext::DIRECT),
            ["keep"]
        );

        // Deleting what is not there changes nothing.
        assert_eq!(
            stored(
                &jar,
                "https://www.example.org/",
                "ghost=; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
            ),
            SetCookieVerdict::Removed
        );
        assert!(!jar.take_dirty());
        // Another path is another cookie.
        assert_eq!(
            stored(
                &jar,
                "https://www.example.org/",
                "keep=; Path=/other; Max-Age=0"
            ),
            SetCookieVerdict::Removed
        );
        assert_eq!(jar.len(), 1);
    }

    #[test]
    fn a_site_cannot_fill_the_jar() {
        let jar = CookieJar::new();
        let base = now();
        for index in 0..MAX_COOKIES_PER_SITE + 20 {
            let host = if index % 2 == 0 { "a" } else { "b" };
            jar.store(
                &url(&format!("https://{host}.example.org/")),
                &format!("c{index}=1"),
                base + SignedDuration::from_secs(i64::try_from(index).unwrap()),
            );
        }
        jar.store(&url("https://other.example.net/"), "kept=1", base);

        assert_eq!(jar.len(), MAX_COOKIES_PER_SITE + 1);
        let snapshot = jar.snapshot(base + SignedDuration::from_hours(1));
        // The least recently used of that site went; the other site's stayed.
        assert!(!snapshot.iter().any(|cookie| cookie.name == "c0"));
        assert!(!snapshot.iter().any(|cookie| cookie.name == "c19"));
        assert!(snapshot.iter().any(|cookie| cookie.name == "c20"));
        assert!(snapshot.iter().any(|cookie| cookie.name == "kept"));
    }

    fn cookie(name: &str, expires_at: Option<Timestamp>, used: Timestamp) -> HttpCookie {
        HttpCookie {
            domain: "www.example.org".to_owned(),
            host_only: true,
            path: "/".to_owned(),
            name: name.to_owned(),
            value: "1".to_owned(),
            secure: false,
            http_only: false,
            same_site: None,
            expires_at,
            created_at: used - SignedDuration::from_hours(24),
            last_used_at: used,
        }
    }

    #[test]
    fn a_loaded_jar_drops_what_expired_and_ends_the_session_after_long_idleness() {
        let idle = StdDuration::from_hours(12);
        let recently = now() - SignedDuration::from_hours(2);
        let cookies = vec![
            cookie("session", None, recently),
            cookie(
                "lasting",
                Some(now() + SignedDuration::from_hours(30 * 24)),
                recently,
            ),
            cookie(
                "expired",
                Some(now() - SignedDuration::from_mins(1)),
                recently,
            ),
        ];

        // Used two hours ago: the session goes on.
        let jar = CookieJar::from_stored(cookies.clone(), Vec::new(), now(), idle);
        assert_eq!(
            names(&jar, "http://www.example.org/", CookieContext::DIRECT),
            ["session", "lasting"]
        );
        // The expired cookie has to go from the store too.
        assert!(jar.take_dirty());

        // Nothing used for thirteen hours: the browser was closed.
        let later = now() + SignedDuration::from_hours(11);
        let jar = CookieJar::from_stored(cookies.clone(), Vec::new(), later, idle);
        assert_eq!(
            jar.matching(
                &url("http://www.example.org/"),
                CookieContext::DIRECT,
                later
            )
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
            ["lasting"]
        );

        // One recently used cookie keeps the whole session alive.
        let mut mixed = cookies;
        mixed.push(cookie(
            "fresh",
            Some(later + SignedDuration::from_hours(24)),
            later - SignedDuration::from_hours(1),
        ));
        let jar = CookieJar::from_stored(mixed, Vec::new(), later, idle);
        assert_eq!(jar.len(), 3);

        // Nothing to drop: nothing to write.
        let clean =
            CookieJar::from_stored(vec![cookie("a", None, recently)], Vec::new(), now(), idle);
        assert!(!clean.take_dirty());
        assert!(CookieJar::from_stored(Vec::new(), Vec::new(), now(), idle).is_empty());
    }

    #[test]
    fn reading_cookies_rewrites_the_jar_only_now_and_then() {
        let jar = CookieJar::new();
        let target = url("https://www.example.org/");
        jar.store(&target, "sid=1", now());
        assert!(jar.take_dirty());

        jar.matching(
            &target,
            CookieContext::DIRECT,
            now() + SignedDuration::from_secs(30),
        );
        assert!(!jar.take_dirty());
        jar.matching(
            &target,
            CookieContext::DIRECT,
            now() + SignedDuration::from_mins(6),
        );
        assert!(jar.take_dirty());
        assert_eq!(
            jar.snapshot(now())[0].last_used_at,
            now() + SignedDuration::from_mins(6)
        );
        jar.mark_dirty();
        assert!(jar.take_dirty());
    }

    /// The jar after the browser's cookies were read: `names`, for a day.
    fn read_from_the_browser(names: &[&str]) -> CookieJar {
        let jar = CookieJar::new();
        let holds: Vec<HttpCookie> = names
            .iter()
            .map(|name| cookie(name, Some(now() + SignedDuration::from_hours(24)), now()))
            .collect();
        jar.absorb(|_| true, listing(&holds), &[], now());
        assert_eq!(jar.changes(), []);
        jar
    }

    /// What a Firefox holds that sent the host nothing yet.
    fn listing(cookies: &[HttpCookie]) -> Listing<'_> {
        Listing {
            family: Family::Firefox,
            cookies,
            in_order: false,
            sets_anew: true,
        }
    }

    fn unseen(jar: &CookieJar) -> Vec<(String, bool, Option<String>)> {
        jar.unseen(|_| true, now())
            .into_iter()
            .map(|unseen| {
                (
                    unseen.cookie.name.clone(),
                    unseen.cookie.is_expired(now()),
                    unseen.held.map(|held| held.value),
                )
            })
            .collect()
    }

    #[test]
    fn what_a_response_changes_is_kept_with_what_the_browser_held() {
        let jar = read_from_the_browser(&["kept", "renewed", "deleted"]);
        let site = url("https://www.example.org/");
        for header in [
            "renewed=2",
            "renewed=3",
            "deleted=; Max-Age=0",
            "new=1",
            "brief=1",
            "brief=; Max-Age=0",
            "unknown=; Max-Age=0",
        ] {
            jar.store(&site, header, now());
        }
        // The first value the browser held, whatever came after; nothing
        // of a cookie it never held and is not to get.
        assert_eq!(
            unseen(&jar),
            [
                ("renewed".to_owned(), false, Some("1".to_owned())),
                ("deleted".to_owned(), true, Some("1".to_owned())),
                ("new".to_owned(), false, None),
            ]
        );
        // Sending a cookie changes none.
        let quiet = read_from_the_browser(&["kept"]);
        quiet.matching(
            &site,
            CookieContext::DIRECT,
            now() + SignedDuration::from_hours(1),
        );
        assert_eq!(quiet.changes(), []);

        // A cookie deleted and set again is one change, and is sent last,
        // as a new one is.
        jar.store(&site, "deleted=back", now());
        assert_eq!(
            names(&jar, "https://www.example.org/", CookieContext::DIRECT),
            ["kept", "renewed", "new", "deleted"]
        );
        assert_eq!(
            unseen(&jar)[1],
            ("deleted".to_owned(), false, Some("1".to_owned()))
        );

        // What was handed over is over, but for what changed meanwhile:
        // that is held against what the browser was given.
        let given: Vec<HttpCookie> = jar
            .unseen(|_| true, now())
            .into_iter()
            .map(|unseen| unseen.cookie)
            .collect();
        jar.store(&site, "new=2", now());
        jar.handed_over(&given, now());
        assert_eq!(
            unseen(&jar),
            [("new".to_owned(), false, Some("1".to_owned()))]
        );
        // The same where a deletion was handed over and the cookie is back.
        jar.store(&site, "new=; Max-Age=0", now());
        let given = [jar.changes()[0].deletion(now())];
        jar.store(&site, "new=3", now());
        jar.handed_over(&given, now());
        assert_eq!(unseen(&jar), [("new".to_owned(), false, None)]);

        // Offered is kept with the change, and over with the answer.
        let given = [jar.unseen(|_| true, now())[0].cookie.clone()];
        jar.offered(&given, &[], now());
        let offered = || jar.stored(now()).changes[0].offered.clone();
        assert_eq!(
            offered(),
            Some(OfferedCookie::Cookie {
                state: HeldCookie::of(&given[0]),
                secure: given[0].secure,
            })
        );
        jar.not_sent(&given);
        assert_eq!(offered(), None);
        jar.offered(&given, &[], now());
        jar.handed_over(&given, now());
        assert_eq!(jar.changes(), []);
    }

    /// Cookies that came and went at level 1 alone leave nothing behind, and
    /// the changes have the jar's own limit.
    #[test]
    fn changes_do_not_pile_up() {
        let site = url("https://www.example.org/");
        let jar = CookieJar::new();
        for index in 0..50 {
            let at = now() + SignedDuration::from_mins(index);
            jar.store(&site, &format!("state{index}=1; Max-Age=30"), at);
        }
        assert_eq!(jar.changes().len(), 1);
        let later = now() + SignedDuration::from_hours(24);
        assert_eq!(jar.unseen(|_| true, later), []);
        let stored = jar.stored(now() + SignedDuration::from_mins(49));
        assert_eq!((stored.cookies.len(), stored.changes.len()), (1, 1));
        let idle = StdDuration::from_hours(12);
        let read = CookieJar::from_stored(stored.cookies, stored.changes, later, idle);
        assert_eq!(read.changes(), []);

        let mut state = super::State::default();
        for index in 0..=super::MAX_COOKIES {
            state.note_change(&cookie(&format!("c{index}"), None, now()), now());
        }
        assert_eq!(state.changes.len(), super::MAX_COOKIES);
        assert_eq!(state.changes[0].name, "c1");
    }

    /// A deletion is of one cookie: the same name for another path, or for
    /// the domain in place of the host, is another cookie.
    #[test]
    fn a_deletion_takes_the_one_cookie_the_site_ended() {
        let jar = CookieJar::new();
        let own = cookie("sid", Some(now() + SignedDuration::from_hours(24)), now());
        let deeper = HttpCookie {
            path: "/account".to_owned(),
            ..own.clone()
        };
        let wide = HttpCookie {
            host_only: false,
            ..own.clone()
        };
        let holds = [own.clone(), deeper.clone(), wide.clone()];
        jar.absorb(|_| true, listing(&holds), &[], now());
        let page = url("https://www.example.org/account/a");
        jar.store(&page, "sid=; Path=/; Max-Age=0", now());
        let given: Vec<HttpCookie> = jar
            .unseen(|_| true, now())
            .into_iter()
            .map(|unseen| unseen.cookie)
            .collect();
        assert_eq!(given.len(), 1);
        assert!(given[0].same_as(&own));
        assert!(given[0].is_expired(now()));
        assert_eq!(jar.len(), 2);

        // Ended and set again by one response: it is there.
        jar.store(&page, "sid=2; Path=/", now());
        let again = jar.unseen(|_| true, now());
        assert_eq!(again.len(), 1);
        assert!(!again[0].cookie.is_expired(now()));
        assert_eq!(again[0].cookie.value, "2");
    }

    /// A browser's driver writes outside the browser's partitions only, and
    /// lists the cookies inside them unmarked.
    #[test]
    fn a_partitioned_cookie_is_the_jars_own_and_one_listed_twice_is_nobodys() {
        let site = url("https://www.example.org/");
        let jar = read_from_the_browser(&["chips", "ended", "mixed"]);
        jar.store(&site, "chips=2; Secure; Partitioned", now());
        jar.store(&site, "ended=; Max-Age=0; Secure; partitioned", now());
        jar.store(&site, "fresh=1; Secure; Partitioned", now());
        jar.store(&site, "mixed=2; Secure", now());
        jar.store(&site, "mixed=3; Secure; Partitioned", now());
        assert_eq!(unseen(&jar), []);
        assert_eq!(
            names(&jar, "https://www.example.org/", CookieContext::DIRECT),
            ["chips", "mixed", "fresh"]
        );

        let held = |name: &str, value: &str| HttpCookie {
            value: value.to_owned(),
            ..cookie(name, None, now())
        };
        let jar = read_from_the_browser(&["known", "unknown"]);
        jar.absorb(
            |_| true,
            listing(&[
                held("known", "frame"),
                held("known", "1"),
                held("unknown", "2"),
                held("unknown", "frame"),
                held("new", "a"),
                held("new", "b"),
            ]),
            &[],
            now(),
        );
        assert_eq!(
            jar.matching(&site, CookieContext::DIRECT, now()),
            [("known".to_owned(), "1".to_owned())]
        );
    }

    #[test]
    fn a_cookie_that_ran_out_is_a_deletion_and_one_that_was_dropped_is_none() {
        let site = url("https://www.example.org/");
        let idle = StdDuration::from_hours(12);
        let jar = read_from_the_browser(&["short", "session"]);
        jar.store(&site, "short=2; Max-Age=60", now());
        jar.store(&site, "session=2", now());
        let later = now() + SignedDuration::from_hours(1);

        // Read back within the session, the short one gone: a deletion.
        let read = |at| CookieJar::from_stored(jar.snapshot(at), jar.changes(), at, idle);
        let revived = read(later);
        let gone: Vec<bool> = revived
            .unseen(|_| true, later)
            .iter()
            .map(|unseen| unseen.cookie.is_expired(later))
            .collect();
        assert_eq!(gone, [true, false]);
        // The session over: nobody deleted its cookie.
        let next_day = read(now() + SignedDuration::from_hours(20));
        assert_eq!(
            next_day
                .changes()
                .into_iter()
                .map(|change| change.name)
                .collect::<Vec<_>>(),
            ["short"]
        );

        // One pushed out by the limit is nobody's deletion either.
        let full = read_from_the_browser(&["first"]);
        full.store(&site, "first=2", now() - SignedDuration::from_hours(1));
        for index in 0..MAX_COOKIES_PER_SITE {
            full.store(&site, &format!("c{index}=1"), now());
        }
        assert_eq!(full.len(), MAX_COOKIES_PER_SITE);
        assert_eq!(full.changes().len(), MAX_COOKIES_PER_SITE);
        assert!(full.changes().iter().all(|change| change.name != "first"));
    }

    #[test]
    fn the_browsers_cookies_replace_the_jars_and_keep_their_places() {
        let jar = read_from_the_browser(&["a", "b", "c"]);
        let site = url("https://www.example.org/");
        let elsewhere = url("https://other.example.net/");
        jar.store(&site, "b=http", now());
        jar.store(&site, "c=http", now());
        jar.store(&elsewhere, "other=1", now());
        let newer: Vec<HttpCookie> = jar
            .unseen(|cookie| cookie.name == "c", now())
            .into_iter()
            .map(|unseen| unseen.cookie)
            .collect();

        // The browser lost `a`, holds a `b` of its own and got a `d`; `c`
        // is the http path's to give.
        let mut holds: Vec<HttpCookie> = ["d", "c", "b"]
            .iter()
            .map(|name| cookie(name, None, now() + SignedDuration::from_hours(1)))
            .collect();
        holds[2].value = "browser".to_owned();
        assert!(jar.take_dirty());
        jar.absorb(
            |cookie| cookie.domain == "www.example.org",
            listing(&holds),
            &newer,
            now(),
        );
        assert!(jar.take_dirty());

        assert_eq!(
            jar.matching(&site, CookieContext::DIRECT, now()),
            [("b", "browser"), ("c", "http"), ("d", "1")]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
        );
        assert_eq!(
            unseen(&jar)
                .into_iter()
                .map(|(name, ..)| name)
                .collect::<Vec<_>>(),
            ["c", "other"]
        );
    }

    /// The `Cookie` header after `responses`, a second apart.
    fn sent_in_order(family: Option<Family>, responses: &[&[&str]]) -> String {
        let jar = CookieJar::new();
        let from = url("https://www.example.org/s/a");
        let mut at = now();
        for response in responses {
            let headers: Vec<_> = response
                .iter()
                .map(|header| HeaderValue::from_str(header).unwrap())
                .collect();
            jar.store_headers(&from, &mut headers.iter(), family, at);
            at += SignedDuration::from_secs(1);
        }
        jar.matching(&from, CookieContext::DIRECT, at)
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_cookie_set_again_has_the_place_the_clients_browser_gives_it() {
        const SET: &[&str] = &["a=1; Path=/", "b=1; Path=/", "c=1; Path=/"];
        const DEEP: &[&str] = &["a=1; Path=/", "a=1; Path=/s", "b=1; Path=/", "b=1; Path=/s"];
        // What Chrome 155 and Firefox 156 sent.
        for (responses, chrome, firefox) in [
            (&[SET, &["a=1; Path=/"]][..], "a=1 b=1 c=1", "a=1 b=1 c=1"),
            (&[SET, &["a=2; Path=/"]], "b=1 c=1 a=2", "a=2 b=1 c=1"),
            (
                &[SET, &["a=1; Path=/; Max-Age=900; HttpOnly"]],
                "a=1 b=1 c=1",
                "a=1 b=1 c=1",
            ),
            (
                &[SET, &["a=2; Path=/", "a=1; Path=/"]],
                "b=1 c=1 a=1",
                "a=1 b=1 c=1",
            ),
            (
                &[SET, &["b=2; Path=/", "a=2; Path=/"]],
                "c=1 b=2 a=2",
                "a=2 b=2 c=1",
            ),
            (
                &[SET, &["a=; Path=/; Max-Age=0"], &["a=1; Path=/"]],
                "b=1 c=1 a=1",
                "b=1 c=1 a=1",
            ),
            (
                &[SET, &["a=; Path=/; Max-Age=0", "a=1; Path=/"]],
                "b=1 c=1 a=1",
                "b=1 c=1 a=1",
            ),
            // One that ran out before it was set again.
            (
                &[
                    &["a=1; Path=/; Max-Age=1", "b=1; Path=/", "c=1; Path=/"],
                    &["a=1; Path=/"],
                ],
                "b=1 c=1 a=1",
                "b=1 c=1 a=1",
            ),
            (
                &[DEEP, &["a=2; Path=/"]],
                "a=1 b=1 b=1 a=2",
                "a=1 b=1 a=2 b=1",
            ),
            (
                &[DEEP, &["a=2; Path=/s"]],
                "b=1 a=2 a=1 b=1",
                "a=2 b=1 a=1 b=1",
            ),
        ] {
            let sent = |family| sent_in_order(family, responses);
            assert_eq!(sent(Some(Family::Chrome)), chrome, "{responses:?}");
            assert_eq!(sent(Some(Family::Firefox)), firefox, "{responses:?}");
            // No browser's client goes on as it did.
            assert_eq!(sent(None), firefox, "{responses:?}");
        }
    }

    #[test]
    fn a_cookie_from_the_browser_is_imported_as_it_is() {
        let jar = CookieJar::new();
        let mut from_browser = cookie(
            "cf_clearance",
            Some(now() + SignedDuration::from_hours(24)),
            now(),
        );
        from_browser.domain = "example.org".to_owned();
        from_browser.host_only = false;
        from_browser.secure = true;
        from_browser.http_only = true;
        from_browser.same_site = Some(CookieSameSite::None);

        jar.import(from_browser.clone());
        assert!(jar.take_dirty());
        assert_eq!(
            names(&jar, "https://shop.example.org/", CROSS_SITE_SUBRESOURCE),
            ["cf_clearance"]
        );

        let mut replaced = from_browser.clone();
        replaced.value = "2".to_owned();
        jar.import(replaced);
        assert_eq!(jar.len(), 1);
        assert_eq!(jar.snapshot(now())[0].value, "2");
    }

    #[test]
    fn nothing_is_stored_or_sent_for_urls_that_are_not_http() {
        let jar = CookieJar::new();
        assert!(matches!(
            stored(&jar, "ftp://example.org/", "a=1"),
            SetCookieVerdict::Rejected(_)
        ));
        assert!(matches!(
            stored(&jar, "data:text/plain,hi", "a=1"),
            SetCookieVerdict::Rejected(_)
        ));
        stored(&jar, "https://example.org/", "a=1");
        assert_eq!(
            names(&jar, "ftp://example.org/", CookieContext::DIRECT),
            Vec::<String>::new()
        );
        assert_eq!(
            names(&jar, "data:text/plain,hi", CookieContext::DIRECT),
            Vec::<String>::new()
        );
    }

    #[test]
    fn wreq_gets_one_field_per_cookie_on_http2_and_one_line_on_http1() {
        let jar = Arc::new(CookieJar::new());
        let target = url("https://www.example.org/");
        let uri: Uri = "https://www.example.org/".parse().unwrap();
        let hop = HopCookies::new(
            Arc::clone(&jar),
            target.clone(),
            CookieContext::DIRECT,
            Family::Chrome,
        );

        assert!(matches!(hop.cookies(&uri, Version::HTTP_2), Cookies::Empty));

        let headers = [
            HeaderValue::from_static("a=1; Path=/"),
            HeaderValue::from_static("b=2; Path=/"),
            HeaderValue::from_static("nameless"),
            HeaderValue::from_static("bad=1; Domain=example.com"),
        ];
        hop.set_cookies(&mut headers.iter(), &uri);
        assert_eq!(jar.len(), 3);

        let Cookies::Uncompressed(fields) = hop.cookies(&uri, Version::HTTP_2) else {
            panic!("HTTP/2 cookies are sent as separate fields");
        };
        assert_eq!(fields, ["a=1", "b=2", "nameless"]);
        let Cookies::Compressed(line) = hop.cookies(&uri, Version::HTTP_11) else {
            panic!("HTTP/1.1 cookies are sent as one line");
        };
        assert_eq!(line, "a=1; b=2; nameless");

        // Another host gets nothing.
        let elsewhere = HopCookies::new(
            jar,
            url("https://example.com/"),
            CookieContext::DIRECT,
            Family::Chrome,
        );
        assert!(matches!(
            elsewhere.cookies(&uri, Version::HTTP_11),
            Cookies::Empty
        ));
    }

    /// What the client of a family sends after a site renewed `old`, which
    /// its browser holds too, and set cookies whose bytes are no UTF-8. With
    /// it what the browser is to be given.
    fn after_foreign_bytes(family: Option<Family>) -> (Vec<u8>, Vec<(String, bool)>) {
        let jar = read_from_the_browser(&["old"]);
        let from = url("https://www.example.org/");
        let set = |headers: &[&[u8]]| {
            let headers: Vec<_> = headers
                .iter()
                .map(|header| HeaderValue::from_bytes(header).unwrap())
                .collect();
            jar.store_headers(&from, &mut headers.iter(), family, now());
        };
        set(&[b"old=\xf6; Path=/", b"kept=1; Path=/"]);
        set(&[
            b"value=a\xf0\x9f\x98x\xff\xfe",
            b"n\xf6x=1",
            "\u{f6}=\u{20ac}".as_bytes(),
            // The bytes of an attribute are no part of the cookie.
            b"attribute=1; Comment=\xf6",
            b"\xf6",
        ]);
        let given = jar
            .unseen(|cookie| cookie.name == "old", now())
            .into_iter()
            .map(|unseen| (unseen.cookie.value.clone(), unseen.cookie.is_expired(now())))
            .collect();
        let pairs = jar.matching(&from, CookieContext::DIRECT, now());
        let crumbs: Vec<_> = pairs
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        (crumbs.join("; ").into_bytes(), given)
    }

    /// The `Cookie` header of a client of `family` whose jar took `headers`,
    /// one response each.
    fn sent_after(family: Option<Family>, headers: &[&str]) -> String {
        let jar = Arc::new(CookieJar::new());
        let from = url("https://www.example.org/");
        for header in headers {
            let header = HeaderValue::from_str(header).unwrap();
            jar.store_headers(&from, &mut std::iter::once(&header), family, now());
        }
        let crumbs = HopCookies::new(jar, from, CookieContext::DIRECT, Family::Chrome);
        crumbs.joined().map_or_else(String::new, |header| {
            String::from_utf8(header.as_bytes().to_vec()).unwrap()
        })
    }

    #[test]
    fn a_cookie_without_a_name_is_what_the_clients_browser_makes_of_it() {
        // What Chrome 155 and Firefox 156 sent back.
        for (headers, chrome, firefox) in [
            (&["x"][..], "x", "x="),
            (&["=x"], "x", ""),
            (&["x="], "x=", "x="),
            (&["="], "", ""),
            (&["; Path=/"], "", ""),
            (&[" x "], "x", "x="),
            (&["\"x\""], "\"x\"", "\"x\"="),
            (&["=="], "", ""),
            (&["=x=y"], "", ""),
            (&["x=="], "x==", "x=="),
            (&["x", "=x=y; Max-Age=0"], "x", "x="),
            // Only spaces and tabs are no part of a name.
            (&["\u{2003}=1"], "\u{2003}=1", "\u{2003}=1"),
            // Which cookie replaces or ends which.
            (&["x", "x=1"], "x; x=1", "x=1"),
            (&["x=1", "x"], "x=1; x", "x="),
            (&["x", "=y"], "y", "x="),
            (&["x", "y"], "y", "x=; y="),
            (&["x", "x; Max-Age=0"], "", ""),
            (&["x", "y; Max-Age=0"], "", "x="),
            (&["x", "x=; Max-Age=0"], "x", ""),
            // A name's prefix without a name.
            (&["__Secure-a; Secure"], "", "__Secure-a="),
            (&["__Host-a; Path=/; Secure"], "", "__Host-a="),
            (&["__Host-a; Path=/"], "", ""),
            (&["=__secure-a; Secure"], "", ""),
            (&["=__Http-a; Secure; HttpOnly"], "", ""),
            (&["=__SecureX"], "__SecureX", ""),
        ] {
            let sent = |family| sent_after(Some(family), headers);
            assert_eq!(sent(Family::Chrome), chrome, "Chrome: {headers:?}");
            assert_eq!(sent(Family::Firefox), firefox, "Firefox: {headers:?}");
        }
        // Level 0 is no browser: it sends back what the site wrote.
        for header in ["x", "=x", "=x=y"] {
            let sent = sent_after(None, &[header]);
            assert_eq!(sent, header.trim_start_matches('='));
        }
    }

    /// F550: a site that ends a cookie with a date only Firefox can read ends
    /// it at a Firefox persona's level 1, and at no other client.
    #[test]
    fn a_date_ends_a_cookie_where_the_personas_browser_reads_it() {
        for (expires, chrome, firefox) in [
            ("Thu, 01 Jan 1970 00:00:00 GMT", "", ""),
            ("Thu, 01 Jan 1600 00:00:00 GMT", "", ""),
            // No time, no seconds, numbers alone.
            ("Thu, 01 Jan 1970", "t=2", ""),
            ("Thu, 01 Jan 1970 00:00 GMT", "t=2", ""),
            ("01/01/1970 00:00:00", "t=2", ""),
            // Of two the last counts in Firefox, whether it is a date or not.
            ("Thu, 01 Jan 1970 00:00:00 GMT; Expires=never", "", "t=2"),
            // No date for either.
            ("Thu, 32 Jan 1970 00:00:00 GMT", "t=2", "t=2"),
            ("1970-01-01T00:00:00Z", "t=2", "t=2"),
        ] {
            let ending = format!("t=2; Expires={expires}");
            let sent = |family| sent_after(family, &["t=1", &ending]);
            assert_eq!(sent(Some(Family::Chrome)), chrome, "Chrome: {expires}");
            assert_eq!(sent(None), chrome, "level 0: {expires}");
            assert_eq!(sent(Some(Family::Firefox)), firefox, "Firefox: {expires}");
        }
    }

    #[test]
    fn a_tab_in_a_header_ends_the_cookie_in_chrome_alone() {
        // What Chrome 155 and Firefox 156 sent back.
        for (headers, chrome, firefox) in [
            (&["t=a\tb"][..], "", "t=a\tb"),
            (&["t=\"a\tb\""], "", "t=\"a\tb\""),
            (&["t\tu=a"], "", "t\tu=a"),
            (&["a\tb"], "", "a\tb="),
            (&["=a\tb"], "", ""),
            // In an attribute, one no browser knows too.
            (&["t=1; Foo=a\tb"], "", "t=1"),
            (&["t=1; Fo\to"], "", "t=1"),
            (&["t=1; Max-Age=9\t9"], "", "t=1"),
            // Around a name or a value it is no part of it.
            (&["\tt\t=\ta\t"], "t=a", "t=a"),
            (&["t=\t"], "t=", "t="),
            (&["t=1;\tPath\t=/\t"], "t=1", "t=1"),
            // The older cookie stays where the browser refuses the header.
            (&["old=1", "old=a\tb"], "old=1", "old=a\tb"),
            (&["old=1", "old=a\tb; Max-Age=0"], "old=1", ""),
        ] {
            let sent = |family| sent_after(Some(family), headers);
            assert_eq!(sent(Family::Chrome), chrome, "Chrome: {headers:?}");
            assert_eq!(sent(Family::Firefox), firefox, "Firefox: {headers:?}");
        }
        assert_eq!(sent_after(None, &["t=a\tb"]), "t=a\tb");
        // In a path Firefox refuses it as well.
        for (header, kept) in [
            (&b"t=1; Path=/\tq"[..], false),
            (b"t=1; Path=/; Path=/\tq", false),
            (b"t=1; Path=/\tq; Path=/", true),
            (b"t=1; Path=q\tq", true),
        ] {
            let jar = CookieJar::new();
            let from = url("http://www.example.com/");
            jar.store_header(&from, header, Some(Family::Firefox), now());
            assert_eq!(jar.len(), usize::from(kept), "{header:?}");
        }
    }

    #[test]
    fn a_cookie_whose_bytes_are_no_text_is_left_out_unless_the_browser_makes_text_of_it() {
        let text = "\u{f6}=\u{20ac}; attribute=1";
        // Chrome sends the bytes as they are. The value the site replaced is
        // a wrong one in the browser as well.
        for family in [Some(Family::Chrome), None] {
            let (sent, given) = after_foreign_bytes(family);
            assert_eq!(String::from_utf8(sent).unwrap(), format!("kept=1; {text}"));
            assert_eq!(given.len(), 1);
            assert!(given[0].1, "{family:?}: the browser loses the old one");
        }
        // Firefox makes U+FFFD of those of a value and keeps those of a name.
        let (sent, given) = after_foreign_bytes(Some(Family::Firefox));
        assert_eq!(
            sent,
            [
                b"old=\xef\xbf\xbd; kept=1; value=a\xef\xbf\xbdx\xef\xbf\xbd\xef\xbf\xbd; ",
                text.as_bytes(),
            ]
            .concat()
        );
        assert_eq!(given, [("\u{fffd}".to_owned(), false)]);
    }

    #[test]
    fn a_header_whose_bytes_are_no_text_says_what_became_of_its_cookie() {
        let jar = CookieJar::new();
        let from = url("http://www.example.com/");
        let verdict = |header: &[u8]| jar.store_header(&from, header, Some(Family::Chrome), now());
        assert_eq!(verdict(b"a=\xf6"), SetCookieVerdict::LeftOut);
        assert_eq!(verdict(b"\xf6=a"), SetCookieVerdict::LeftOut);
        assert_eq!(verdict(b"a=\xf6; Max-Age=0"), SetCookieVerdict::Removed);
        assert!(matches!(
            verdict(b"a=\xf6; Domain=other.example"),
            SetCookieVerdict::Rejected(_)
        ));
        assert!(jar.is_empty());
        // One that ends a cookie is none that was left out.
        assert_eq!(verdict(b"\xf6=a; Max-Age=0"), SetCookieVerdict::Removed);
        assert!(matches!(
            verdict(b"\xf6=a; Domain=other.example"),
            SetCookieVerdict::Rejected(_)
        ));
    }

    #[test]
    fn the_limits_count_the_bytes_the_site_wrote() {
        let from = url("http://www.example.com/");
        let header = |bytes: usize| [b"big=".to_vec(), vec![0xf6; bytes]].concat();
        for (family, kept) in [
            (Some(Family::Chrome), SetCookieVerdict::LeftOut),
            (Some(Family::Firefox), SetCookieVerdict::Stored),
        ] {
            let jar = CookieJar::new();
            let set = |bytes: &[u8]| jar.store_header(&from, bytes, family, now());
            assert_eq!(set(b"big=1"), SetCookieVerdict::Stored);
            // One byte too many: the older one stays, in the browsers as well.
            assert!(matches!(set(&header(4094)), SetCookieVerdict::Rejected(_)));
            assert_eq!(jar.snapshot(now())[0].value, "1");
            assert_eq!(set(&header(4093)), kept);
            assert_eq!(jar.len(), usize::from(kept == SetCookieVerdict::Stored));
        }
    }

    #[tokio::test]
    async fn the_memory_backend_keeps_one_jar_per_owner() {
        let backend = MemoryCookies::new();
        let proxy = ProxyId::new();
        let (first, second) = (JarOwner::proxy(proxy), JarOwner::proxy(ProxyId::new()));
        // A persona behind the first proxy has a jar of its own.
        let persona = JarOwner::persona(proxy, PersonaId::new());
        assert_eq!(persona.proxy, first.proxy);
        assert_ne!(persona, first);
        let jar = |names: &[&str]| StoredJar {
            cookies: names.iter().map(|name| cookie(name, None, now())).collect(),
            changes: Vec::new(),
        };
        backend.save(persona, &jar(&["p"])).await.unwrap();

        assert_eq!(backend.load(first).await.unwrap(), StoredJar::default());
        backend.save(first, &jar(&["a"])).await.unwrap();
        backend.save(second, &jar(&["b", "c"])).await.unwrap();

        assert_eq!(backend.load(first).await.unwrap().cookies.len(), 1);
        assert_eq!(backend.load(second).await.unwrap().cookies.len(), 2);
        backend.save(first, &StoredJar::default()).await.unwrap();
        assert_eq!(backend.load(first).await.unwrap(), StoredJar::default());
        assert_eq!(backend.load(persona).await.unwrap().cookies.len(), 1);
    }
}
