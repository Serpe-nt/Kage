//! YAML for `kage.yaml`, the policy files and the static proxy list:
//! `serde-saphyr` behind a figment provider of Kage's own (F45), so that
//! the workspace has one YAML parser, written in Rust without `unsafe`,
//! and the `KAGE__SECTION__KEY` layering of figment stays as it is.
//!
//! How a document is read, beyond YAML 1.2's core schema:
//!
//! - only `true` and `false` are booleans (`NO` is Norway);
//! - a key said twice in one mapping is an error with its line and column;
//! - a merge key (`<<`) is an error: nothing of Kage's needs one;
//! - nesting, nodes and the bytes of scalars are bounded ([`budget`]), so a
//!   hostile or broken file is refused at once and in little memory;
//! - a message gives the key, or a line and a column, and never what the
//!   document holds there, which may be a credential ([`problem`], F511);
//! - text that YAML reads as a number (`0123`, `1_000`, `12345`) is written
//!   in quotes where text is expected, and the message says so.

use std::borrow::Cow;

use figment::error::{Actual, Kind};
use figment::value::{Dict, Map};
use figment::{Figment, Metadata, Profile, Provider};
use serde::de::DeserializeOwned;
use serde_saphyr::options::{DuplicateKeyPolicy, MergeKeyPolicy};
use serde_saphyr::{DefaultMessageFormatter, Error as YamlError, MessageFormatter};

/// The deepest a document nests, the top mapping counted.
pub(crate) const MAX_DEPTH: usize = 128;
/// The most nodes (mappings, sequences, scalars) of a document.
pub(crate) const MAX_NODES: usize = 1_000_000;
/// The most bytes of all scalars of a document, aliases replayed.
pub(crate) const MAX_SCALAR_BYTES: usize = 16 * 1024 * 1024;

/// A YAML document as a figment provider. Its top level is a mapping; an
/// empty document is an empty mapping.
#[derive(Debug, Clone)]
pub(crate) struct Yaml {
    document: Dict,
}

impl Yaml {
    /// Reads a document. The error is a message with the line and the column
    /// of what is not YAML as Kage reads it.
    pub(crate) fn read(text: &str) -> Result<Self, String> {
        let document: Option<Dict> = on_a_deep_stack(|| {
            serde_saphyr::from_str_with_options(text, options())
                .map_err(|error| error.render_with_formatter(&WithoutTheText))
        })?;
        Ok(Self {
            document: document.unwrap_or_default(),
        })
    }
}

impl Provider for Yaml {
    fn metadata(&self) -> Metadata {
        Metadata::named("YAML source string")
    }

    fn data(&self) -> Result<Map<Profile, Dict>, figment::Error> {
        Ok(Profile::Default.collect(self.document.clone()))
    }
}

/// Words what is not YAML without a word of the document (F511). What the
/// reader's own wording is taken for is listed: none of these repeats what
/// was read.
struct WithoutTheText;

impl MessageFormatter for WithoutTheText {
    fn format_message<'a>(&self, error: &'a YamlError) -> Cow<'a, str> {
        match error {
            YamlError::DuplicateMappingKey { key: Some(key), .. } if is_a_name(key) => {
                Cow::Owned(format!("the key `{key}` is said twice"))
            }
            YamlError::DuplicateMappingKey { .. } => Cow::Borrowed("a key is said twice"),
            YamlError::UnsupportedTag { .. } => Cow::Borrowed(
                "a tag is not read: text that begins with an exclamation mark is written in quotes",
            ),
            YamlError::NonFiniteFloat { .. } => Cow::Borrowed("a number is too large"),
            YamlError::ExternalMessage { .. }
            | YamlError::Eof { .. }
            | YamlError::MultipleDocuments { .. }
            | YamlError::Unexpected { .. }
            | YamlError::MergeValueNotMapOrSeqOfMaps { .. }
            | YamlError::MergeKeyNotAllowed { .. }
            | YamlError::UnexpectedSequenceEnd { .. }
            | YamlError::UnexpectedMappingEnd { .. }
            | YamlError::InvalidScalar { .. }
            | YamlError::NullIntoString { .. }
            | YamlError::ContainerEndMismatch { .. }
            | YamlError::UnknownAnchor { .. }
            | YamlError::AliasReplayLimitExceeded { .. }
            | YamlError::AliasExpansionLimitExceeded { .. }
            | YamlError::AliasReplayStackDepthExceeded { .. }
            | YamlError::FoldedBlockScalarMustIndentContent { .. }
            | YamlError::IndentationError { .. }
            | YamlError::Budget { .. } => DefaultMessageFormatter.format_message(error),
            // What is wrong where an alias stands is a text only: a bound of the
            // document is numbers, anything else may be a word of it.
            YamlError::AliasError { msg, .. } if msg.starts_with("budget breached: ") => {
                DefaultMessageFormatter.format_message(error)
            }
            _ => Cow::Borrowed("this is not YAML that Kage reads"),
        }
    }
}

/// The stack a document is read on. Reading recurses once per level of
/// nesting, in the parser and in figment, and at [`MAX_DEPTH`] that is more
/// than the 2 MiB a Tokio worker or the policy watcher has (a debug build
/// overflowed it at 120 levels). Reserved, and used only as deep as a
/// document nests.
const STACK_BYTES: usize = 64 * 1024 * 1024;

/// Runs a reading on a thread of its own with [`STACK_BYTES`] of stack. A
/// reading that panicked, or one no thread could be started for, is an
/// error.
fn on_a_deep_stack<T: Send>(read: impl FnOnce() -> Result<T, String> + Send) -> Result<T, String> {
    std::thread::scope(|scope| {
        let Ok(reading) = std::thread::Builder::new()
            .name("kage-yaml".to_owned())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, read)
        else {
            return Err("no thread could be started to read the YAML document".to_owned());
        };
        reading
            .join()
            .unwrap_or_else(|_| Err("the YAML document could not be read".to_owned()))
    })
}

/// The bounds of a document: generous for a policy file of tens of
/// thousands of domains, and far below what would take a second or a
/// gigabyte. Events are bounded above the nodes so that the nodes are what
/// a large file meets.
fn budget() -> Option<serde_saphyr::Budget> {
    serde_saphyr::budget! {
        max_depth: MAX_DEPTH,
        max_nodes: MAX_NODES,
        max_events: 3 * MAX_NODES,
        max_total_scalar_bytes: MAX_SCALAR_BYTES,
    }
}

/// How Kage reads YAML (see the module documentation).
fn options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        budget: budget(),
        duplicate_keys: DuplicateKeyPolicy::Error,
        merge_keys: MergeKeyPolicy::Error,
        strict_booleans: true,
        with_snippet: false,
    }
}

/// What a figment error says, and, where text was expected and YAML read a
/// number or a boolean, that such text is written in quotes.
pub(crate) fn explain(error: figment::Error) -> String {
    explain_from(error, |_| None)
}

/// Whether a key may be said: it reads as a name. A key can hold a value,
/// where a space is missing (`{api_key:…}` is one key in YAML), and then has
/// a character no name has, or is a long run of letters and digits. The place
/// of an entry in a list is one too.
pub(crate) fn is_a_name(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '*'))
        && key.split(['_', '-', '.']).all(|part| part.len() < 32)
        && !(key.len() > 7 && key.bytes().all(|byte| byte.is_ascii_digit()))
}

/// What a value is, never which one.
fn found(actual: &Actual) -> &'static str {
    match actual {
        Actual::Bool(_) => "a boolean",
        Actual::Unsigned(_) | Actual::Signed(_) | Actual::Float(_) => "a number",
        Actual::Char(_) | Actual::Str(_) => "a text",
        Actual::Bytes(_) => "bytes",
        Actual::Unit | Actual::Option => "nothing",
        Actual::Seq | Actual::TupleVariant => "a list",
        Actual::Map | Actual::StructVariant => "a section",
        Actual::NewtypeStruct
        | Actual::Enum
        | Actual::UnitVariant
        | Actual::NewtypeVariant
        | Actual::Other(_) => "a value",
    }
}

/// What a type expects, in the words of a document and not of Rust.
fn wanted(expected: &str) -> &str {
    match expected {
        "a map" | "map" => "a section",
        "a sequence" => "a list",
        "a string" | "string" => "a text",
        "a boolean" => "true or false",
        "path string" => "a path",
        "u8" => "a whole number from 0 to 255",
        "u16" => "a whole number from 0 to 65535",
        "u32" => "a whole number from 0 to 4294967295",
        "u64" | "u128" | "usize" => "a whole number, not below 0",
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" => "a whole number",
        "f32" | "f64" => "a number",
        _ if expected.starts_with("struct ") || expected.contains("tagged enum ") => "a section",
        _ if expected.starts_with("enum ") => "one of the names it takes",
        _ => expected,
    }
}

/// The names a refusal offers instead of the one given.
fn one_of(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    quoted.join(", ")
}

/// The messages of the standard library's own types, which say nothing of
/// what they were given.
const PLAIN_MESSAGES: [&str; 6] = [
    "invalid IP address syntax",
    "invalid IPv4 address syntax",
    "invalid IPv6 address syntax",
    "invalid socket address syntax",
    "invalid IPv4 socket address syntax",
    "invalid IPv6 socket address syntax",
];

/// What is wrong with a value, never the value: a key without the space
/// after its colon makes a secret part of a text, and a refusal goes to the
/// log (F511). Every kind is worded here, so that a new one does not compile
/// before it is thought of. A type of Kage's that refuses a value gives it
/// to `invalid_value`; a message of its own is not said.
fn problem(kind: &Kind) -> String {
    match kind {
        Kind::Message(message) if PLAIN_MESSAGES.contains(&message.as_str()) => message.clone(),
        Kind::Message(_) => "not a value this key takes".to_owned(),
        Kind::InvalidType(actual, expected) | Kind::InvalidValue(actual, expected) => {
            format!("found {}, expected {}", found(actual), wanted(expected))
        }
        Kind::InvalidLength(_, expected) => {
            format!(
                "found another number of entries, expected {}",
                wanted(expected)
            )
        }
        Kind::UnknownVariant(_, names) => {
            format!("found another name, expected one of {}", one_of(names))
        }
        Kind::UnknownField(_, names) => {
            format!("unknown key, expected one of {}", one_of(names))
        }
        Kind::MissingField(name) => format!("missing field `{name}`"),
        Kind::DuplicateField(name) => format!("duplicate field `{name}`"),
        Kind::ISizeOutOfRange(_) | Kind::USizeOutOfRange(_) => {
            "found a number that is out of range".to_owned()
        }
        Kind::Unsupported(actual) => format!("found {}, which is not read here", found(actual)),
        Kind::UnsupportedKey(actual, expected) => format!(
            "found {} as a key, expected {}",
            found(actual),
            wanted(expected)
        ),
    }
}

/// The key a problem is at, as the document writes it. An unknown key inside
/// a value of several forms is not in the error's own path.
fn place(error: &figment::Error) -> String {
    let mut keys: Vec<&str> = error.path.iter().map(String::as_str).collect();
    if let Kind::UnknownField(name, _) = &error.kind
        && keys.last() != Some(&name.as_str())
    {
        keys.push(name);
    }
    let said: Vec<&str> = keys
        .into_iter()
        .map(|key| if is_a_name(key) { key } else { "(no name)" })
        .collect();
    said.join(".")
}

/// What a figment error says, each problem as `key: what`, the key as the
/// document writes it (no figment profile in front of it), and where
/// `origin` knows it, where the value came from: an environment variable,
/// a file. Never the provider's own name, which is a Rust type's or "YAML
/// source string" (QA round four, api-03), and never the value ([`problem`]).
/// Where text was expected and YAML read a number or a boolean, the message
/// says such text is written in quotes.
pub(crate) fn explain_from(
    error: figment::Error,
    origin: impl Fn(&[String]) -> Option<String>,
) -> String {
    let mut read_as_text = false;
    let mut problems = Vec::new();
    for one in error {
        read_as_text |= matches!(
            &one.kind,
            Kind::InvalidType(
                Actual::Float(_) | Actual::Signed(_) | Actual::Unsigned(_) | Actual::Bool(_),
                expected,
            ) if expected.contains("string")
        );
        let key = place(&one);
        let mut said = problem(&one.kind);
        if !key.is_empty() {
            said = format!("{key}: {said}");
        }
        if let Some(from) = origin(&one.path) {
            said = format!("{said} (from {from})");
        }
        problems.push(said);
    }
    let text = problems.join("; ");
    if read_as_text {
        format!(
            "{text}; text that YAML reads as a number or a boolean is written in quotes, \
             as in \"0123\""
        )
    } else {
        text
    }
}

/// Whether a YAML document holds nothing: no node, or a null one (an
/// empty file, comments and document markers alone, `~`, `null`). A text
/// that does not parse is not empty: reading it says what is wrong.
pub(crate) fn is_empty_document(text: &str) -> bool {
    on_a_deep_stack(|| {
        serde_saphyr::from_str_with_options::<Option<serde::de::IgnoredAny>>(text, options())
            .map_err(|error| error.to_string())
    })
    .is_ok_and(|document| document.is_none())
}

/// Parses a YAML document into `T`. The error is a message that names the
/// offending key, or the line and column of what is not YAML.
pub(crate) fn from_str<T: DeserializeOwned + Send>(text: &str) -> Result<T, String> {
    let document = Yaml::read(text)?;
    on_a_deep_stack(|| Figment::from(document).extract().map_err(explain))
}

/// The same for a document that is one list, `list`, of entries that hold
/// credentials: the message names the entry by its number, from 1, and the
/// key. A key the entry does not take is not said, since it may be a
/// credential whose own key was left out.
pub(crate) fn entries_from_str<T: DeserializeOwned + Send>(
    text: &str,
    list: &str,
) -> Result<T, String> {
    let document = Yaml::read(text)?;
    on_a_deep_stack(|| {
        Figment::from(document)
            .extract()
            .map_err(|error| in_an_entry(&error, list))
    })
}

/// What is wrong in a document of one list, and where.
fn in_an_entry(error: &figment::Error, list: &str) -> String {
    let what = problem(&error.kind);
    let mut keys: Vec<&str> = error.path.iter().map(String::as_str).collect();
    if let Kind::UnknownField(name, _) = &error.kind
        && keys.last() == Some(&name.as_str())
    {
        keys.pop();
    }
    let mut keys = keys.into_iter();
    if keys.next() != Some(list) {
        return what;
    }
    let Some(entry) = keys.next().and_then(|index| index.parse::<usize>().ok()) else {
        return format!("{list}: {what}");
    };
    let mut said = format!("entry {}: ", entry.saturating_add(1));
    for key in keys {
        said.push_str(key);
        said.push_str(": ");
    }
    said + &what
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    use figment::error::{Actual, Kind};
    use serde::Deserialize;
    use serde_json::{Value, json};

    use super::{explain, from_str};
    use crate::config::ClockTime;
    use crate::domain::{CountryCode, Level};
    use crate::duration::HumanDuration;
    use crate::outcome::Vendor;

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct Sample {
        name: String,
        countries: Vec<String>,
        hosts: BTreeMap<String, u32>,
    }

    #[test]
    fn parses_maps_with_dotted_keys_and_norway() {
        let sample: Sample = from_str(
            "name: demo\ncountries: [NO, DE]\nhosts:\n  \"example.org\": 1\n  api.example.org: 2\n",
        )
        .unwrap();

        assert_eq!(sample.name, "demo");
        // YAML 1.1 would read NO as `false`.
        assert_eq!(sample.countries, ["NO", "DE"]);
        assert_eq!(sample.hosts["example.org"], 1);
        assert_eq!(sample.hosts["api.example.org"], 2);
    }

    #[test]
    fn errors_name_the_problem() {
        let unknown =
            from_str::<Sample>("name: x\ncountries: []\nhosts: {}\nextra: 1\n").unwrap_err();
        assert!(unknown.contains("extra"), "{unknown}");
        // Nothing of figment's inside: no provider's name, no profile (QA
        // round four, api-03).
        assert!(!unknown.contains("YAML source string"), "{unknown}");
        assert!(!unknown.contains("default."), "{unknown}");

        let missing = from_str::<Sample>("name: x\n").unwrap_err();
        assert!(missing.contains("countries"), "{missing}");
        // A nested key is named by its path, as the document writes it.
        let nested =
            from_str::<Sample>("name: x\ncountries: []\nhosts: {a.example: x}\n").unwrap_err();
        assert!(nested.starts_with("hosts.a.example: "), "{nested}");

        assert!(from_str::<Sample>("name: [unclosed").is_err());
        assert!(from_str::<Sample>("").is_err());
    }

    // The choices of F45, each pinned. Every one of them is a change from
    // the reading of `serde_yaml` before it.

    #[test]
    fn a_key_said_twice_is_an_error_that_says_where() {
        let said = from_str::<BTreeMap<String, u32>>("a: 1\nb: 2\na: 3\n").unwrap_err();
        assert!(said.contains("line 3"), "{said}");
        // Nested and in a flow mapping too.
        assert!(from_str::<BTreeMap<String, Value>>("x:\n  a: 1\n  a: 2\n").is_err());
        assert!(from_str::<BTreeMap<String, Value>>("x: {a: 1, a: 2}\n").is_err());
    }

    #[test]
    fn a_merge_key_is_refused() {
        let said =
            from_str::<BTreeMap<String, Value>>("base: &b {x: 1}\nother:\n  <<: *b\n").unwrap_err();
        assert!(said.contains("line 3"), "{said}");
        // An alias by itself is fine.
        let read: BTreeMap<String, Value> = from_str("base: &b {x: 1}\nother: *b\n").unwrap();
        assert_eq!(read["other"], json!({ "x": 1 }));
    }

    #[test]
    fn text_that_reads_as_a_number_is_written_in_quotes_and_the_message_says_so() {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Login {
            #[allow(dead_code)]
            password: String,
        }
        // A number too large for any float is refused where it stands, and
        // never read as the text `.inf`.
        let said = from_str::<Login>("password: 1e400\n").unwrap_err();
        assert!(said.contains("line 1"), "{said}");
        assert!(from_str::<Login>("password: \"1e400\"\n").is_ok());
        for written in ["0123456", "007", "1_000", "12345"] {
            let said = from_str::<Login>(&format!("password: {written}\n")).unwrap_err();
            assert!(said.contains("password"), "{written}: {said}");
            assert!(said.contains("in quotes"), "{written}: {said}");
            assert!(from_str::<Login>(&format!("password: \"{written}\"\n")).is_ok());
        }
        // Booleans are `true` and `false` only: `yes` and `NO` are text.
        assert!(from_str::<Login>("password: yes\n").is_ok());
        assert!(from_str::<Login>("password: true\n").is_err());
    }

    #[test]
    fn nesting_and_size_are_bounded_and_answered_at_once() {
        let nested = |depth: usize| format!("x: {}1{}\n", "[".repeat(depth), "]".repeat(depth));
        assert!(from_str::<BTreeMap<String, Value>>(&nested(120)).is_ok());
        assert!(from_str::<BTreeMap<String, Value>>(&nested(130)).is_err());
        let started = Instant::now();
        assert!(from_str::<BTreeMap<String, Value>>(&nested(100_000)).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        // 16 MiB of text, keys counted: one key of a byte and its value.
        let text = |bytes: usize| format!("x: \"{}\"\n", "x".repeat(bytes - 1));
        assert!(from_str::<BTreeMap<String, Value>>(&text(16 * 1024 * 1024)).is_ok());
        let said = from_str::<BTreeMap<String, Value>>(&text(16 * 1024 * 1024 + 1)).unwrap_err();
        assert!(said.contains("ScalarBytes"), "{said}");
        // One string of 100 KiB repeated by aliases to more than 16 MiB.
        let mut amplified = format!("big: &big \"{}\"\nmany: [", "x".repeat(100 * 1024));
        amplified.push_str(&vec!["*big"; 200].join(", "));
        amplified.push_str("]\n");
        let said = from_str::<BTreeMap<String, Value>>(&amplified).unwrap_err();
        assert!(said.contains("ScalarBytes"), "{said}");
        // Nine levels of ten aliases each, a billion strings: refused for the
        // events it would replay.
        let laughs: String = std::iter::once("a0: &a0 \"lol\"\n".to_owned())
            .chain((1..=9).map(|level| {
                let below = vec![format!("*a{}", level - 1); 10].join(", ");
                format!("a{level}: &a{level} [{below}]\n")
            }))
            .collect();
        let said = from_str::<BTreeMap<String, Value>>(&laughs).unwrap_err();
        assert!(said.contains("RecordedAnchorEvents"), "{said}");
    }

    #[test]
    fn a_message_never_quotes_the_document() {
        let said =
            from_str::<BTreeMap<String, Value>>("username: alice\npassword: hunter2\nbroken: [\n")
                .unwrap_err();
        assert!(
            !said.contains("hunter2") && !said.contains("alice"),
            "{said}"
        );
        assert!(said.contains("line"), "{said}");
    }

    #[test]
    fn no_kind_of_refusal_repeats_the_value() {
        // F511: one of every kind there is, whether a document reaches it.
        let text = || "hunter2".to_owned();
        let given = [
            Actual::Bool(true),
            Actual::Unsigned(411_122_223),
            Actual::Signed(-411_122_223),
            Actual::Float(411_122_223.5),
            Actual::Char('\u{7ed}'),
            Actual::Str(text()),
            Actual::Bytes(b"hunter2".to_vec()),
            Actual::Unit,
            Actual::Seq,
            Actual::Map,
            Actual::Other(text()),
        ];
        let mut kinds = vec![
            Kind::Message(text()),
            Kind::InvalidLength(411_122_223, "a sequence".to_owned()),
            Kind::UnknownVariant(text(), &["keep", "strip"]),
            Kind::UnknownField("api_key:hunter2".to_owned(), &["api_key"]),
            Kind::ISizeOutOfRange(-411_122_223),
            Kind::USizeOutOfRange(411_122_223),
        ];
        for actual in given {
            kinds.push(Kind::InvalidType(
                actual.clone(),
                "struct Sample".to_owned(),
            ));
            kinds.push(Kind::InvalidValue(actual.clone(), "u16".to_owned()));
            kinds.push(Kind::Unsupported(actual.clone()));
            kinds.push(Kind::UnsupportedKey(actual, "string".into()));
        }
        for kind in kinds {
            let mut error = figment::Error::from(kind.clone());
            error.path = vec!["webshare".to_owned()];
            let said = explain(error);
            assert!(said.starts_with("webshare"), "{kind:?}: {said}");
            for value in ["hunter2", "411", "true", "\u{7ed}", "104", "Sample"] {
                assert!(!said.contains(value), "{kind:?}: {said}");
            }
        }
        // What helps is still said.
        let said = |kind: Kind| explain(figment::Error::from(kind));
        assert_eq!(
            said(Kind::InvalidType(
                Actual::Str(text()),
                "struct Sample".to_owned()
            )),
            "found a text, expected a section"
        );
        assert_eq!(
            said(Kind::UnknownVariant(text(), &["keep", "strip"])),
            "found another name, expected one of `keep`, `strip`"
        );
        assert_eq!(
            said(Kind::UnknownField("extra".to_owned(), &["name"])),
            "extra: unknown key, expected one of `name`"
        );
        assert_eq!(
            said(Kind::Message("invalid IP address syntax".to_owned())),
            "invalid IP address syntax"
        );
    }

    #[test]
    fn a_type_of_kages_own_does_not_repeat_what_it_refuses() {
        fn refused<T: serde::de::DeserializeOwned + Send + std::fmt::Debug>(value: &str) -> String {
            let said = from_str::<BTreeMap<String, T>>(&format!("x: {value}\n")).unwrap_err();
            assert!(!said.contains(value), "{said}");
            said
        }
        assert!(refused::<HumanDuration>("hunter2").contains("expected a duration such as"));
        assert!(refused::<HumanDuration>("4111").contains("expected a duration such as"));
        assert!(refused::<HumanDuration>("-4111").contains("expected a duration such as"));
        assert!(refused::<HumanDuration>("4111d").contains("at most 3650d"));
        assert!(refused::<CountryCode>("hunter2").contains("a two-letter country code"));
        assert!(refused::<ClockTime>("hunter2").contains("a time of day written as HH:MM"));
        assert!(refused::<Level>("4111").contains("a level: 0, 1, 2 or 3"));
        assert!(refused::<Vendor>("Hunter2").contains("a lowercase slug"));
    }

    #[test]
    fn a_message_about_the_yaml_itself_holds_no_word_of_it() {
        // The whole document is one text: a missing space at its top.
        for text in ["password:hunter2\n", "\"hunter2:x\": 1\n\"hunter2:x\": 2\n"] {
            let said = from_str::<BTreeMap<String, Value>>(text).unwrap_err();
            assert!(!said.contains("hunter2"), "{said}");
            assert!(said.contains("line"), "{said}");
        }
        // A key that is a name is said.
        let twice = from_str::<BTreeMap<String, u32>>("a: 1\na: 3\n").unwrap_err();
        assert!(twice.contains("the key `a` is said twice"), "{twice}");
        // Whatever the reader makes of a tag, it is not repeated.
        if let Err(said) = from_str::<BTreeMap<String, String>>("password: !hunter2 x\n") {
            assert!(!said.contains("hunter2"), "{said}");
        }
    }

    #[test]
    fn a_byte_order_mark_and_windows_line_ends_are_read() {
        let read: BTreeMap<String, u32> = from_str("\u{feff}a: 1\r\nb: 2\r\n").unwrap();
        assert_eq!(read.len(), 2);
        // An empty document is an empty mapping.
        assert_eq!(
            from_str::<BTreeMap<String, u32>>("# nothing\n")
                .unwrap()
                .len(),
            0
        );
    }
}
