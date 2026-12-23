//! What a browser asks before it sends a script's request to another origin
//! (the CORS preflight; spec §9, F32): when it asks, what the answer
//! permits, and how long it remembers that.
//!
//! The rules are those Camoufox 156 was captured following
//! (`tests/fixtures/http-preflight/`, recorded by
//! `scripts/capture-browser-preflight.sh`); the replay in
//! `tests/preflight.rs` holds this module and the headers of
//! [`crate::headers`] to the capture. One number is Firefox's source alone:
//! the day after which a permission ends whatever its `Access-Control-Max-Age`
//! says ([`LONGEST_AGE`]).
//!
//! A script's request of the http path carries no credentials to another
//! origin, so `*` permits every origin and every header here.
//!
//! What is remembered lives as long as the client, in memory, as Firefox
//! keeps it: it is gone after a restart.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use http::header::{
    ACCEPT, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE, CONTENT_LANGUAGE, CONTENT_TYPE, HeaderMap,
    HeaderName, HeaderValue, RANGE, REFERER,
};
use http::{Method, StatusCode};
use tokio::time::Instant;
use url::Url;

use crate::headers::{CallerHeaders, is_token_byte};
use crate::site;

/// How many addresses a browser remembers the preflight of. The one unused
/// for longest goes first.
const MAX_REMEMBERED: usize = 100;

/// How long a permission holds whose answer does not say.
const DEFAULT_AGE: Duration = Duration::from_secs(5);

/// How long a permission holds at most.
const LONGEST_AGE: Duration = Duration::from_hours(24);

/// The longest value of a header a page may send across origins unasked.
const LONGEST_SIMPLE_VALUE: usize = 128;

/// The content types a script may send to another origin without the
/// browser asking first (the Fetch standard's CORS-safelisted values).
const SIMPLE_CONTENT_TYPES: [&str; 3] = [
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "text/plain",
];

/// Whether a value holds a byte that takes its header off the safelist.
fn has_unsafe_byte(value: &[u8]) -> bool {
    value.iter().any(|byte| {
        (*byte < 0x20 && *byte != b'\t')
            || matches!(
                byte,
                b'"' | b'('
                    | b')'
                    | b':'
                    | b'<'
                    | b'>'
                    | b'?'
                    | b'@'
                    | b'['
                    | b'\\'
                    | b']'
                    | b'{'
                    | b'}'
                    | 0x7f
            )
    })
}

/// Whether a `Range` is one a page may ask for unasked: one range with a
/// beginning, `bytes=5-` or `bytes=0-9`.
fn is_simple_range(value: &[u8]) -> bool {
    let number = |digits: &str| -> Option<u64> {
        digits
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| digits.parse().ok())
            .flatten()
    };
    let Some((first, last)) = std::str::from_utf8(value)
        .ok()
        .and_then(|text| text.strip_prefix("bytes="))
        .and_then(|range| range.split_once('-'))
    else {
        return false;
    };
    match number(first) {
        None => false,
        Some(_) if last.is_empty() => true,
        Some(first) => number(last).is_some_and(|last| first <= last),
    }
}

/// Whether a page may send a header with this value to another origin
/// without the browser asking first.
fn is_simple(name: &HeaderName, value: &HeaderValue) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() > LONGEST_SIMPLE_VALUE {
        return false;
    }
    if name == ACCEPT {
        !has_unsafe_byte(bytes)
    } else if name == CONTENT_LANGUAGE {
        bytes.iter().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b' ' | b'*' | b',' | b'-' | b'.' | b';' | b'=')
        })
    } else if name == CONTENT_TYPE {
        let essence = value
            .to_str()
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        !has_unsafe_byte(bytes) && SIMPLE_CONTENT_TYPES.contains(&essence.as_str())
    } else if name == RANGE {
        is_simple_range(bytes)
    } else {
        false
    }
}

/// The names of a script's headers that a browser asks the other origin
/// about, sorted; none when the request goes out unasked. The methods the
/// http path sends (`GET`, `HEAD`, `POST`) never need asking.
pub(crate) fn names_to_ask_about(caller: &CallerHeaders) -> Vec<&str> {
    let mut names: Vec<&str> = caller
        .entries()
        .filter(|(name, _, value)| *name != REFERER && !is_simple(name, value))
        .map(|(name, _, _)| name.as_str())
        .collect();
    names.sort_unstable();
    names
}

/// Checks that a response lets the origin a request named read it.
///
/// # Errors
///
/// Why it does not.
pub(crate) fn permits_origin(origin: &str, headers: &HeaderMap) -> Result<(), &'static str> {
    let mut values = headers.get_all(ACCESS_CONTROL_ALLOW_ORIGIN).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return Err("it does not name exactly one Access-Control-Allow-Origin");
    };
    let value = value.as_bytes().trim_ascii();
    if value == b"*" || value == origin.as_bytes() {
        Ok(())
    } else {
        Err("its Access-Control-Allow-Origin is not the page's origin")
    }
}

/// The names a header lists, over all its lines.
///
/// # Errors
///
/// When one is not a token: a browser then refuses the whole answer.
fn listed(headers: &HeaderMap, name: &HeaderName) -> Result<Vec<String>, ()> {
    let mut names = Vec::new();
    for value in headers.get_all(name) {
        for part in value.as_bytes().split(|byte| *byte == b',') {
            let part = part.trim_ascii();
            if part.is_empty() {
                continue;
            }
            if !part.iter().copied().all(is_token_byte) {
                return Err(());
            }
            names.push(String::from_utf8_lossy(part).into_owned());
        }
    }
    Ok(names)
}

/// How long an answer's permission holds; `None` when it is good for the
/// one request it was asked for.
fn age_of(headers: &HeaderMap) -> Option<Duration> {
    let values: Vec<&[u8]> = headers
        .get_all(ACCESS_CONTROL_MAX_AGE)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect();
    let value = values.join(&b","[..]);
    let digits = value.trim_ascii();
    if digits.is_empty() {
        return Some(DEFAULT_AGE);
    }
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Digits that do not fit are a very long time.
    let seconds = std::str::from_utf8(digits)
        .ok()?
        .parse()
        .unwrap_or(u64::MAX);
    let age = Duration::from_secs(seconds).min(LONGEST_AGE);
    (!age.is_zero()).then_some(age)
}

/// What the answer to a preflight permits, beyond the request it was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Permission {
    methods: Vec<String>,
    names: Vec<String>,
    /// `None` when it is not to be remembered.
    age: Option<Duration>,
}

/// Reads the answer to a preflight that asked for `names` on behalf of a
/// page of `origin`.
///
/// # Errors
///
/// Why the browser ends the request there.
pub(crate) fn permission(
    origin: &str,
    names: &[&str],
    status: StatusCode,
    headers: &HeaderMap,
) -> Result<Permission, &'static str> {
    permits_origin(origin, headers)?;
    if !status.is_success() {
        return Err("its status is not a success");
    }
    let methods = listed(headers, &ACCESS_CONTROL_ALLOW_METHODS)
        .map_err(|()| "its Access-Control-Allow-Methods does not parse")?;
    let allowed = listed(headers, &ACCESS_CONTROL_ALLOW_HEADERS)
        .map_err(|()| "its Access-Control-Allow-Headers does not parse")?;
    let any = allowed.iter().any(|name| name == "*");
    let missing = |name: &&str| !allowed.iter().any(|one| one.eq_ignore_ascii_case(name));
    if !any && names.iter().any(missing) {
        return Err("its Access-Control-Allow-Headers does not name every header");
    }
    Ok(Permission {
        methods,
        names: allowed,
        age: age_of(headers),
    })
}

/// Something permitted, and until when.
type Until = (String, Instant);

/// What one page origin may send to one address.
struct Remembered {
    origin: String,
    /// The address without its fragment.
    url: String,
    methods: Vec<Until>,
    names: Vec<Until>,
}

impl Remembered {
    fn is_for(&self, origin: &str, url: &str) -> bool {
        self.origin == origin && self.url == url
    }

    /// Drops what has ended. Whether anything is left.
    fn purge(&mut self, now: Instant) -> bool {
        self.methods.retain(|(_, until)| *until > now);
        self.names.retain(|(_, until)| *until > now);
        !(self.methods.is_empty() && self.names.is_empty())
    }

    /// Whether the request needs no asking.
    fn covers(&self, method: &Method, names: &[&str]) -> bool {
        let method_known = matches!(*method, Method::GET | Method::POST)
            || self
                .methods
                .iter()
                .any(|(known, _)| known == method.as_str());
        method_known
            && names.iter().all(|name| {
                self.names
                    .iter()
                    .any(|(known, _)| known.eq_ignore_ascii_case(name))
            })
    }
}

/// Adds what was permitted, or lengthens it.
fn extend(known: &mut Vec<Until>, permitted: Vec<String>, until: Instant) {
    for name in permitted {
        match known.iter_mut().find(|(one, _)| *one == name) {
            Some(entry) => entry.1 = until,
            None => known.push((name, until)),
        }
    }
}

/// The preflights a client remembers the answer of.
#[derive(Default)]
pub(crate) struct PreflightCache {
    /// The latest used last.
    entries: Mutex<VecDeque<Remembered>>,
}

impl fmt::Debug for PreflightCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never an address: its query may be the caller's.
        f.debug_struct("PreflightCache")
            .field("entries", &self.lock().len())
            .finish()
    }
}

/// An address as it is remembered.
fn without_fragment(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    url.into()
}

impl PreflightCache {
    fn lock(&self) -> MutexGuard<'_, VecDeque<Remembered>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a page of `page`'s origin may send the request without
    /// asking again.
    pub(crate) fn permits(
        &self,
        page: &Url,
        url: &Url,
        method: &Method,
        names: &[&str],
        now: Instant,
    ) -> bool {
        let (origin, url) = (site::serialize_origin(page), without_fragment(url));
        let mut entries = self.lock();
        let Some(at) = entries.iter().position(|one| one.is_for(&origin, &url)) else {
            return false;
        };
        let Some(mut entry) = entries.remove(at) else {
            return false;
        };
        entry.purge(now);
        let covers = entry.covers(method, names);
        entries.push_back(entry);
        covers
    }

    /// Remembers what an answer permits, together with what is known from
    /// earlier ones.
    pub(crate) fn remember(&self, page: &Url, url: &Url, permission: Permission, now: Instant) {
        let Some(age) = permission.age else {
            return;
        };
        let (origin, url) = (site::serialize_origin(page), without_fragment(url));
        let mut entries = self.lock();
        let known = entries
            .iter()
            .position(|one| one.is_for(&origin, &url))
            .and_then(|at| entries.remove(at));
        let mut entry = known.unwrap_or_else(|| {
            if entries.len() >= MAX_REMEMBERED {
                entries.retain_mut(|one| one.purge(now));
            }
            if entries.len() >= MAX_REMEMBERED {
                entries.pop_front();
            }
            Remembered {
                origin,
                url,
                methods: Vec::new(),
                names: Vec::new(),
            }
        });
        entry.purge(now);
        extend(&mut entry.methods, permission.methods, now + age);
        extend(&mut entry.names, permission.names, now + age);
        entries.push_back(entry);
    }

    /// Forgets what a page's origin may send to an address: the request
    /// itself was then refused to it.
    pub(crate) fn forget(&self, page: &Url, url: &Url) {
        let (origin, url) = (site::serialize_origin(page), without_fragment(url));
        self.lock().retain(|one| !one.is_for(&origin, &url));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use http::header::{HeaderMap, HeaderName, HeaderValue};
    use http::{Method, StatusCode};
    use tokio::time::Instant;
    use url::Url;

    use super::{
        LONGEST_AGE, MAX_REMEMBERED, Permission, PreflightCache, names_to_ask_about, permission,
        permits_origin,
    };
    use crate::headers::CallerHeaders;

    const PAGE: &str = "https://www.kage.test";
    /// The page of the capture's third visit, another origin.
    const NEIGHBOUR: &str = "https://shop.kage.test";

    #[derive(serde::Deserialize)]
    struct Capture {
        cases: BTreeMap<String, Recorded>,
    }

    #[derive(serde::Deserialize)]
    struct Recorded {
        case: Case,
        requests: Vec<Asked>,
    }

    #[derive(serde::Deserialize)]
    struct Case {
        target: String,
        steps: Vec<Step>,
        #[serde(default)]
        preflight: Reply,
        #[serde(default)]
        answer: Reply,
        /// One list a visit: the first page, and for some the neighbour and
        /// the first page once more.
        outcomes: Vec<serde_json::Value>,
    }

    #[derive(serde::Deserialize)]
    struct Step {
        #[serde(default)]
        headers: Vec<(String, String)>,
        method: Option<String>,
        #[serde(default)]
        at: String,
        /// Milliseconds before the step.
        #[serde(default)]
        wait: u64,
    }

    #[derive(serde::Deserialize, Default)]
    struct Reply {
        status: Option<u16>,
        #[serde(default)]
        headers: BTreeMap<String, serde_json::Value>,
    }

    #[derive(serde::Deserialize)]
    struct Asked {
        method: String,
        path: String,
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn headers(lines: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in lines {
            headers.append(
                HeaderName::try_from(*name).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        headers
    }

    impl Reply {
        /// What the capture's servers sent: `standard`, but for what the
        /// case says itself. An empty value takes a header away.
        fn over(&self, standard: &[(&str, &str)]) -> HeaderMap {
            let own = self.headers.iter().flat_map(|(name, value)| {
                let values = match value {
                    serde_json::Value::Array(values) => values.clone(),
                    one => vec![one.clone()],
                };
                values
                    .into_iter()
                    .map(move |value| (name.clone(), value.as_str().unwrap().to_owned()))
            });
            let lines: Vec<(String, String)> = standard
                .iter()
                .filter(|(name, _)| !self.headers.contains_key(*name))
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .chain(own)
                .filter(|(_, value)| !value.is_empty())
                .collect();
            let lines: Vec<(&str, &str)> = lines
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            headers(&lines)
        }
    }

    /// Runs a case's steps on a clock of its own; what was asked for.
    fn replay(name: &str, case: &Case) -> Vec<(String, String)> {
        let cache = PreflightCache::default();
        let mut now = Instant::now();
        let mut asked = Vec::new();
        for visit in 0..case.outcomes.len() {
            let origin = if visit == 1 { NEIGHBOUR } else { PAGE };
            let page = url(origin);
            for step in &case.steps {
                now += Duration::from_millis(step.wait);
                let path = format!("/{name}{}", step.at);
                let target = url(&format!("{}{path}", case.target));
                let method: Method = step.method.as_deref().unwrap_or("GET").parse().unwrap();
                // The rules are compared with a credential too, though no
                // persona's request carries one (D50).
                let caller = CallerHeaders::parse_plain(&step.headers).unwrap();
                let names = names_to_ask_about(&caller);
                if !names.is_empty() && !cache.permits(&page, &target, &method, &names, now) {
                    asked.push(("OPTIONS".to_owned(), path.clone()));
                    let answer = case.preflight.over(&[
                        ("access-control-allow-origin", origin),
                        ("access-control-allow-methods", method.as_str()),
                        ("access-control-allow-headers", &names.join(",")),
                    ]);
                    let status = StatusCode::from_u16(case.preflight.status.unwrap_or(204));
                    match permission(origin, &names, status.unwrap(), &answer) {
                        Ok(permission) => cache.remember(&page, &target, permission, now),
                        Err(_) => continue,
                    }
                }
                asked.push((method.to_string(), path));
                let answer = case.answer.over(&[("access-control-allow-origin", origin)]);
                if permits_origin(origin, &answer).is_err() {
                    cache.forget(&page, &target);
                }
            }
        }
        asked
    }

    /// When a preflight is spared, what its answer has to say, and how many
    /// are remembered, as the pinned browser was captured
    /// (`scripts/capture-browser-preflight.sh`).
    #[test]
    fn a_preflight_is_spared_as_the_captured_browser_spared_it() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/http-preflight/firefox-156.json"
        );
        let capture: Capture =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut differ = Vec::new();
        let mut compared = 0;
        for (name, recorded) in &capture.cases {
            if !["age__", "answer__", "limit__"]
                .iter()
                .any(|group| name.starts_with(group))
            {
                continue;
            }
            compared += 1;
            let asked = replay(name, &recorded.case);
            let expected: Vec<(String, String)> = recorded
                .requests
                .iter()
                .map(|asked| (asked.method.clone(), asked.path.clone()))
                .collect();
            if asked != expected {
                differ.push(format!("{name}: {asked:?}, not {expected:?}"));
            }
        }
        assert!(differ.is_empty(), "{}", differ.join("\n"));
        assert_eq!(compared, 50);
    }

    fn permitted(name: &str, age: Duration) -> Permission {
        Permission {
            methods: Vec::new(),
            names: vec![name.to_owned()],
            age: Some(age),
        }
    }

    #[test]
    fn no_permission_outlives_a_day() {
        let answer = headers(&[
            ("access-control-allow-origin", "*"),
            ("access-control-allow-headers", "x-a"),
            ("access-control-max-age", "31536000"),
        ]);
        let permission = permission(PAGE, &["x-a"], StatusCode::OK, &answer).unwrap();
        assert_eq!(permission.age, Some(LONGEST_AGE));

        let cache = PreflightCache::default();
        let (page, target, now) = (url(PAGE), url("https://api.other.test/"), Instant::now());
        cache.remember(&page, &target, permission, now);
        let known = |after| cache.permits(&page, &target, &Method::GET, &["x-a"], now + after);
        assert!(known(
            LONGEST_AGE.checked_sub(Duration::from_secs(1)).unwrap()
        ));
        assert!(!known(LONGEST_AGE));
    }

    #[test]
    fn a_full_cache_gives_up_what_has_ended_before_what_was_used_longest_ago() {
        let cache = PreflightCache::default();
        let (page, now) = (url(PAGE), Instant::now());
        let nth = |n: usize| url(&format!("https://api.other.test/?n={n}"));
        let long = Duration::from_secs(600);
        // The first holds, the second ends soon.
        for n in 0..MAX_REMEMBERED {
            let age = if n == 1 { Duration::from_secs(1) } else { long };
            cache.remember(&page, &nth(n), permitted("x-a", age), now);
        }
        let later = now + Duration::from_secs(2);
        cache.remember(&page, &nth(MAX_REMEMBERED), permitted("x-a", long), later);
        let known = |n: usize| cache.permits(&page, &nth(n), &Method::GET, &["x-a"], later);
        assert!(known(0) && !known(1) && known(MAX_REMEMBERED));
        // Its size is all a log line tells of it.
        assert!(!format!("{cache:?}").contains("api.other.test"));
    }

    #[test]
    fn an_address_is_remembered_without_its_fragment() {
        let cache = PreflightCache::default();
        let (page, now) = (url(PAGE), Instant::now());
        let permission = permitted("x-a", Duration::from_secs(600));
        cache.remember(&page, &url("https://api.other.test/a#one"), permission, now);
        let known = |at: &str| cache.permits(&page, &url(at), &Method::GET, &["x-a"], now);
        assert!(known("https://api.other.test/a#two"));
        assert!(!known("https://api.other.test/a?q=1"));
    }
}
