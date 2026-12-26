//! Configuration of the `list_url` provider (spec §7.1, F70): proxy lists a
//! vendor serves at a URL, one source per URL, each with what the operator
//! declares about its proxies.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::declared;
use super::proxies::StaticProxy;
use crate::domain::CountryCode;
use crate::duration::HumanDuration;
use crate::secret::Secret;

/// Longest name of a source.
const MAX_NAME: usize = 64;

/// The proxy lists served at a URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListUrlConfig {
    /// The sources, a YAML document ([`ListSource::parse_all`]). A secret,
    /// because a list's URL usually holds the token that opens it:
    /// `KAGE__LIST_URL__SOURCES`, or a file named by
    /// `KAGE__LIST_URL__SOURCES_FILE`, read at start.
    #[serde(default)]
    pub sources: Option<Secret>,
    /// Requests one source gets a minute at most, whatever asks for a sync.
    /// At least 2, so that a read that failed can be tried again.
    #[serde(default = "default_requests_per_minute")]
    pub requests_per_minute: u32,
    /// Timeout of one request for a list, its body included.
    #[serde(default = "default_timeout")]
    pub timeout: HumanDuration,
    /// Largest list that is read, in bytes; a longer
    /// one is an error and changes nothing.
    #[serde(default = "default_max_bytes")]
    pub max_bytes: usize,
}

const fn default_requests_per_minute() -> u32 {
    6
}

const fn default_timeout() -> HumanDuration {
    HumanDuration::from_secs(30)
}

/// About 20 000 lines.
const fn default_max_bytes() -> usize {
    1024 * 1024
}

impl Default for ListUrlConfig {
    fn default() -> Self {
        Self {
            sources: None,
            requests_per_minute: default_requests_per_minute(),
            timeout: default_timeout(),
            max_bytes: default_max_bytes(),
        }
    }
}

/// One list and what the operator declares about every proxy in it
/// (ADR 0013).
#[derive(Debug, Clone)]
pub struct ListSource {
    /// Its name in logs, alerts and errors, where the URL never stands.
    pub name: String,
    /// Where the list is read. Usually holds a token.
    pub url: Secret,
    /// The country of its proxies' exits; without one they are plain exits.
    pub country: Option<CountryCode>,
    /// The locale of their personas; the country's primary language when
    /// unset.
    pub locale: Option<String>,
    /// The IANA time zone of their personas.
    pub timezone: Option<String>,
    /// Their city, informational.
    pub city: Option<String>,
}

/// Why the sources, or a list one of them served, were rejected. The
/// message names the source and the rule, never a URL or a list's content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ListSourceError(String);

/// The YAML form of the sources.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcesDocument {
    sources: Vec<SourceEntry>,
}

/// The YAML form of one source.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceEntry {
    name: String,
    url: String,
    /// Read as text, so that a wrong one is named by its entry and field.
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    locale: Option<String>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    city: Option<String>,
}

impl ListSource {
    /// Parses the sources:
    ///
    /// ```yaml
    /// sources:
    ///   - name: vienna
    ///     url: https://vendor.example/lists/9?token=…
    ///     country: AT
    ///     locale: de-AT
    ///     timezone: Europe/Vienna
    ///     city: Vienna
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on a document of another form, no source at all, a name that
    /// is repeated or not made of letters, digits, `-` and `_`, a URL that
    /// is not `https`, holds a login or is named twice, and a declaration
    /// no persona can be made from.
    pub fn parse_all(text: &str) -> Result<Vec<Self>, ListSourceError> {
        let read = crate::yaml::entries_from_str(text, "sources");
        let document: SourcesDocument = read.map_err(|why| {
            ListSourceError(format!(
                "list_url.sources: {why}; it must be `sources:` with a list of entries that \
                 have name and url, and optionally country, locale, timezone and city"
            ))
        })?;
        if document.sources.is_empty() {
            return Err(ListSourceError(
                "list_url.sources names no source".to_owned(),
            ));
        }
        let mut sources: Vec<Self> = Vec::with_capacity(document.sources.len());
        for (index, entry) in document.sources.into_iter().enumerate() {
            let source = Self::checked(index + 1, entry)?;
            if sources.iter().any(|other| other.name == source.name) {
                return Err(ListSourceError(format!(
                    "list_url.sources: entry {} repeats the name of an earlier one",
                    index + 1
                )));
            }
            if sources
                .iter()
                .any(|other| other.url.expose() == source.url.expose())
            {
                return Err(ListSourceError(format!(
                    "list_url.sources: entry {} repeats the url of an earlier one",
                    index + 1
                )));
            }
            sources.push(source);
        }
        Ok(sources)
    }

    fn checked(position: usize, entry: SourceEntry) -> Result<Self, ListSourceError> {
        let problem =
            |what: &str| ListSourceError(format!("list_url.sources: entry {position}: {what}"));
        // The name is logged, so it can hold no URL.
        if entry.name.is_empty()
            || entry.name.len() > MAX_NAME
            || !entry
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(problem(
                "the name must be 1 to 64 letters, digits, dashes and underscores",
            ));
        }
        let url = url::Url::parse(entry.url.trim()).map_err(|_| problem("the url is not a URL"))?;
        if url.scheme() != "https" || url.host_str().is_none() {
            return Err(problem(
                "the url must be https: it opens the list, and the list holds the proxies' logins",
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(problem("the url must not hold a user name or a password"));
        }
        let country = entry.country.as_deref().map(CountryCode::new).transpose();
        let country = country.map_err(|_| {
            problem("the country must be a two-letter code (ISO 3166-1), for example AT")
        })?;
        let filled = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
        let locale = filled(entry.locale).map(|tag| super::proxies::normalize_locale(&tag));
        let timezone = filled(entry.timezone);
        declared::check(country, locale.as_deref(), timezone.as_deref(), &|field| {
            format!("list_url.sources: entry {position}: {field}")
        })
        .map_err(ListSourceError)?;
        Ok(Self {
            name: entry.name,
            url: Secret::new(url.as_str()),
            country,
            locale,
            timezone,
            city: filled(entry.city),
        })
    }

    /// The proxies of the list this source served, each with what the
    /// source declares: one per line, `host:port:username:password`, or
    /// `host:port` for a proxy that takes no login, as in the declared
    /// list ([`StaticProxy::parse_list`]).
    ///
    /// # Errors
    ///
    /// Fails on a malformed line, on a line with a country of its own (the
    /// source's declaration holds for all), and on a list without a proxy,
    /// which is never the operator's wish.
    pub fn proxies(&self, text: &str) -> Result<Vec<StaticProxy>, ListSourceError> {
        let problem = |what: &str| ListSourceError(format!("the list {}: {what}", self.name));
        // A byte order mark is no part of the first host.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut proxies =
            StaticProxy::parse_lines(text).map_err(|error| problem(error.reason()))?;
        if proxies.is_empty() {
            return Err(problem("it names no proxy"));
        }
        for (index, proxy) in proxies.iter_mut().enumerate() {
            if proxy.country.is_some() {
                return Err(problem(&format!(
                    "proxy {} has a country of its own; the source declares it for all of them",
                    index + 1
                )));
            }
            proxy.country = self.country;
            proxy.locale.clone_from(&self.locale);
            proxy.timezone.clone_from(&self.timezone);
            proxy.city.clone_from(&self.city);
        }
        Ok(proxies)
    }
}

/// Checks the section; returns the first problem as a message.
pub(super) fn validate(config: &ListUrlConfig) -> Result<(), String> {
    if !(2..=60).contains(&config.requests_per_minute) {
        return Err("list_url.requests_per_minute must be between 2 and 60".to_owned());
    }
    if config.timeout.get() < Duration::from_secs(1) {
        return Err("list_url.timeout must be at least 1s".to_owned());
    }
    if !(1024..=16 * 1024 * 1024).contains(&config.max_bytes) {
        return Err("list_url.max_bytes must be between 1024 and 16777216".to_owned());
    }
    if let Some(sources) = &config.sources {
        ListSource::parse_all(sources.expose()).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ListSource, ListUrlConfig, validate};
    use crate::duration::HumanDuration;
    use crate::secret::Secret;

    const SOURCES: &str = "sources:\n  \
        - name: vienna\n    url: https://vendor.example/list?opens=hidden-a\n    \
          country: AT\n    locale: DE-at\n    timezone: Europe/Vienna\n    city: Vienna\n  \
        - name: exits_2\n    url: ' https://vendor.example/list?opens=hidden-b '\n";

    #[test]
    fn a_source_is_a_url_and_what_is_declared_of_its_proxies() {
        let sources = ListSource::parse_all(SOURCES).unwrap();
        assert_eq!(sources.len(), 2);
        let vienna = &sources[0];
        assert_eq!(vienna.name, "vienna");
        assert_eq!(
            vienna.url.expose(),
            "https://vendor.example/list?opens=hidden-a"
        );
        let proxies = vienna
            .proxies(
                "\u{feff}# made up\r\n198.51.100.1:8080:user:pass\r\n\r\n198.51.100.2:8080\r\n",
            )
            .unwrap();
        assert_eq!(proxies.len(), 2);
        assert_eq!(proxies[0].id, "198.51.100.1:8080");
        assert_eq!(proxies[0].password.expose(), "pass");
        assert!(proxies[1].username.is_empty());
        for proxy in &proxies {
            assert_eq!(proxy.country.unwrap().as_str(), "AT");
            assert_eq!(proxy.locale.as_deref(), Some("de-AT"));
            assert_eq!(proxy.timezone.as_deref(), Some("Europe/Vienna"));
            assert_eq!(proxy.city.as_deref(), Some("Vienna"));
        }
        let plain = sources[1].proxies("198.51.100.3:8080").unwrap();
        assert_eq!(plain[0].country, None);
    }

    #[test]
    fn malformed_sources_are_rejected_without_quoting_them() {
        let entry = |rest: &str| format!("sources:\n  - {rest}\n");
        let two = |first: &str, second: &str| {
            format!(
                "sources:\n  - {{name: {first}, url: 'https://v.example/hidden'}}\n  \
                 - {{name: {second}, url: 'https://v.example/hidden'}}\n"
            )
        };
        for (text, said) in [
            ("https://v.example/hidden".to_owned(), "must be `sources:`"),
            ("sources: []".to_owned(), "names no source"),
            (entry("{name: a}"), "entry 1: missing field `url`"),
            (
                entry("{name: a, url: 'https://v.example/hidden', key: x}"),
                "entry 1: unknown key",
            ),
            (
                entry("{name: a, 'https://v.example/hidden': }"),
                "entry 1: unknown key",
            ),
            (
                entry("{name: 'https://v.example/hidden', url: 'https://v.example/hidden'}"),
                "entry 1: the name must be",
            ),
            (
                entry("{name: '', url: 'https://v.example/hidden'}"),
                "name must be",
            ),
            (entry("{name: a, url: 'v.example/hidden'}"), "not a URL"),
            (
                entry("{name: a, url: 'http://v.example/hidden'}"),
                "must be https",
            ),
            (
                entry("{name: a, url: 'http://localhost/hidden'}"),
                "must be https",
            ),
            (
                entry("{name: a, url: 'https://hidden:x@v.example/'}"),
                "user name or a password",
            ),
            (
                entry("{name: a, url: 'https://v.example/hidden', country: DE, timezone: Mars/X}"),
                "entry 1: timezone",
            ),
            (
                entry("{name: a, url: 'https://v.example/hidden', country: Austria}"),
                "entry 1: the country must be",
            ),
            (two("a", "a"), "entry 2 repeats the name"),
            (two("a", "b"), "entry 2 repeats the url"),
        ] {
            let error = ListSource::parse_all(&text).unwrap_err().to_string();
            assert!(error.contains(said), "{text}: {error}");
            assert!(!error.contains("hidden"), "{error}");
        }
    }

    #[test]
    fn a_list_that_is_not_one_is_rejected_without_quoting_it() {
        let source = &ListSource::parse_all(SOURCES).unwrap()[0];
        for (text, said) in [
            ("", "the list vienna: it names no proxy"),
            ("# nothing today\n", "names no proxy"),
            (
                "<html><body>hidden</body></html>",
                "the list vienna: line 1",
            ),
            ("proxies:\n  - url: http://hidden:p@h.example:1\n", "line 1"),
            ("198.51.100.1:80:hidden", "line 1"),
            (
                "198.51.100.1:80:u:hidden\n198.51.100.2:80:u:hidden:DE",
                "proxy 2 has a country",
            ),
        ] {
            let error = source.proxies(text).unwrap_err().to_string();
            assert!(error.contains(said), "{text}: {error}");
            assert!(!error.contains("hidden"), "{error}");
        }
    }

    #[test]
    fn the_section_is_checked() {
        let with = |change: fn(&mut ListUrlConfig)| {
            let mut config = ListUrlConfig::default();
            change(&mut config);
            validate(&config)
        };
        assert_eq!(with(|_| ()), Ok(()));
        assert_eq!(
            with(|config| config.sources = Some(Secret::new(SOURCES))),
            Ok(())
        );
        let refused = |said: &str, change: fn(&mut ListUrlConfig)| {
            let error = with(change).unwrap_err();
            assert!(error.starts_with(said), "{error}");
            assert!(!error.contains("hidden"), "{error}");
        };
        refused("list_url.timeout", |config| {
            config.timeout = HumanDuration::from_secs(0);
        });
        refused("list_url.requests_per_minute", |config| {
            config.requests_per_minute = 1;
        });
        refused("list_url.max_bytes", |config| config.max_bytes = 10);
        refused("list_url.max_bytes", |config| config.max_bytes = usize::MAX);
        refused("list_url.sources", |config| {
            config.sources = Some(Secret::new("hidden"));
        });
    }
}
