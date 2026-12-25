//! Cookies of the http path (spec §6.4, §9).
//!
//! One [`HttpCookie`] is one cookie as a browser stores it. The http path
//! keeps them per proxy, and so per persona, in `http_cookies`; the browser
//! path exchanges the same fields with the sidecar when state moves between
//! the two paths (milestone M6).

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::macros::string_enum;

string_enum! {
    /// The `SameSite` attribute of a cookie.
    pub enum CookieSameSite {
        /// Sent only with requests from the cookie's own site.
        Strict => "strict",
        /// Also sent with a top-level navigation from another site.
        Lax => "lax",
        /// Sent with every request; needs `Secure`.
        None => "none",
    }
}

/// One stored cookie.
///
/// Two cookies are the same cookie when `domain`, `host_only`, `path` and
/// `name` are equal; storing one replaces the other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpCookie {
    /// The host that set the cookie, or its `Domain` attribute. Lowercase,
    /// without a leading dot.
    pub domain: String,
    /// Whether the cookie had no `Domain` attribute and is therefore sent to
    /// exactly `domain` and not to its subdomains.
    pub host_only: bool,
    /// The path the cookie is sent under.
    pub path: String,
    /// The cookie's name.
    pub name: String,
    /// The cookie's value.
    pub value: String,
    /// Sent only to secure origins.
    pub secure: bool,
    /// Hidden from scripts. The http path runs none, so this only matters
    /// when the cookie moves to the browser.
    pub http_only: bool,
    /// The `SameSite` attribute; `None` when the cookie did not carry one,
    /// which browsers treat as `Lax`.
    #[serde(default)]
    pub same_site: Option<CookieSameSite>,
    /// When the cookie expires; `None` for a session cookie.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// When the cookie took its place in the order cookies are sent in:
    /// older ones are sent first. As it was first stored, and in Chrome also
    /// as it got another value.
    pub created_at: Timestamp,
    /// When the cookie was last sent or stored.
    pub last_used_at: Timestamp,
}

impl HttpCookie {
    /// Whether the cookie has no expiry of its own and lives as long as the
    /// browsing session.
    pub const fn is_session(&self) -> bool {
        self.expires_at.is_none()
    }

    /// Whether the cookie has expired at `now`.
    pub fn is_expired(&self, now: Timestamp) -> bool {
        self.expires_at.is_some_and(|expires| expires <= now)
    }

    /// Whether the two are the same cookie: storing one replaces the other.
    pub fn same_as(&self, other: &Self) -> bool {
        self.name == other.name
            && self.domain == other.domain
            && self.host_only == other.host_only
            && self.path == other.path
    }
}

/// What a persona's browser held of a cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCookie {
    /// The cookie's value.
    pub value: String,
    /// When it expires; `None` for a session cookie.
    pub expires_at: Option<Timestamp>,
}

impl HeldCookie {
    /// What a browser that holds `cookie` holds of it.
    pub fn of(cookie: &HttpCookie) -> Self {
        Self {
            value: cookie.value.clone(),
            expires_at: cookie.expires_at,
        }
    }
}

/// What was last sent to the browser of a change, with no answer read: it
/// may have arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferedCookie {
    /// The cookie's deletion.
    Deletion,
    /// The cookie, as it was then.
    Cookie {
        /// What the browser holds of it if it arrived.
        state: HeldCookie,
        /// Whether it was `Secure`.
        secure: bool,
    },
}

/// A cookie the http path stored or deleted and the persona's browser has
/// not been given yet (spec §6.4). The jar holds the cookie as it is now; a
/// change whose cookie the jar no longer holds is a deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieChange {
    /// The cookie's domain, as [`HttpCookie::domain`].
    pub domain: String,
    /// As [`HttpCookie::host_only`].
    pub host_only: bool,
    /// The cookie's path.
    pub path: String,
    /// The cookie's name.
    pub name: String,
    /// Whether the cookie the browser held is `Secure`, or the changed one
    /// where it held none.
    pub secure: bool,
    /// What the browser held when the http path first changed the cookie, or
    /// when the change was last sent to it; `None` when it held none, as far
    /// as Kage knew. The change is newer than the browser's cookie only while
    /// the browser still holds this, or what it was `offered`.
    pub held: Option<HeldCookie>,
    /// What was sent to the browser with no answer read, if anything.
    pub offered: Option<OfferedCookie>,
    /// Whether the cookie took a new place in the order cookies are sent in
    /// since the browser held it: it was gone and set again, or its value
    /// changed in Chrome.
    pub moved: bool,
}

impl CookieChange {
    /// Whether the change is one of `cookie`.
    pub fn is_of(&self, cookie: &HttpCookie) -> bool {
        self.name == cookie.name
            && self.domain == cookie.domain
            && self.host_only == cookie.host_only
            && self.path == cookie.path
    }

    /// The cookie of a deletion: without a value, and expired a day before
    /// `at`, so that a browser whose clock is behind takes it for one too.
    /// It is `Secure` where the browser may hold one that is. One without a
    /// name has a value: Chrome refuses to set a cookie with neither.
    pub fn deletion(&self, at: Timestamp) -> HttpCookie {
        HttpCookie {
            domain: self.domain.clone(),
            host_only: self.host_only,
            path: self.path.clone(),
            name: self.name.clone(),
            value: if self.name.is_empty() {
                "gone".to_owned()
            } else {
                String::new()
            },
            secure: self.secure
                || matches!(
                    self.offered,
                    Some(OfferedCookie::Cookie { secure: true, .. })
                ),
            http_only: false,
            same_site: None,
            expires_at: Some(at - SignedDuration::from_hours(24)),
            created_at: at,
            last_used_at: at,
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{CookieChange, CookieSameSite, HttpCookie};

    #[test]
    fn a_cookie_knows_whether_it_is_a_session_cookie_and_whether_it_expired() {
        let now = "2026-10-09T12:00:00Z".parse::<Timestamp>().unwrap();
        let mut cookie = HttpCookie {
            domain: "example.org".to_owned(),
            host_only: true,
            path: "/".to_owned(),
            name: "sid".to_owned(),
            value: "abc".to_owned(),
            secure: true,
            http_only: true,
            same_site: Some(CookieSameSite::Lax),
            expires_at: None,
            created_at: now,
            last_used_at: now,
        };

        assert!(cookie.is_session());
        assert!(!cookie.is_expired(now + SignedDuration::from_hours(4000 * 24)));

        cookie.expires_at = Some(now + SignedDuration::from_hours(1));
        assert!(!cookie.is_session());
        assert!(!cookie.is_expired(now));
        assert!(cookie.is_expired(now + SignedDuration::from_hours(1)));

        let json = serde_json::to_value(&cookie).unwrap();
        assert_eq!(json["same_site"], "lax");
        assert_eq!(serde_json::from_value::<HttpCookie>(json).unwrap(), cookie);
        assert_eq!(
            "none".parse::<CookieSameSite>().unwrap(),
            CookieSameSite::None
        );
        assert_eq!(CookieSameSite::Strict.as_str(), "strict");

        // A deletion is the same cookie, expired and without its value.
        let change = CookieChange {
            domain: "example.org".to_owned(),
            host_only: true,
            path: "/".to_owned(),
            name: "sid".to_owned(),
            secure: true,
            held: None,
            offered: None,
            moved: false,
        };
        let deletion = change.deletion(now);
        assert!(change.is_of(&cookie) && deletion.same_as(&cookie));
        assert!(deletion.is_expired(now) && deletion.secure && deletion.value.is_empty());
        let nameless = CookieChange {
            name: String::new(),
            ..change.clone()
        };
        assert_ne!(nameless.deletion(now).value, "");
        cookie.path = "/other".to_owned();
        assert!(!change.is_of(&cookie) && !deletion.same_as(&cookie));
    }
}
