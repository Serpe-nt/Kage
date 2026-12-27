//! The CSS selectors a caller names, as a fetch and a flow's steps take them.

/// What is wrong with `selector`, in a word for the caller; `None` where
/// nothing is, as far as Kage can tell without a browser (F701).
pub(crate) fn wrong_with(selector: &str) -> Option<&'static str> {
    if selector.is_empty() || selector.len() > 1000 {
        Some("a selector of 1 to 1000 characters")
    } else if kage_extract::is_no_selector(selector) {
        Some("a CSS selector: no browser takes this for one")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::wrong_with;

    #[test]
    fn a_selector_is_css_of_a_bounded_length() {
        for fine in ["#results", "a:has(> b)", "*|a", "div[foo"] {
            assert_eq!(wrong_with(fine), None, "{fine}");
        }
        for (none, says) in [
            ("", "1 to 1000"),
            ("//h1", "CSS"),
            ("div[[", "CSS"),
            ("text=Login", "CSS"),
        ] {
            assert!(wrong_with(none).unwrap().contains(says), "{none}");
        }
        assert!(wrong_with(&"a".repeat(1001)).unwrap().contains("1 to 1000"));
    }
}
