//! Counting the words of a text (F691).
//!
//! White space parts the words of most scripts. Chinese, Japanese, Thai, Lao,
//! Khmer and Burmese are written without it, and where their words end only a
//! dictionary knows: there each letter counts as a word.

/// What a character is to the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// A letter of a script written without spaces: a word of its own.
    Letter,
    /// A letter or a digit of another script: part of a word.
    Other,
    /// Neither begins a word nor ends one: punctuation, and the signs above,
    /// below and beside the letters of a script written without spaces.
    Mark,
}

fn part(c: char) -> Part {
    match c {
        // Han, with its iteration mark, its zero and what stands outside the
        // first plane.
        '\u{3005}'..='\u{3007}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}'
        // Kana: hiragana, katakana, and its extensions and half width.
        | '\u{3041}'..='\u{3096}'
        | '\u{309d}'..='\u{309f}'
        | '\u{30a1}'..='\u{30fa}'
        | '\u{30fc}'..='\u{30ff}'
        | '\u{31f0}'..='\u{31ff}'
        | '\u{ff66}'..='\u{ff9d}'
        // Thai and Lao: the consonants, and the vowels that stand in the line.
        | '\u{0e01}'..='\u{0e30}'
        | '\u{0e32}'..='\u{0e33}'
        | '\u{0e40}'..='\u{0e46}'
        | '\u{0e81}'..='\u{0eb0}'
        | '\u{0eb2}'..='\u{0eb3}'
        | '\u{0ebd}'
        | '\u{0ec0}'..='\u{0ec6}'
        | '\u{0edc}'..='\u{0edf}'
        // Khmer and Burmese: the consonants and the vowels that stand alone.
        | '\u{1780}'..='\u{17b3}'
        | '\u{17d7}'
        | '\u{17dc}'
        | '\u{1000}'..='\u{102a}'
        | '\u{103f}'
        | '\u{1050}'..='\u{1055}'
        | '\u{105a}'..='\u{105d}'
        | '\u{1061}'
        | '\u{1065}'..='\u{1066}'
        | '\u{106e}'..='\u{1070}'
        | '\u{1075}'..='\u{1081}'
        | '\u{108e}' => Part::Letter,
        // What is left of those blocks but their digits: signs.
        '\u{0e00}'..='\u{0eff}'
        | '\u{1000}'..='\u{109f}'
        | '\u{1780}'..='\u{17ff}'
        | '\u{3099}'..='\u{309c}'
        | '\u{ff9e}'..='\u{ff9f}'
            if !c.is_numeric() =>
        {
            Part::Mark
        }
        _ if c.is_alphanumeric() => Part::Other,
        _ => Part::Mark,
    }
}

/// The words of what stands between two white spaces.
fn words_in(piece: &str) -> usize {
    let (mut letters, mut others, mut in_other) = (0, 0, false);
    for c in piece.chars() {
        match part(c) {
            Part::Letter => {
                letters += 1;
                in_other = false;
            }
            Part::Other => {
                others += usize::from(!in_other);
                in_other = true;
            }
            Part::Mark => {}
        }
    }
    // Without such a letter it is one word, whatever it is made of.
    if letters == 0 { 1 } else { letters + others }
}

/// How many words a text has: what stands between white spaces is one, and in
/// a script written without spaces (Chinese, Japanese, Thai, Lao, Khmer,
/// Burmese) every letter is.
pub(crate) fn count(text: &str) -> usize {
    text.split_whitespace().map(words_in).sum()
}

#[cfg(test)]
mod tests {
    use super::count;

    #[test]
    fn white_space_parts_the_words_of_most_scripts() {
        for text in [
            "",
            "  ",
            "Two  words",
            "it's 3.50 € - or a/b, x=y; (so) …",
            "Привет, мир",
            "안녕하세요 여러분, 반갑습니다",
            "مرحبا بالعالم",
            "| --- | 12 |",
        ] {
            assert_eq!(count(text), text.split_whitespace().count(), "{text}");
        }
    }

    #[test]
    fn a_script_without_spaces_is_counted_by_its_letters() {
        for (text, words) in [
            ("老市场的早晨", 6),
            ("早晨，渔民、面包师。", 7),
            ("日本語のテスト、ラーメン。", 11),
            // Signs above and below are part of their letter.
            ("ที่นี่", 2),
            ("ภาษาไทย", 7),
            ("ພາສາລາວ", 7),
            ("ភាសាខ្មែរ", 5),
            ("မြန်မာ", 3),
            // What stands among them in another script is one word each.
            ("用iPhone拍照2024年", 6),
            ("在 GitHub 上", 3),
            ("๑๒๓", 1),
            ("ปี๒๕๖๗", 2),
            ("、。", 1),
        ] {
            assert_eq!(count(text), words, "{text}");
        }
    }
}
