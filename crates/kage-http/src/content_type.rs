//! What a response's `Content-Type` says, as the browsers read it (spec §9,
//! F567): every line of it and every item of a list in one, merged as the
//! Fetch standard extracts a MIME type.
//!
//! The last item that is a media type counts. Its `charset` is the first one
//! it has, known or not; an item of the same type without one keeps the
//! `charset` of the item before it.

use std::borrow::Cow;
use std::fmt;

use kage_core::domain::Header;

/// A media type and the `charset` that came with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaType {
    /// `text/html`, lower case.
    pub essence: String,
    /// The label as written, whether or not an encoding has that name.
    pub charset: Option<String>,
}

impl fmt::Display for MediaType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.essence)?;
        let Some(charset) = &self.charset else {
            return Ok(());
        };
        let bare = !charset.is_empty()
            && charset
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:+".contains(&byte));
        if bare {
            return write!(f, "; charset={charset}");
        }
        let escaped = charset.replace('\\', "\\\\").replace('"', "\\\"");
        write!(f, "; charset=\"{escaped}\"")
    }
}

/// The `Content-Type` a browser reads a response by: its one line as sent,
/// and of several lines, or a list in one, what they come to. `None` without
/// a line.
pub fn content_type_of(headers: &[Header]) -> Option<Cow<'_, str>> {
    let lines: Vec<&str> = headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("content-type"))
        .map(|header| header.value.as_str())
        .collect();
    of_lines(&lines)
}

/// [`content_type_of`] of the values alone, for headers of another type.
pub fn of_lines<'a>(lines: &[&'a str]) -> Option<Cow<'a, str>> {
    let first = *lines.first()?;
    if lines.len() == 1 && !first.contains(',') {
        return Some(Cow::Borrowed(first));
    }
    // Nothing in it is a media type: the first line, for what it is worth.
    Some(
        merged(&lines.join(","))
            .map_or(Cow::Borrowed(first), |media| Cow::Owned(media.to_string())),
    )
}

/// What the items of a `Content-Type` come to; `None` when none of them is a
/// media type.
pub(crate) fn merged(value: &str) -> Option<MediaType> {
    let mut found: Option<MediaType> = None;
    for item in items(value) {
        let (essence, parameters) = item.split_once(';').unwrap_or((item, ""));
        let essence = essence.trim().to_ascii_lowercase();
        if !essence.contains('/') || essence == "*/*" {
            continue;
        }
        let charset = charset_in(parameters);
        match &mut found {
            Some(kept) if kept.essence == essence => {
                if charset.is_some() {
                    kept.charset = charset;
                }
            }
            _ => found = Some(MediaType { essence, charset }),
        }
    }
    found
}

/// The items of a list; a comma inside quotes parts none.
fn items(value: &str) -> impl Iterator<Item = &str> {
    let (mut quoted, mut escaped) = (false, false);
    value.split(move |letter| {
        if escaped {
            escaped = false;
            return false;
        }
        match letter {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ => return letter == ',' && !quoted,
        }
        false
    })
}

/// The first `charset` of a media type's parameters. One without a value is
/// none; one whose value names no encoding is the first all the same.
pub(crate) fn charset_in(parameters: &str) -> Option<String> {
    let mut rest = parameters;
    loop {
        let at = rest.find([';', '='])?;
        let (name, after) = (&rest[..at], &rest[at + 1..]);
        if rest[at..].starts_with(';') {
            rest = after;
            continue;
        }
        let after = after.trim_start();
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let (value, next) = unquoted(quoted);
            (Some(value), next)
        } else {
            let (value, next) = after.split_once(';').unwrap_or((after, ""));
            let value = value.trim();
            ((!value.is_empty()).then(|| value.to_owned()), next)
        };
        if value.is_some() && name.trim().eq_ignore_ascii_case("charset") {
            return value;
        }
        rest = next;
    }
}

/// A quoted value, from behind its opening quote, and what stands behind the
/// `;` after it.
fn unquoted(text: &str) -> (String, &str) {
    let mut value = String::new();
    let mut letters = text.char_indices();
    while let Some((at, letter)) = letters.next() {
        match letter {
            '"' => {
                let next = text[at..].split_once(';').map_or("", |(_, next)| next);
                return (value, next);
            }
            '\\' => value.push(letters.next().map_or('\\', |(_, escaped)| escaped)),
            _ => value.push(letter),
        }
    }
    (value, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(lines: &[&str]) -> Option<String> {
        let headers: Vec<Header> = lines
            .iter()
            .map(|line| Header {
                name: "Content-Type".to_owned(),
                value: (*line).to_owned(),
            })
            .collect();
        content_type_of(&headers).map(Cow::into_owned)
    }

    /// F567, http 067.2: both browsers read a page with two lines by the
    /// last; the http path read it by the first.
    #[test]
    fn of_several_lines_the_last_media_type_counts() {
        let cases: [(&[&str], &str); 10] = [
            (
                &["text/html; charset=koi8-r", "text/html; charset=utf-8"],
                "text/html; charset=utf-8",
            ),
            (&["text/plain", "Text/HTML"], "text/html"),
            // The same type again keeps the `charset`, another does not.
            (
                &["text/html; charset=koi8-r", "text/html"],
                "text/html; charset=koi8-r",
            ),
            (&["text/plain; charset=koi8-r", "text/html"], "text/html"),
            // What is no media type does not count.
            (
                &["text/html; charset=koi8-r", "*/*", "html", ""],
                "text/html; charset=koi8-r",
            ),
            // A list in one line is the same.
            (
                &["text/html; charset=koi8-r, text/html; charset=utf-8"],
                "text/html; charset=utf-8",
            ),
            (&["text/html, charset=utf-8"], "text/html"),
            // An unknown label stays, so that nothing else is read for it.
            (
                &["text/html", "text/html; charset=\"x, \\\"y\""],
                "text/html; charset=\"x, \\\"y\"",
            ),
            // One line is what the site sent.
            (&["Text/HTML;charset=UTF-8"], "Text/HTML;charset=UTF-8"),
            (&["nothing", "of use"], "nothing"),
        ];
        for (lines, expected) in cases {
            assert_eq!(of(lines).as_deref(), Some(expected), "{lines:?}");
        }
        assert_eq!(of(&[]), None);
    }

    /// F567, http 067.3: the first `charset` is the one, known or not.
    #[test]
    fn of_several_charsets_the_first_counts() {
        for (parameters, expected) in [
            ("charset=x-nothing; charset=koi8-r", Some("x-nothing")),
            ("charset=\"\"; charset=koi8-r", Some("")),
            // Without a value it is none.
            ("charset=; charset=koi8-r", Some("koi8-r")),
            ("charset; charset=koi8-r", Some("koi8-r")),
            // One inside another parameter's quotes is none either.
            ("a=\"b;charset=sjis\"; Charset = koi8-r ", Some("koi8-r")),
            ("a=\"b\\\";charset=sjis", None),
            ("charset=\"koi8-r\" x; charset=sjis", Some("koi8-r")),
            ("charset=\"koi8-r", Some("koi8-r")),
            ("", None),
        ] {
            assert_eq!(charset_in(parameters).as_deref(), expected, "{parameters}");
        }
    }
}
