//! How a browser judges an asset it has in its cache (spec §9): how long it
//! is fresh, and which of a request's headers it compares with `Vary`.
//!
//! These are Firefox's rules, read in the source of 156.0.1
//! (`nsHttpResponseHead`, `nsHttp::ValidationRequired`,
//! `nsHttpChannel::OnCacheEntryCheck`) and captured from the pinned
//! Camoufox (`tests/fixtures/http-cache/`, which `asset_cache`'s tests
//! replay). Only Firefox personas have an http path; an engine with other
//! rules gets its own beside these.

use http::StatusCode;
use http::header::HeaderMap;
use jiff::Timestamp;

use crate::cookies::parse_http_date;

/// Longest an asset without an expiry is fresh by its age, in seconds: a
/// week.
const MAX_HEURISTIC_FRESH: i64 = 7 * 24 * 3600;

/// How long a `410` that names no lifetime is fresh, in seconds: for good.
const GONE_FRESH: i64 = u32::MAX as i64;

/// Headers Firefox adds only after it has looked into its cache. A response
/// that varies by one is asked for again every time: the stored request
/// carried it and the one compared does not yet.
pub(crate) const ADDED_LATE: [&str; 2] = ["priority", "te"];

/// The headers of a response its freshness is worked out from. They are
/// kept because a `304` replaces only those it carries.
const KEPT: [&str; 5] = [CACHE_CONTROL, PRAGMA, EXPIRES, DATE, AGE];
const CACHE_CONTROL: &str = "cache-control";
const PRAGMA: &str = "pragma";
const EXPIRES: &str = "expires";
const DATE: &str = "date";
const AGE: &str = "age";

/// What a stored response said about how long it holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Policy {
    /// The value of each header of [`KEPT`].
    values: [Option<String>; KEPT.len()],
}

impl Policy {
    /// What a response with these headers says.
    pub(crate) fn of(headers: &HeaderMap) -> Self {
        let mut policy = Self::default();
        policy.update(headers);
        policy
    }

    /// Takes over what a `304` says anew; the rest holds on.
    pub(crate) fn update(&mut self, headers: &HeaderMap) {
        for (name, kept) in KEPT.iter().zip(&mut self.values) {
            if let Some(value) = joined(headers, name) {
                *kept = Some(value);
            }
        }
    }

    fn get(&self, name: &str) -> Option<&str> {
        let at = KEPT.iter().position(|kept| *kept == name)?;
        self.values[at].as_deref()
    }

    /// The policy as the store takes it: one header line each.
    pub(crate) fn to_text(&self) -> String {
        KEPT.iter()
            .zip(&self.values)
            .filter_map(|(name, value)| Some(format!("{name}: {}", value.as_ref()?)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The policy a stored text holds. A line that is none is left out.
    pub(crate) fn from_text(text: &str) -> Self {
        let mut policy = Self::default();
        for (name, value) in text.lines().filter_map(|line| line.split_once(": ")) {
            if let Some(at) = KEPT.iter().position(|kept| *kept == name) {
                policy.values[at] = Some(value.to_owned());
            }
        }
        policy
    }

    fn directives(&self) -> impl Iterator<Item = String> + '_ {
        self.get(CACHE_CONTROL)
            .unwrap_or_default()
            .split(',')
            .map(|directive| directive.trim().to_ascii_lowercase())
    }

    /// Whether the response may be kept at all.
    pub(crate) fn may_be_stored(&self) -> bool {
        !self.directives().any(|directive| directive == "no-store")
    }

    /// Until when the response, of this status, is not asked for again, when
    /// it came at `now`; `None`: it is asked for every time.
    ///
    /// Its lifetime is `max-age`, else `Expires` less `Date`, else a tenth
    /// of its age at `Date`, a week at most, and of a `410` without end. What
    /// had passed of it when it came counts, by `Date` and by `Age`.
    /// `immutable` lengthens nothing.
    pub(crate) fn fresh_until(
        &self,
        status: StatusCode,
        last_modified: Option<&str>,
        now: Timestamp,
    ) -> Option<Timestamp> {
        let no_cache = |text: &str| text.trim().eq_ignore_ascii_case("no-cache");
        if self.directives().any(|directive| no_cache(&directive))
            || self
                .get(PRAGMA)
                .is_some_and(|pragma| pragma.split(',').any(no_cache))
        {
            return None;
        }
        // Whole seconds, as the headers have them.
        let now = now.as_second();
        let seconds = |text: &str| parse_http_date(text).map(Timestamp::as_second);
        let date = self.get(DATE).and_then(seconds).unwrap_or(now);
        let max_age = self.directives().find_map(|directive| {
            let value = directive.strip_prefix("max-age=")?.trim_matches('"');
            value.parse::<u32>().ok().map(i64::from)
        });
        let lifetime = if let Some(max_age) = max_age {
            max_age
        } else if let Some(expires) = self.get(EXPIRES) {
            // One that is no date has passed.
            seconds(expires).map_or(0, |expires| expires.saturating_sub(date))
        } else if status == StatusCode::GONE {
            GONE_FRESH
        } else {
            last_modified.and_then(seconds).map_or(0, |modified| {
                (date.saturating_sub(modified) / 10).min(MAX_HEURISTIC_FRESH)
            })
        };
        let age = self
            .get(AGE)
            .and_then(|age| age.trim().parse::<u32>().ok())
            .map_or(0, i64::from)
            .max(now.saturating_sub(date));
        let left = lifetime.saturating_sub(age);
        if left <= 0 {
            return None;
        }
        // Past the last moment there is, an asset is fresh for good.
        Some(Timestamp::new(now.saturating_add(left), 0).unwrap_or(Timestamp::MAX))
    }
}

/// The value of a header, its lines joined; `None` without one.
pub(crate) fn joined(headers: &HeaderMap, name: &str) -> Option<String> {
    let lines: Vec<_> = headers
        .get_all(name)
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()))
        .collect();
    (!lines.is_empty()).then(|| lines.join(", "))
}

#[cfg(test)]
mod tests {
    use http::StatusCode;
    use http::header::{HeaderMap, HeaderName, HeaderValue};
    use jiff::{SignedDuration, Timestamp};

    use super::Policy;

    fn now() -> Timestamp {
        "2026-10-14T08:00:00Z".parse::<Timestamp>().unwrap()
    }

    fn policy(pairs: &[(&'static str, &'static str)]) -> Policy {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
        Policy::of(&headers)
    }

    #[test]
    fn a_lifetime_is_max_age_then_expires_then_a_tenth_of_the_age() {
        let hours = |hours| Some(now() + SignedDuration::from_hours(hours));
        let modified = Some("Tue, 13 Oct 2026 22:00:00 GMT");
        let expires = ("expires", "Wed, 14 Oct 2026 11:00:00 GMT");
        for (pairs, expected) in [
            (
                vec![("cache-control", "public, MAX-AGE=7200"), expires],
                hours(2),
            ),
            (vec![("cache-control", "public"), expires], hours(3)),
            // By the site's own clock, which is an hour slow here.
            (
                vec![expires, ("date", "Wed, 14 Oct 2026 07:00:00 GMT")],
                hours(3),
            ),
            (vec![], hours(1)),
            (vec![("expires", "0")], None),
            (vec![("cache-control", "max-age=0")], None),
            (
                vec![
                    ("cache-control", "max-age=7200"),
                    ("cache-control", "no-cache"),
                ],
                None,
            ),
            (
                vec![("cache-control", "max-age=7200"), ("age", "3600")],
                hours(1),
            ),
            (
                vec![("cache-control", "max-age=7200"), ("age", "7200")],
                None,
            ),
            (vec![("cache-control", "max-age=7200, immutable")], hours(2)),
            // "Never", as sites write it.
            (
                vec![("expires", "Fri, 31 Dec 9999 23:59:59 GMT")],
                Some("9999-12-30T22:00:00Z".parse::<Timestamp>().unwrap()),
            ),
        ] {
            assert_eq!(
                policy(&pairs).fresh_until(StatusCode::OK, modified, now()),
                expected,
                "{pairs:?}"
            );
        }
        assert_eq!(policy(&[]).fresh_until(StatusCode::OK, None, now()), None);
        // A tenth of three years is more than the week it may be.
        assert_eq!(
            policy(&[]).fresh_until(StatusCode::OK, Some("Sat, 14 Oct 2023 08:00:00 GMT"), now()),
            Some(now() + SignedDuration::from_hours(7 * 24))
        );
        // Nonsense is no lifetime, and no overflow.
        assert_eq!(
            policy(&[("cache-control", "max-age=99999999999999999999")]).fresh_until(
                StatusCode::OK,
                None,
                now()
            ),
            None
        );
    }

    #[test]
    fn a_410_holds_without_end_unless_it_says_for_how_long() {
        let until = |pairs: &[(&'static str, &'static str)]| {
            policy(pairs).fresh_until(StatusCode::GONE, None, now())
        };
        let centuries_later = now() + SignedDuration::from_hours(36_500 * 24);
        assert!(until(&[]).unwrap() > centuries_later);
        assert!(until(&[("cache-control", "public"), ("age", "7200")]).unwrap() > centuries_later);
        assert_eq!(
            until(&[("cache-control", "max-age=60")]),
            Some(now() + SignedDuration::from_secs(60))
        );
        assert_eq!(until(&[("expires", "0")]), None);
        assert_eq!(until(&[("cache-control", "no-cache")]), None);
    }

    #[test]
    fn a_304_replaces_what_it_names_and_the_text_keeps_all_of_it() {
        let mut policy = policy(&[
            ("cache-control", "max-age=60"),
            ("cache-control", "public"),
            ("age", "30"),
        ]);
        let mut headers = HeaderMap::new();
        headers.insert("age", HeaderValue::from_static("10"));
        policy.update(&headers);
        assert_eq!(
            policy.to_text(),
            "cache-control: max-age=60, public\nage: 10"
        );
        assert_eq!(Policy::from_text(&policy.to_text()), policy);
        assert_eq!(Policy::from_text("nonsense\nx-a: b"), Policy::default());
        assert!(policy.may_be_stored());
    }
}
