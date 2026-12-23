//! Cookies between a persona's browser and its http jar (spec §6.4).
//!
//! After a browser attempt the cookies of the origin are exported from the
//! persona's context and replace what its http jar holds for that origin.
//! Before the next browser attempt for an origin, what the http path itself
//! stored or deleted there since is handed to the context, and nothing else.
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

use chrono::{DateTime, Duration, Utc};
use kage_browser::contract::{ExportStateRequest, ImportStateRequest};
use kage_browser::cookies::{from_row, to_row};
use kage_core::domain::{HeldCookie, HttpCookie, OfferedCookie, Persona};
use kage_http::cookies::{CookieJar, Unseen};
use url::Url;
use uuid::Uuid;

use crate::PersonaError;
use crate::contexts::Via;
use crate::identity::http_spec;
use crate::manager::PersonaManager;

/// How far two expiry times of one cookie may lie apart: a browser may keep
/// whole seconds.
const EXPIRY_TOLERANCE: Duration = Duration::seconds(2);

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

/// Whether a stored cookie belongs to requests to `origin`: its domain is
/// the host or, for a domain cookie, a parent of it, and a `Secure` cookie
/// only goes to https.
fn sent_to(cookie: &HttpCookie, origin: &Url) -> bool {
    let Some(host) = origin.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    let domain = cookie.domain.trim_start_matches('.').to_ascii_lowercase();
    let matches = host == domain
        || (!cookie.host_only && host.ends_with(&format!(".{domain}")) && !domain.is_empty());
    matches && (!cookie.secure || origin.scheme() == "https")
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

impl PersonaManager {
    /// The cookies the persona's open context would send to `origin`.
    async fn browser_cookies(
        &self,
        persona: &Persona,
        context: Uuid,
        origin: &str,
        url: &Url,
    ) -> Result<Vec<HttpCookie>, PersonaError> {
        let exported = self
            .sidecars
            .of(persona.engine)
            .export_state(
                context,
                &ExportStateRequest {
                    include_storage: Some(false),
                    origin: origin.to_owned(),
                },
            )
            .await?;
        let now = self.now();
        // The browser answers with every cookie it would send to the
        // origin; anything else is not this handoff's.
        Ok(exported
            .cookies
            .into_iter()
            .map(|cookie| to_row(cookie, now))
            .filter(|cookie| sent_to(cookie, url))
            .collect())
    }

    /// Browser to http: exports the cookies of `origin` from the persona's
    /// open context. They replace what its http jar holds for that origin:
    /// what the browser no longer has goes from the jar. A change of the http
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
        let holds = self.browser_cookies(persona, context, origin, &url).await?;
        let moved = holds.len();
        let covers = |cookie: &HttpCookie| sent_to(cookie, &url);
        // Left from an import that failed before the page.
        let newer = newer_than(client.jar(), covers, &holds, self.now());
        client.jar().absorb(covers, &holds, &newer);
        client.persist().await;
        Ok(Handoff {
            origin: origin.to_owned(),
            moved,
            rejected: Vec::new(),
        })
    }

    /// Http to browser: gives the persona's open context what the http path
    /// stored or deleted for `origin` since the browser's cookies were last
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
        let covers = |cookie: &HttpCookie| sent_to(cookie, &url);
        let nothing = Handoff {
            origin: origin.to_owned(),
            moved: 0,
            rejected: Vec::new(),
        };
        if client.jar().unseen(covers, self.now()).is_empty() {
            return Ok(nothing);
        }
        let holds = self.browser_cookies(persona, context, origin, &url).await?;
        let now = self.now();
        let newer = newer_than(client.jar(), covers, &holds, now);
        client.jar().absorb(covers, &holds, &newer);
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
                    cookies: newer.iter().map(from_row).collect(),
                    origin: origin.to_owned(),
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
        Ok(Handoff {
            origin: origin.to_owned(),
            moved: usize::try_from(imported.imported).unwrap_or(usize::MAX),
            rejected: imported
                .rejected
                .into_iter()
                .map(|cookie| {
                    format!(
                        "{} ({}): {}",
                        cookie.name,
                        cookie.domain,
                        serde_json::to_value(cookie.reason)
                            .ok()
                            .and_then(|reason| reason.as_str().map(str::to_owned))
                            .unwrap_or_default()
                    )
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use kage_core::domain::HttpCookie;

    use super::{origin_of, sent_to};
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

    #[test]
    fn only_the_cookies_of_the_origin_are_handed_over() {
        let https = origin_of("https://www.shop.example").unwrap();
        let http = origin_of("http://www.shop.example").unwrap();

        // The host's own cookie, and a domain cookie of a parent.
        assert!(sent_to(&cookie("www.shop.example", true, false), &https));
        assert!(sent_to(&cookie("shop.example", false, true), &https));
        assert!(sent_to(&cookie(".Shop.Example", false, false), &https));
        // A host-only cookie of the parent stays with the parent.
        assert!(!sent_to(&cookie("shop.example", true, false), &https));
        // Another site's, and one that only ends the same way.
        assert!(!sent_to(&cookie("other.example", false, false), &https));
        assert!(!sent_to(&cookie("op.example", false, false), &https));
        // A sibling's host cookie.
        assert!(!sent_to(&cookie("api.shop.example", false, false), &https));
        // A secure cookie never goes to plain http.
        assert!(!sent_to(&cookie("www.shop.example", true, true), &http));
        assert!(sent_to(&cookie("www.shop.example", true, false), &http));
        // A cookie without a domain matches nothing.
        assert!(!sent_to(&cookie("", false, false), &https));
    }
}
