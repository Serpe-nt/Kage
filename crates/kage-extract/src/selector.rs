//! Whether a caller's CSS selector is one.

/// Whether no browser takes `text` for a CSS selector (F701).
///
/// Only what is sure: the browsers know more of CSS than the parser asked
/// here, pseudo-classes, namespaces and nesting above all, so a text with a
/// sign of these (`:`, `|`, `&`) is never refused. The browser says the rest
/// itself, before it asks a site for anything.
pub fn is_no_selector(text: &str) -> bool {
    !text.contains([':', '|', '&']) && scraper::Selector::parse(text).is_err()
}

#[cfg(test)]
mod tests {
    use super::is_no_selector;

    /// What the two browsers were measured to take and refuse.
    const MEASURED: &str = include_str!("../../../tests/fixtures/selectors.json");

    fn measured(of: &str) -> Vec<String> {
        let table: serde_json::Value = serde_json::from_str(MEASURED).unwrap();
        serde_json::from_value(table[of].clone()).unwrap()
    }

    #[test]
    fn no_selector_a_browser_takes_is_refused() {
        for of in ["taken", "taken_by_chromium", "taken_by_firefox"] {
            let refused: Vec<String> = measured(of)
                .into_iter()
                .filter(|text| is_no_selector(text))
                .collect();
            assert_eq!(refused, Vec::<String>::new(), "{of}");
        }
    }

    #[test]
    fn what_is_plainly_no_css_is_refused() {
        for text in [
            "div[[",
            "//h1",
            "text=Login",
            "css=h1",
            "xpath=//h1",
            "div >> span",
            "h1,",
            "#1a",
            "a[href=foo.html]",
            "$(\"a\")",
            "<a>",
            "a..b",
        ] {
            assert!(is_no_selector(text), "{text}");
            assert!(
                measured("refused").iter().any(|known| known == text),
                "{text}"
            );
        }
    }
}
