//! The consent dialogs a persona answers (spec §10.4, §17; F89, ADR 0018,
//! D56): `policies/consent-dialogs.yaml`, the recognisers of the common
//! consent platforms and a fallback by visible text.
//!
//! The file is data, reloaded with the other policy files. Kage sends what
//! it holds with every human navigation, and with it what is answered at
//! which site ([`SiteConsents`]), so a change takes effect at the next
//! page; the sidecar keeps none of it. A directory without the file recognises no dialog.

use std::collections::BTreeSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::ConsentPolicy;
use crate::duration::HumanDuration;

/// File name of the consent dialogs.
pub const CONSENT_FILE: &str = "consent-dialogs.yaml";
/// Most platforms the file may name (the sidecar contract's bound).
pub const MAX_CONSENT_PLATFORMS: usize = 64;
/// Most sites with an answer of their own a sidecar is told of (the same
/// contract's bound).
pub const MAX_CONSENT_SITES: usize = 1000;
/// Most selectors of one kind a platform may name.
pub const MAX_CONSENT_SELECTORS: usize = 8;
/// Most words or phrases of one kind the fallback may name.
pub const MAX_CONSENT_PHRASES: usize = 256;
/// Longest selector, word or phrase, in UTF-16 units, as the contract counts.
pub const MAX_CONSENT_TEXT: usize = 300;
/// Longest `look`.
pub const MAX_CONSENT_LOOK: Duration = Duration::from_secs(10);
/// `look` where the file does not say.
pub const DEFAULT_CONSENT_LOOK: Duration = Duration::ZERO;
/// The id the fallback by visible text reports; no platform may take it.
pub const CONSENT_TEXT_ID: &str = "text";

/// What a persona answers a consent dialog, by the site that shows it: a
/// visit may end at another site than the one that was asked for (F313).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteConsents {
    /// At every site that `sites` does not name.
    pub elsewhere: ConsentPolicy,
    /// At these hosts and their subdomains; the nearest one counts.
    pub sites: Vec<(String, ConsentPolicy)>,
}

impl SiteConsents {
    /// Whether a dialog is answered anywhere.
    pub fn any_answered(&self) -> bool {
        self.elsewhere != ConsentPolicy::Leave
            || self
                .sites
                .iter()
                .any(|(_, answer)| *answer != ConsentPolicy::Leave)
    }
}

impl Default for SiteConsents {
    /// Every site refuses, as where no policy says anything.
    fn default() -> Self {
        Self {
            elsewhere: ConsentPolicy::Reject,
            sites: Vec::new(),
        }
    }
}

/// Why `consent-dialogs.yaml` is not valid.
#[derive(Debug, thiserror::Error)]
pub enum ConsentError {
    /// The YAML document could not be parsed.
    #[error("consent dialogs: {0}")]
    Parse(String),
    /// A field is out of its bounds.
    #[error("consent dialogs: {scope}: {reason}")]
    Invalid {
        /// The platform, `text` or `look`.
        scope: String,
        /// What is wrong.
        reason: String,
    },
    /// A reload found the file with nothing in it: blank lines, comments,
    /// document markers or a null alone. A writer that truncates the file
    /// before it writes leaves it so for a moment, so a reload keeps the
    /// recognisers in force; clearing them is written `{}` (F311, as F127
    /// has it for `domains.yaml`).
    #[error(
        "consent dialogs: the file is empty; the recognisers in force stay \
         (write `{{}}` to clear them)"
    )]
    EmptyOnReload,
}

/// How one consent platform's dialog is recognised and answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentPlatform {
    /// The name the result and the metric give it.
    pub id: String,
    /// CSS selectors of something that shows the platform is on the page
    /// before its dialog is.
    #[serde(default)]
    pub marker: Vec<String>,
    /// A CSS selector of the element whose open shadow root holds the
    /// dialog; `None`: the document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_host: Option<String>,
    /// CSS selectors of the dialog.
    pub dialog: Vec<String>,
    /// CSS selectors of the control that refuses everything not essential.
    #[serde(default)]
    pub reject: Vec<String>,
    /// CSS selectors of the control that accepts everything.
    #[serde(default)]
    pub accept: Vec<String>,
    /// CSS selectors of the control on the first layer that opens the
    /// settings layer, where a persona that refuses goes when the first
    /// layer shows no refusal (owner, 2026-12-21).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<String>,
    /// CSS selectors of the settings layer itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel: Vec<String>,
    /// CSS selectors of the settings layer's plain refusal ("Reject all").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel_reject: Vec<String>,
    /// CSS selectors of the settings layer's save, clicked only where
    /// `panel` and `choices` are named and every choice of the layer reads
    /// off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel_save: Vec<String>,
    /// CSS selectors of the settings layer's choices for the purposes that
    /// are not essential.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

/// The fallback by visible text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentText {
    /// Words that mark a consent dialog.
    #[serde(default)]
    pub container: Vec<String>,
    /// What the refusing button says.
    #[serde(default)]
    pub reject: Vec<String>,
    /// What the accepting button says.
    #[serde(default)]
    pub accept: Vec<String>,
    /// What the button that opens the settings layer says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<String>,
    /// What the settings layer's refusal of everything not essential says:
    /// only words that say all of it, as a bare "Reject" there is often of
    /// one purpose.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel_reject: Vec<String>,
    /// What the settings layer's save says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub save: Vec<String>,
}

/// The recognisers of `consent-dialogs.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentDialogs {
    /// The longest the persona looks for a dialog a platform's marker
    /// announces, before its first scroll.
    #[serde(default = "default_look")]
    pub look: HumanDuration,
    /// The platforms, looked for in this order.
    #[serde(default)]
    pub platforms: Vec<ConsentPlatform>,
    /// The fallback by visible text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<ConsentText>,
}

const fn default_look() -> HumanDuration {
    HumanDuration::new(DEFAULT_CONSENT_LOOK)
}

impl Default for ConsentDialogs {
    /// No recogniser: what a policy directory without the file holds.
    fn default() -> Self {
        Self {
            look: default_look(),
            platforms: Vec::new(),
            text: None,
        }
    }
}

fn invalid(scope: &str, reason: impl Into<String>) -> ConsentError {
    ConsentError::Invalid {
        scope: scope.to_owned(),
        reason: reason.into(),
    }
}

/// Checks a list of selectors, words or phrases against its bounds.
fn check_list(
    scope: &str,
    field: &str,
    list: &[String],
    most: usize,
    least: usize,
) -> Result<(), ConsentError> {
    if list.len() < least {
        return Err(invalid(scope, format!("{field} names none; it needs one")));
    }
    if list.len() > most {
        return Err(invalid(
            scope,
            format!("{field} names {}; at most {most}", list.len()),
        ));
    }
    for item in list {
        if item.trim().is_empty() {
            return Err(invalid(scope, format!("{field} holds an empty entry")));
        }
        if item.encode_utf16().count() > MAX_CONSENT_TEXT {
            return Err(invalid(
                scope,
                format!("{field} holds an entry longer than {MAX_CONSENT_TEXT} characters"),
            ));
        }
    }
    Ok(())
}

/// Whether an id is one the result can report: lower case letters, digits,
/// `_` and `-`, starting with a letter or digit, at most 40.
fn is_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && id.len() <= 40
        && chars.all(|char| {
            char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_' || char == '-'
        })
}

impl ConsentDialogs {
    /// Parses and validates `consent-dialogs.yaml`.
    ///
    /// # Errors
    ///
    /// Fails when the document is not YAML of this shape, or a field is
    /// outside the bounds the sidecar contract takes.
    pub fn from_yaml(text: &str) -> Result<Self, ConsentError> {
        let dialogs: Self = crate::yaml::from_str(text).map_err(ConsentError::Parse)?;
        dialogs.validate()?;
        Ok(dialogs)
    }

    /// Checks every bound of the sidecar contract, so that a file Kage
    /// takes is one the sidecar takes.
    ///
    /// # Errors
    ///
    /// Fails on the first field out of its bounds.
    pub fn validate(&self) -> Result<(), ConsentError> {
        if self.look.get() > MAX_CONSENT_LOOK {
            return Err(invalid("look", "is longer than 10s"));
        }
        if self.platforms.len() > MAX_CONSENT_PLATFORMS {
            return Err(invalid(
                "platforms",
                format!(
                    "names {}; at most {MAX_CONSENT_PLATFORMS}",
                    self.platforms.len()
                ),
            ));
        }
        let mut seen = BTreeSet::new();
        for platform in &self.platforms {
            let scope = platform.id.as_str();
            if !is_id(scope) {
                return Err(invalid(
                    scope,
                    "an id is lower case letters, digits, `_` and `-`, at most 40",
                ));
            }
            if scope == CONSENT_TEXT_ID {
                return Err(invalid(scope, "`text` is the fallback's id"));
            }
            if !seen.insert(scope) {
                return Err(invalid(scope, "is named twice"));
            }
            check_list(scope, "marker", &platform.marker, MAX_CONSENT_SELECTORS, 0)?;
            check_list(scope, "dialog", &platform.dialog, MAX_CONSENT_SELECTORS, 1)?;
            check_list(scope, "reject", &platform.reject, MAX_CONSENT_SELECTORS, 0)?;
            check_list(scope, "accept", &platform.accept, MAX_CONSENT_SELECTORS, 0)?;
            for (field, list) in [
                ("settings", &platform.settings),
                ("panel", &platform.panel),
                ("panel_reject", &platform.panel_reject),
                ("panel_save", &platform.panel_save),
                ("choices", &platform.choices),
            ] {
                check_list(scope, field, list, MAX_CONSENT_SELECTORS, 0)?;
            }
            if let Some(host) = &platform.shadow_host {
                check_list(scope, "shadow_host", std::slice::from_ref(host), 1, 1)?;
            }
        }
        if let Some(text) = &self.text {
            check_list("text", "container", &text.container, MAX_CONSENT_PHRASES, 0)?;
            check_list("text", "reject", &text.reject, MAX_CONSENT_PHRASES, 0)?;
            check_list("text", "accept", &text.accept, MAX_CONSENT_PHRASES, 0)?;
            check_list("text", "settings", &text.settings, MAX_CONSENT_PHRASES, 0)?;
            check_list(
                "text",
                "panel_reject",
                &text.panel_reject,
                MAX_CONSENT_PHRASES,
                0,
            )?;
            check_list("text", "save", &text.save, MAX_CONSENT_PHRASES, 0)?;
        }
        Ok(())
    }

    /// Whether the YAML document holds nothing: no key, only blank lines,
    /// comments and document markers, or a null (`~`, `null`). Such a file
    /// recognises nothing at start, and a reload never puts it in the place
    /// of recognisers in force (F311).
    pub fn is_empty_document(text: &str) -> bool {
        crate::yaml::is_empty_document(text)
    }

    /// Whether the file recognises no dialog at all.
    pub fn is_empty(&self) -> bool {
        self.platforms.is_empty() && self.text.is_none()
    }

    /// `look` in milliseconds, as the sidecar takes it.
    pub fn look_ms(&self) -> u64 {
        u64::try_from(self.look.get().as_millis()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::time::Duration;

    use super::{CONSENT_FILE, ConsentDialogs, ConsentError, MAX_CONSENT_PLATFORMS};

    const SHIPPED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../policies/consent-dialogs.yaml"
    ));

    #[test]
    fn the_shipped_file_names_the_platforms_of_the_field_round_and_a_fallback() {
        let dialogs = ConsentDialogs::from_yaml(SHIPPED).unwrap();
        assert_eq!(CONSENT_FILE, "consent-dialogs.yaml");
        let ids: Vec<&str> = dialogs
            .platforms
            .iter()
            .map(|platform| platform.id.as_str())
            .collect();
        // The three the field round met (2026-10-29) come first.
        assert_eq!(ids[..3], ["onetrust", "didomi", "usercentrics"]);
        let text = dialogs.text.as_ref().unwrap();
        for phrase in [
            "reject all",
            "alle ablehnen",
            "tout refuser",
            "rifiuta tutto",
        ] {
            assert!(text.reject.iter().any(|said| said == phrase), "{phrase}");
        }
        // Every phrase is written as it is compared: lower case, one space.
        for phrase in text
            .reject
            .iter()
            .chain(&text.accept)
            .chain(&text.container)
            .chain(&text.settings)
            .chain(&text.panel_reject)
            .chain(&text.save)
        {
            assert_eq!(phrase, &phrase.to_lowercase(), "{phrase}");
            assert_eq!(
                phrase,
                &phrase.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
        // A first layer with no refusal: OneTrust's settings layer is
        // written out in full (owner, 2026-12-21), and the fallback has the
        // words of a settings layer.
        let onetrust = &dialogs.platforms[0];
        for list in [
            &onetrust.settings,
            &onetrust.panel,
            &onetrust.panel_reject,
            &onetrust.panel_save,
            &onetrust.choices,
        ] {
            assert_ne!(list, &Vec::<String>::new());
        }
        assert!(text.settings.iter().any(|said| said == "cookie settings"));
        assert!(text.save.iter().any(|said| said == "confirm my choices"));
        // A refusal of the settings layer says that it is of everything: a
        // bare "Reject" there is often of one purpose.
        assert!(text.panel_reject.iter().any(|said| said == "reject all"));
        for phrase in &text.panel_reject {
            assert!(phrase.contains(' '), "{phrase}");
        }
        // No wait for a dialog a marker announces (ADR 0018).
        assert_eq!(dialogs.look.get(), Duration::ZERO);
        assert_eq!(dialogs.look_ms(), 0);
        assert!(!dialogs.is_empty());
    }

    #[test]
    fn an_empty_file_recognises_nothing_and_the_look_defaults() {
        let dialogs = ConsentDialogs::from_yaml("{}").unwrap();
        assert!(dialogs.is_empty());
        assert_eq!(dialogs, ConsentDialogs::default());
        assert_eq!(dialogs.look_ms(), 0);
        assert_eq!(
            ConsentDialogs::from_yaml("look: 2500ms\n")
                .unwrap()
                .look_ms(),
            2500
        );
    }

    fn refused(yaml: &str) -> String {
        match ConsentDialogs::from_yaml(yaml) {
            Err(error) => error.to_string(),
            Ok(dialogs) => panic!("taken: {dialogs:?}"),
        }
    }

    #[test]
    fn refuses_what_the_sidecar_would_refuse() {
        let platform =
            |extra: &str| format!("platforms:\n  - id: one\n    dialog: ['#d']\n{extra}");
        assert!(ConsentDialogs::from_yaml(&platform("")).is_ok());
        assert!(refused("look: 11s\n").contains("look: is longer than 10s"));
        assert!(refused("platforms:\n  - id: one\n    dialog: []\n").contains("dialog names none"));
        assert!(refused("platforms:\n  - id: one\n").contains("dialog"));
        for id in ["One", "a b", "-a", "text", ""] {
            let yaml = format!("platforms:\n  - id: '{id}'\n    dialog: ['#d']\n");
            assert!(ConsentDialogs::from_yaml(&yaml).is_err(), "{id}");
        }
        assert!(
            refused("platforms:\n  - { id: a, dialog: ['#d'] }\n  - { id: a, dialog: ['#e'] }\n")
                .contains("a: is named twice")
        );
        assert!(refused(&platform("    reject: ['']\n")).contains("empty entry"));
        let nine = format!("    accept: [{}]\n", ["'#a'"; 9].join(", "));
        assert!(refused(&platform(&nine)).contains("accept names 9; at most 8"));
        let long = format!("    reject: ['{}']\n", "a".repeat(301));
        assert!(refused(&platform(&long)).contains("longer than 300"));
        // Counted as the sidecar counts: two units for one of these.
        let wide = format!("    reject: ['{}']\n", "\u{1F36A}".repeat(151));
        assert!(refused(&platform(&wide)).contains("longer than 300"));
        assert!(refused(&platform("    shadow_host: ' '\n")).contains("empty entry"));
        assert!(refused(&platform("    frame: '#f'\n")).contains("frame"));
        for field in ["settings", "panel", "panel_reject", "panel_save", "choices"] {
            assert!(
                ConsentDialogs::from_yaml(&platform(&format!("    {field}: ['#x']\n"))).is_ok()
            );
            assert!(
                refused(&platform(&format!("    {field}: ['']\n")))
                    .contains(&format!("{field} holds an empty entry")),
                "{field}"
            );
            let nine = format!("    {field}: [{}]\n", ["'#a'"; 9].join(", "));
            assert!(
                refused(&platform(&nine)).contains("names 9; at most 8"),
                "{field}"
            );
        }
        assert!(refused("text:\n  save: ['']\n").contains("text: save holds an empty entry"));
        assert!(
            refused("text:\n  panel_reject: ['']\n")
                .contains("text: panel_reject holds an empty entry")
        );
        assert!(
            refused("text:\n  settings: ['']\n").contains("text: settings holds an empty entry")
        );
        assert!(refused("text:\n  reject: ['  ']\n").contains("text: reject holds an empty entry"));
        let mut many = String::new();
        for n in 0..=MAX_CONSENT_PLATFORMS {
            writeln!(many, "  - {{ id: p{n}, dialog: ['#d'] }}").unwrap();
        }
        assert!(refused(&format!("platforms:\n{many}")).contains("names 65; at most 64"));
        assert!(matches!(
            ConsentDialogs::from_yaml("platforms: 3\n"),
            Err(ConsentError::Parse(_))
        ));
    }
}
