//! Configuration of extraction and of the response cache (spec §14, §15).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::duration::HumanDuration;

/// Extraction: what `include: ["extract"]` returns (spec §14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractConfig {
    /// A page whose main content has fewer words than this gave its reader
    /// next to nothing: `thin_content` in its result.
    #[serde(default = "default_thin_words")]
    pub thin_words: u32,
}

const fn default_thin_words() -> u32 {
    80
}

impl Default for ExtractConfig {
    fn default() -> Self {
        Self {
            thin_words: default_thin_words(),
        }
    }
}

/// The response cache (spec §15). Whether a site's pages are served from
/// it, to whom and for how long is its policy's (`cache`); this is the
/// bound no policy goes beyond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheConfig {
    /// The longest a result may be served from the cache, whatever a
    /// policy or a request says. Never longer than results are kept
    /// (`artifacts.retention_days`).
    #[serde(default = "default_max_ttl")]
    pub max_ttl: HumanDuration,
}

const fn default_max_ttl() -> HumanDuration {
    HumanDuration::from_hours(24)
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_ttl: default_max_ttl(),
        }
    }
}

/// Checks the two sections.
///
/// # Errors
///
/// A sentence that names the first key that is out of range.
pub(super) fn validate(
    extract: ExtractConfig,
    cache: &CacheConfig,
    retention_days: u32,
) -> Result<(), String> {
    if extract.thin_words == 0 || extract.thin_words > 10_000 {
        return Err("extract.thin_words must be between 1 and 10000".to_owned());
    }
    if cache.max_ttl.get() < Duration::from_secs(1) {
        return Err("cache.max_ttl must be at least 1s".to_owned());
    }
    if cache.max_ttl.get() > Duration::from_hours(u64::from(retention_days) * 24) {
        return Err(
            "cache.max_ttl must not be longer than artifacts.retention_days: an entry cannot \
             outlive the result it serves"
                .to_owned(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CacheConfig, ExtractConfig, validate};
    use crate::duration::HumanDuration;

    type Sections = (ExtractConfig, CacheConfig);

    fn check(change: impl FnOnce(&mut Sections), retention_days: u32) -> Result<(), String> {
        let mut sections = Sections::default();
        change(&mut sections);
        validate(sections.0, &sections.1, retention_days)
    }

    #[test]
    fn the_defaults_are_what_the_spec_says_and_valid() {
        let (extract, cache) = Sections::default();
        assert_eq!(extract.thin_words, 80);
        assert_eq!(cache.max_ttl.get(), Duration::from_hours(24));
        assert_eq!(check(|_| {}, 14), Ok(()));
        // An empty section is the defaults, and an unknown key is refused.
        assert_eq!(
            serde_json::from_str::<ExtractConfig>("{}").unwrap(),
            extract
        );
        assert_eq!(serde_json::from_str::<CacheConfig>("{}").unwrap(), cache);
        assert!(serde_json::from_str::<ExtractConfig>(r#"{"words":3}"#).is_err());
        assert!(serde_json::from_str::<CacheConfig>(r#"{"ttl":"1h"}"#).is_err());
    }

    #[test]
    fn every_key_out_of_range_is_named() {
        type Change = fn(&mut Sections);
        let cases: [(Change, &str); 4] = [
            (|sections| sections.0.thin_words = 0, "extract.thin_words"),
            (
                |sections| sections.0.thin_words = 10_001,
                "extract.thin_words",
            ),
            (
                |sections| sections.1.max_ttl = HumanDuration::new(Duration::from_millis(999)),
                "cache.max_ttl",
            ),
            (
                |sections| sections.1.max_ttl = HumanDuration::from_secs(14 * 86_400 + 1),
                "cache.max_ttl",
            ),
        ];
        for (change, key) in cases {
            let said = check(change, 14).unwrap_err();
            assert!(said.starts_with(key), "{said}");
        }
        // The edges are inside.
        let edges: [Change; 3] = [
            |sections| sections.0.thin_words = 1,
            |sections| sections.0.thin_words = 10_000,
            |sections| sections.1.max_ttl = HumanDuration::from_secs(1),
        ];
        for change in edges {
            assert_eq!(check(change, 14), Ok(()));
        }
        // An entry cannot outlive the result it serves: the bound is the
        // retention of results, to the second.
        assert_eq!(
            check(
                |sections| sections.1.max_ttl = HumanDuration::from_secs(86_400),
                1
            ),
            Ok(())
        );
        assert!(
            check(
                |sections| sections.1.max_ttl = HumanDuration::from_secs(86_401),
                1
            )
            .is_err()
        );
    }
}
