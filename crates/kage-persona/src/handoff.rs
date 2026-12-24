//! Cookies between a persona's browser and its http jar (spec §6.4).
//!
//! After a browser attempt the cookies of the page's host are exported from
//! the persona's context and replace what its http jar holds for that host.
//! Before the next browser attempt for a host, what the http path itself
//! stored or deleted there since is handed to the context, and nothing else.
//!
//! Both directions are about what the browser *holds* for the host, so they
//! ask for its https form whatever the scheme of the page: an http origin is
//! told of no `Secure` cookie, though its page may have led to https and got
//! one (F326). Which cookies are *sent* over http, the jar and the browser
//! each decide themselves.
//!
//! A site sees which cookies a browser sends, so an old one must never come
//! back: one the site renewed or deleted while the browser had the page
//! open, after an export that failed, or behind another host of the site.
//! The jar therefore keeps, with each change, what the browser held before
//! it. The browser is asked for its cookies first, and a change goes in only
//! where the browser still holds that. Where it holds anything else, nobody
//! can say which side is newer, and the browser's stands. With no change
//! there is nothing to ask, and the sidecar is left alone.
//!
//! Both directions are one rule away from not happening:
//! the persona must have an http path, and the profile it presents there
//! must be the one its engine's major resolves to
//! ([`crate::identity::http_spec`]). A persona whose browser is another
//! major than its profile keeps its cookies in the browser.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use kage_browser::contract::{ExportStateRequest, ImportStateRequest};
use kage_browser::cookies::{from_row, to_row};
use kage_core::domain::{Engine, HeldCookie, HttpCookie, OfferedCookie, Persona};
use kage_http::Family;
use kage_http::cookies::{CookieJar, Listing, Unseen};
use url::{Host, Url};
use uuid::Uuid;

use crate::PersonaError;
use crate::contexts::Via;
use crate::identity::http_spec;
use crate::manager::PersonaManager;

/// How far two expiry times of one cookie may lie apart: a browser may keep
/// whole seconds.
const EXPIRY_TOLERANCE: Duration = Duration::seconds(2);

/// The longest path of a cookie an import takes (the sidecar contract's
/// `Cookie.path`). A cookie without a `Path` has its page's, which may be
/// longer.
const MAX_PATH: usize = 2048;

/// What one handoff moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    /// The origin, as `scheme://host[:port]`.
    pub origin: String,
    /// Cookies that arrived; toward the browser, deletions included.
    pub moved: usize,
    /// Cookies the receiving side refused, as `name (domain): reason`.
    pub rejected: Vec<String>,
}

/// An origin as the sidecar takes it: `http(s)://host[:port]`, and nothing
/// after it.
///
/// # Errors
///
/// [`PersonaError::Origin`] for anything else.
pub fn origin_of(text: &str) -> Result<Url, PersonaError> {
    let refused = || PersonaError::Origin(text.to_owned());
    let url = Url::parse(text).map_err(|_| refused())?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none();
    if plain { Ok(url) } else { Err(refused()) }
}

/// The origin the sidecar is asked about for a page of `url`: its https
/// form, which shows every cookie the browser holds for the host.
fn asked_as(url: &Url) -> String {
    let mut https = url.clone();
    // Between http and https this cannot fail.
    let _ = https.set_scheme("https");
    https.origin().ascii_serialization()
}

/// Whether a stored cookie belongs to the host of `origin`: its domain is
/// the host or, for a domain cookie, a parent of it.
fn is_of_host(cookie: &HttpCookie, origin: &Url) -> bool {
    let host = match origin.host() {
        // A row has an address without its brackets.
        Some(Host::Ipv6(address)) => address.to_string(),
        Some(host) => host.to_string().to_ascii_lowercase(),
        None => return false,
    };
    let domain = cookie.domain.trim_start_matches('.').to_ascii_lowercase();
    host == domain
        || (!cookie.host_only && host.ends_with(&format!(".{domain}")) && !domain.is_empty())
}

/// Whether a browser that holds `now_holds` of a cookie holds `state`. One
/// it lists twice is in no state anybody can name.
fn is_in(state: Option<&HeldCookie>, now_holds: &[&HttpCookie]) -> bool {
    match (state, now_holds) {
        (None, []) => true,
        (Some(held), [cookie]) => {
            held.value == cookie.value
                && match (held.expires_at, cookie.expires_at) {
                    (None, None) => true,
                    (Some(held), Some(now)) => (held - now).abs() <= EXPIRY_TOLERANCE,
                    _ => false,
                }
        }
        _ => false,
    }
}

/// Whether the browser, which holds `now_holds` of a cookie, still holds
/// what it did when the http path first changed it, or what it was sent of
/// the change since. A cookie that is gone counts as changed, also where it
/// would have run out by now: the site may have ended it before. So does one
/// it never held and was sent: it may have had and lost it.
fn untouched(unseen: &Unseen, now_holds: &[&HttpCookie]) -> bool {
    let as_before = is_in(unseen.held.as_ref(), now_holds);
    match &unseen.offered {
        None => as_before,
        Some(OfferedCookie::Deletion) => as_before || is_in(None, now_holds),
        Some(OfferedCookie::Cookie { state, .. }) => {
            (as_before && unseen.held.is_some()) || is_in(Some(state), now_holds)
        }
    }
}

/// What the http path changed of the cookies `covers` picks and is newer
/// than what the browser `holds` of them.
fn newer_than(
    jar: &CookieJar,
    covers: impl Fn(&HttpCookie) -> bool,
    holds: &[HttpCookie],
    now: DateTime<Utc>,
) -> Vec<HttpCookie> {
    jar.unseen(covers, now)
        .into_iter()
        .filter(|unseen| {
            let of_browser: Vec<&HttpCookie> = holds
                .iter()
                .filter(|held| held.same_as(&unseen.cookie))
                .collect();
            let ended_there_too = of_browser.is_empty() && unseen.cookie.is_expired(now);
            !ended_there_too && untouched(unseen, &of_browser)
        })
        .map(|unseen| unseen.cookie)
        .collect()
}

/// Makes the jar's cookies of those `covers` picks the browser's, but for
/// what the http path changed since. Those are returned, and what the browser
/// is to be sent of them.
fn settle(
    jar: &CookieJar,
    covers: impl Fn(&HttpCookie) -> bool + Copy,
    listing: Listing<'_>,
    now: DateTime<Utc>,
) -> (Vec<HttpCookie>, Vec<HttpCookie>) {
    let newer = newer_than(jar, covers, listing.cookies, now);
    jar.absorb(covers, listing, &newer, now);
    jar.to_hand_over(&newer, listing, now)
}

impl PersonaManager {
    /// What an engine's browser `holds`, `loaded` where a page of the host was
    /// just read.
    ///
    /// Chrome lists its cookies in the order it sends them. Of Firefox the
    /// engine knows the order from what the browser sent the host since it
    /// started, and before a page that may be nothing; only it takes a deletion
    /// and the cookie after it in one step. Both came with contract 1.18.0: a sidecar that
    /// is older, or not known yet, is asked for neither.
    fn listing<'a>(&self, engine: Engine, holds: &'a [HttpCookie], loaded: bool) -> Listing<'a> {
        let family = Family::of_engine(engine);
        let firefox = family == Family::Firefox && self.is_up_to_date(engine);
        Listing {
            family,
            cookies: holds,
            in_order: family == Family::Chrome || (firefox && loaded),
            sets_anew: firefox,
        }
    }

    /// The cookies the persona's open context holds for the host of `url`.
    async fn browser_cookies(
        &self,
        persona: &Persona,
        context: Uuid,
        url: &Url,
    ) -> Result<Vec<HttpCookie>, PersonaError> {
        let exported = self
            .sidecars
            .of(persona.engine)
            .export_state(
                context,
                &ExportStateRequest {
                    include_storage: Some(false),
                    origin: asked_as(url),
                },
            )
            .await?;
        let now = self.now();
        // The browser answers with every cookie of the host; anything else
        // is not this handoff's.
        Ok(exported
            .cookies
            .into_iter()
            .map(|cookie| to_row(cookie, now))
            .filter(|cookie| is_of_host(cookie, url))
            .collect())
    }

    /// Browser to http: exports the cookies of `origin`'s host from the
    /// persona's open context. They replace what its http jar holds for that
    /// host: what the browser no longer has goes from the jar. A change of the http
    /// path that did not reach the browser, which still holds what was before
    /// it, stays to be handed over.
    ///
    /// # Errors
    ///
    /// [`PersonaError::HttpPathOff`] when the persona has no http path or
    /// its profile is not its browser's major: nothing is exported then.
    /// [`PersonaError::Origin`] for an origin that is none; a sidecar or
    /// http error when the export or the jar fails.
    pub async fn browser_to_http(
        &self,
        persona: &Persona,
        context: Uuid,
        origin: &str,
    ) -> Result<Handoff, PersonaError> {
        let url = origin_of(origin)?;
        let spec = http_spec(persona).map_err(|reason| PersonaError::HttpPathOff {
            persona: persona.id,
            reason,
        })?;
        let (_, endpoint) = self.egress(persona, Via::Http).await?;
        let client = self.http.client(&spec, &endpoint).await?;
        let holds = self.browser_cookies(persona, context, &url).await?;
        let moved = holds.len();
        let covers = |cookie: &HttpCookie| is_of_host(cookie, &url);
        // What is newer is left from an import that failed before the page.
        let listing = self.listing(persona.engine, &holds, true);
        settle(client.jar(), covers, listing, self.now());
        client.persist().await;
        Ok(Handoff {
            origin: origin.to_owned(),
            moved,
            rejected: Vec::new(),
        })
    }

    /// Http to browser: gives the persona's open context what the http path
    /// stored or deleted for `origin`'s host since the browser's cookies were last
    /// read, where the browser has not moved on itself. Asks the sidecar
    /// nothing when that is nothing.
    ///
    /// A failure leaves what was not handed over to the next try, which
    /// asks the browser again. A cookie the browser never held is the
    /// exception once it may have arrived: whether it was deleted since,
    /// nobody can say.
    ///
    /// # Errors
    ///
    /// As [`Self::browser_to_http`]: nothing is imported when the persona
    /// has no http path or its profile is not its browser's major.
    pub async fn http_to_browser(
        &self,
        persona: &Persona,
        context: Uuid,
        origin: &str,
    ) -> Result<Handoff, PersonaError> {
        let url = origin_of(origin)?;
        let spec = http_spec(persona).map_err(|reason| PersonaError::HttpPathOff {
            persona: persona.id,
            reason,
        })?;
        let (_, endpoint) = self.egress(persona, Via::Http).await?;
        let client = self.http.client(&spec, &endpoint).await?;
        // One cookie the contract has no room for would have the sidecar
        // refuse every other with it, each time: it stays with level 1.
        let covers =
            |cookie: &HttpCookie| is_of_host(cookie, &url) && cookie.path.len() <= MAX_PATH;
        let nothing = Handoff {
            origin: origin.to_owned(),
            moved: 0,
            rejected: Vec::new(),
        };
        if client.jar().unseen(covers, self.now()).is_empty() {
            return Ok(nothing);
        }
        let holds = self.browser_cookies(persona, context, &url).await?;
        let now = self.now();
        let listing = self.listing(persona.engine, &holds, false);
        let (newer, sent) = settle(client.jar(), covers, listing, now);
        client.jar().offered(&newer, &holds, now);
        client.persist().await;
        if newer.is_empty() {
            return Ok(nothing);
        }
        let answer = self
            .sidecars
            .of(persona.engine)
            .import_state(
                context,
                &ImportStateRequest {
                    cookies: sent.iter().map(from_row).collect(),
                    origin: asked_as(&url),
                },
            )
            .await;
        let imported = match answer {
            Ok(imported) => imported,
            Err(error) => {
                if error.was_not_done() {
                    client.jar().not_sent(&newer);
                    client.persist().await;
                }
                return Err(error.into());
            }
        };
        // One the browser refused is over as well: its own stands.
        client.jar().handed_over(&newer, now);
        client.persist().await;
        let mut refused: BTreeMap<&str, usize> = BTreeMap::new();
        for cookie in &imported.rejected {
            *refused.entry(cookie.reason.as_str()).or_default() += 1;
        }
        for (reason, cookies) in refused {
            // Never which: a cookie's name is the site's, its value a secret.
            tracing::warn!(
                persona = %persona.id,
                engine = persona.engine.as_str(),
                cookies,
                reason,
                "the sidecar refused cookies of the http path; the browser keeps its own"
            );
        }
        Ok(Handoff {
            origin: origin.to_owned(),
            moved: usize::try_from(imported.imported).unwrap_or(usize::MAX),
            rejected: imported
                .rejected
                .iter()
                .map(|cookie| {
                    format!(
                        "{} ({}): {}",
                        cookie.name,
                        cookie.domain,
                        cookie.reason.as_str()
                    )
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::{DateTime, Duration, TimeZone, Utc};
    use http::HeaderValue;
    use kage_core::domain::HttpCookie;
    use kage_http::Family;
    use kage_http::cookies::{CookieContext, CookieJar, Listing};

    use super::{asked_as, is_of_host, origin_of, settle};
    use crate::PersonaError;

    fn cookie(domain: &str, host_only: bool, secure: bool) -> HttpCookie {
        HttpCookie {
            domain: domain.to_owned(),
            host_only,
            path: "/".to_owned(),
            name: "sid".to_owned(),
            value: "1".to_owned(),
            secure,
            http_only: true,
            same_site: None,
            expires_at: None,
            created_at: Utc::now(),
            last_used_at: Utc::now(),
        }
    }

    #[test]
    fn an_origin_is_a_scheme_a_host_and_nothing_else() {
        for fine in [
            "https://shop.example",
            "https://shop.example/",
            "http://shop.example:8080",
        ] {
            assert_eq!(origin_of(fine).unwrap().host_str(), Some("shop.example"));
        }
        for refused in [
            "shop.example",
            "ftp://shop.example",
            "https://shop.example/cart",
            "https://shop.example/?a=1",
            "https://shop.example/#top",
            "https://user:pw@shop.example",
            "https://",
            "",
        ] {
            assert!(
                matches!(origin_of(refused), Err(PersonaError::Origin(text)) if text == refused),
                "{refused}"
            );
        }
    }

    /// The sidecar's contract takes every origin of the same table, which
    /// its own test reads (F368).
    #[test]
    fn the_browser_is_asked_with_the_origins_the_contract_takes() {
        let table: Vec<BTreeMap<String, String>> = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/origins.json"
        )))
        .unwrap();
        assert!(table.len() > 5);
        for row in table {
            assert_eq!(asked_as(&origin_of(&row["page"]).unwrap()), row["asked"]);
        }
    }

    #[test]
    fn only_the_cookies_of_the_host_are_handed_over() {
        for page in ["https://www.shop.example", "http://www.shop.example"] {
            let page = origin_of(page).unwrap();
            for secure in [true, false] {
                let handed_over = |domain: &str, host_only: bool| {
                    is_of_host(&cookie(domain, host_only, secure), &page)
                };
                // The host's own cookie, and a domain cookie of a parent.
                assert!(handed_over("www.shop.example", true));
                assert!(handed_over("shop.example", false));
                assert!(handed_over(".Shop.Example", false));
                // A host-only cookie of the parent stays with the parent.
                assert!(!handed_over("shop.example", true));
                // Another site's, and one that only ends the same way.
                assert!(!handed_over("other.example", false));
                assert!(!handed_over("op.example", false));
                // A sibling's host cookie.
                assert!(!handed_over("api.shop.example", false));
                // A cookie without a domain matches nothing.
                assert!(!handed_over("", false));
            }
        }
    }

    #[test]
    fn the_browser_is_asked_for_the_https_form_of_a_page() {
        for (page, asked) in [
            ("https://shop.example", "https://shop.example"),
            ("http://shop.example/", "https://shop.example"),
            ("http://shop.example:8080", "https://shop.example:8080"),
            ("http://[2001:db8::1]", "https://[2001:db8::1]"),
        ] {
            assert_eq!(asked_as(&origin_of(page).unwrap()), asked);
        }
    }

    /// A browser's cookies of one host, by the rules measured in Chrome 155
    /// and Firefox 156.
    struct Browser {
        family: Family,
        /// In the order it sends them.
        sends: Vec<(String, String)>,
        /// In the order it lists them.
        lists: Vec<String>,
    }

    impl Browser {
        fn set(&mut self, name: &str, value: &str) {
            let at = self.sends.iter().position(|(held, _)| held == name);
            let same = at.is_some_and(|at| self.sends[at].1 == value);
            match at {
                Some(at) if same || self.family == Family::Firefox => {
                    value.clone_into(&mut self.sends[at].1);
                }
                _ => {
                    self.end(name);
                    self.sends.push((name.to_owned(), value.to_owned()));
                }
            }
            // Firefox lists a cookie it wrote again last, wherever it sends it.
            self.lists.retain(|listed| listed != name);
            self.lists.push(name.to_owned());
        }

        fn end(&mut self, name: &str) {
            self.sends.retain(|(held, _)| held != name);
            self.lists.retain(|listed| listed != name);
        }

        fn holds(&self, in_order: bool, now: DateTime<Utc>) -> Vec<HttpCookie> {
            let as_sent = self.sends.iter().map(|(name, _)| name);
            let names: Vec<&String> = if in_order {
                as_sent.collect()
            } else {
                self.lists.iter().collect()
            };
            let value = |name: &String| self.sends.iter().find(|(held, _)| held == name);
            names
                .into_iter()
                .map(|name| HttpCookie {
                    name: name.clone(),
                    value: value(name).unwrap().1.clone(),
                    created_at: now,
                    last_used_at: now,
                    ..cookie("www.shop.example", true, false)
                })
                .collect()
        }
    }

    /// Whatever a site sets and ends in the browser and at level 1, the two
    /// send the same cookies in the same order after a page was read, and
    /// once the browser was given what level 1 changed.
    #[test]
    fn level_one_and_the_browser_send_the_same_order() {
        let page = origin_of("https://www.shop.example").unwrap();
        let covers = |cookie: &HttpCookie| is_of_host(cookie, &page);
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut roll = |sides: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % sides
        };
        for family in [Family::Chrome, Family::Firefox] {
            for round in 0..300 {
                let jar = CookieJar::new();
                let mut now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
                let mut browser = Browser {
                    family,
                    sends: Vec::new(),
                    lists: Vec::new(),
                };
                let mut story = Vec::new();
                for _ in 0..6 {
                    // The site changes cookies in the browser, whose page is
                    // read then; and at level 1, before the browser's next.
                    for at_level_one in [false, true] {
                        for _ in 0..roll(4) {
                            now += Duration::milliseconds(10);
                            let name = ["a", "b", "c", "d"][usize::try_from(roll(4)).unwrap()];
                            let value = ["1", "2", "", "short"][usize::try_from(roll(4)).unwrap()];
                            story.push(format!("{at_level_one} {name}={value}"));
                            match (at_level_one, value) {
                                (false, "") => browser.end(name),
                                (false, value) => browser.set(name, value),
                                (true, value) => {
                                    let end = match value {
                                        "" => "; Max-Age=0",
                                        "short" => "; Max-Age=1",
                                        _ => "",
                                    };
                                    let header = format!("{name}={value}; Path=/{end}");
                                    let header = HeaderValue::from_str(&header).unwrap();
                                    let headers = &mut std::iter::once(&header);
                                    jar.store_headers(&page, headers, Some(family), now);
                                }
                            }
                        }
                        // What was set for a second has run out by then.
                        now += Duration::milliseconds(1_010);
                        let in_order = !at_level_one || family == Family::Chrome;
                        let holds = browser.holds(in_order, now);
                        let listing = Listing {
                            family,
                            cookies: &holds,
                            in_order,
                            sets_anew: family == Family::Firefox,
                        };
                        let (given, sent) = settle(&jar, covers, listing, now);
                        for cookie in &sent {
                            if cookie.is_expired(now) {
                                browser.end(&cookie.name);
                            } else {
                                browser.set(&cookie.name, &cookie.value);
                            }
                        }
                        jar.handed_over(&given, now);
                        let level_one = jar.matching(&page, CookieContext::DIRECT, now);
                        assert_eq!(level_one, browser.sends, "{family:?} {round}: {story:?}");
                        assert_eq!(jar.changes(), [], "{family:?} {round}: {story:?}");
                    }
                }
            }
        }
    }
}
