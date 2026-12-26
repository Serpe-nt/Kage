//! The date of a cookie's `Expires` as Firefox reads it (F550).
//!
//! Chrome wants what RFC 6265 §5.1.1 names: a time of three parts, a day, a
//! month by its name and a year. Firefox reads the attribute with the date
//! reader of NSPR, which is more lenient: the time and its seconds may be
//! missing, a date may be written with numbers alone (`01/31/2026`), a time
//! zone counts, and a day past the end of its month is one of the next. This
//! reads what that reader does (`PR_ParseTimeString` of Firefox 156), so that
//! a site that ends a cookie with such a date ends it at level 1 too.

use jiff::{SignedDuration, Timestamp, civil};
use kage_core::persona::place::utc_midnight;

const MONTHS: [&[u8; 3]; 12] = [
    b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov", b"dec",
];

/// The time zones it knows by name, in minutes east of Greenwich.
const ZONES: [(&[u8; 3], i64); 15] = [
    (b"pst", -480),
    (b"pdt", -420),
    (b"mst", -420),
    (b"mdt", -360),
    (b"cst", -360),
    (b"cdt", -300),
    (b"est", -300),
    (b"edt", -240),
    (b"ast", -240),
    (b"nst", -210),
    (b"gmt", 0),
    (b"bst", 60),
    (b"met", 60),
    (b"eet", 120),
    (b"jst", 540),
];

/// The last year it takes.
const LAST_YEAR: i64 = 32_767;

/// What was found so far.
#[derive(Debug, Default)]
struct Found {
    year: Option<i64>,
    /// From 1; 0 where numbers alone said so.
    month: Option<i64>,
    day: Option<i64>,
    /// Hour, minute and second.
    time: Option<(i64, i64, i64)>,
    /// A zone's name, in minutes.
    zone: Option<i64>,
    /// An offset written as a number, in minutes.
    offset: Option<i64>,
}

/// Reads the date of an `Expires` attribute; `None` where Firefox finds none.
pub(crate) fn read(text: &str) -> Option<Timestamp> {
    let bytes = text.as_bytes();
    let mut found = Found::default();
    let mut at = 0;
    while at < bytes.len() {
        at = found.token(bytes, at);
        while at < bytes.len() && !ends_token(bytes[at]) {
            at += 1;
        }
        // A dash goes with a gap where no digit follows it, and after a word
        // as long as there is no year (`30-AUG-1966`): else it is a sign.
        while let Some(byte) = bytes.get(at) {
            let after_word = at > 0 && bytes[at - 1].is_ascii_alphabetic();
            let gap = if *byte == b'-' {
                (after_word && found.year.is_none())
                    || !bytes.get(at + 1).is_some_and(u8::is_ascii_digit)
            } else {
                ends_token(*byte) && *byte != b'+'
            };
            if !gap {
                break;
            }
            at += 1;
        }
    }
    found.moment()
}

const fn ends_token(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t' | b',' | b';' | b'-' | b'+' | b'/' | b'(' | b')' | b'[' | b']'
    )
}

/// The one or two digits at the start of `bytes` as a number, and what
/// follows them; `None` where there are none, or more.
fn short_number(bytes: &[u8]) -> Option<(i64, &[u8])> {
    let (digits, rest) = digits(bytes);
    (1..=2)
        .contains(&digits.len())
        .then(|| (number(digits), rest))
}

fn digits(bytes: &[u8]) -> (&[u8], &[u8]) {
    let end = bytes.iter().take_while(|byte| byte.is_ascii_digit());
    bytes.split_at(end.count())
}

/// Only ever asked for five digits at most.
fn number(digits: &[u8]) -> i64 {
    digits
        .iter()
        .fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0'))
}

const fn full_year(year: i64) -> i64 {
    match year {
        0..=69 => year + 2000,
        70..=99 => year + 1900,
        _ => year,
    }
}

impl Found {
    /// Reads the token that begins at `at`, and says how far it read.
    fn token(&mut self, bytes: &[u8], at: usize) -> usize {
        let token = &bytes[at..];
        let left = match token[0] {
            b'+' | b'-' => {
                self.signed(token);
                &token[1..]
            }
            b'0'..=b'9' => self.numbers(token),
            _ => {
                self.word(token);
                token
            }
        };
        bytes.len() - left.len()
    }

    /// A word counts by its first three letters, whatever follows them.
    fn word(&mut self, token: &[u8]) {
        let begins = |name: &[u8; 3]| {
            token
                .get(..3)
                .is_some_and(|start| start.eq_ignore_ascii_case(name))
        };
        if let Some(month) = MONTHS.iter().position(|name| begins(name)) {
            self.month = self.month.or(i64::try_from(month + 1).ok());
        } else if let Some((_, zone)) = ZONES.iter().find(|(name, _)| begins(name)) {
            self.zone = self.zone.or(Some(*zone));
        } else if token
            .get(..2)
            .is_some_and(|start| start.eq_ignore_ascii_case(b"ut"))
            && !token.get(2).is_some_and(u8::is_ascii_alphabetic)
        {
            self.zone = self.zone.or(Some(0));
        }
    }

    /// An offset, `+0130`, `+01` or `+1`: the first one, and after no other
    /// zone than Greenwich's.
    fn signed(&mut self, token: &[u8]) {
        if self.offset.is_some() || self.zone.is_some_and(|zone| zone != 0) {
            return;
        }
        let (digits, _) = digits(&token[1..]);
        let minutes = match digits.len() {
            1 | 2 => number(digits) * 60,
            4 => number(&digits[..2]) * 60 + number(&digits[2..]),
            _ => return,
        };
        self.offset = Some(if token[0] == b'-' { -minutes } else { minutes });
    }

    /// A time, a date written with numbers, a year or a day; what is left
    /// after it.
    fn numbers<'a>(&mut self, token: &'a [u8]) -> &'a [u8] {
        let (run, rest) = digits(token);
        match (rest.first(), rest.get(1)) {
            (Some(b':'), _) => return self.clock(token).unwrap_or(rest),
            (Some(b'/' | b'-'), Some(b'0'..=b'9')) => {
                return self.date(token).unwrap_or(rest);
            }
            (Some(letter), _) if letter.is_ascii_alphabetic() => return rest,
            _ => {}
        }
        match run.len() {
            1 => self.day = self.day.or(Some(number(run))),
            2 if self.day.is_none() && number(run) < 32 => self.day = Some(number(run)),
            2 => self.year = self.year.or(Some(full_year(number(run)))),
            4 | 5 => self.year = self.year.or(Some(number(run))),
            _ => {}
        }
        rest
    }

    /// `HH:MM` or `HH:MM:SS`, with `AM` or `PM` after it or not.
    fn clock<'a>(&mut self, token: &'a [u8]) -> Option<&'a [u8]> {
        if self.time.is_some() {
            return None;
        }
        let (mut hour, rest) = short_number(token)?;
        let (minute, rest) = short_number(rest.strip_prefix(b":")?)?;
        let rest = rest.strip_prefix(b":").unwrap_or(rest);
        let (second, rest) = if rest.first().is_some_and(u8::is_ascii_digit) {
            short_number(rest)?
        } else {
            (0, rest)
        };
        let gap = rest.iter().take_while(|byte| matches!(byte, b' ' | b'\t'));
        let half = &rest[gap.count()..];
        let half = half.get(..2).unwrap_or_default();
        if hour < 12 && half.eq_ignore_ascii_case(b"pm") {
            hour += 12;
        } else if hour == 12 && half.eq_ignore_ascii_case(b"am") {
            hour = 0;
        }
        self.time = Some((hour, minute, second));
        Some(rest)
    }

    /// Three numbers with `/` or `-` between them: `MM/DD/YY`, `DD/MM/YY`
    /// where the first can be no month, `YY/MM/DD` where it can be no day.
    fn date<'a>(&mut self, token: &'a [u8]) -> Option<&'a [u8]> {
        if self.month.is_some() {
            return None;
        }
        let next = |rest: &'a [u8]| rest.strip_prefix(b"/").or(rest.strip_prefix(b"-"));
        let (first, rest) = short_number(token)?;
        let (second, rest) = short_number(next(rest)?)?;
        let (last, rest) = digits(next(rest)?);
        if !matches!(last.len(), 1 | 2 | 4 | 5) || rest.first().is_some_and(u8::is_ascii_alphabetic)
        {
            return None;
        }
        let last = number(last);
        let (year, month, day) = if first > 31 || first == 0 {
            if second > 12 || last > 31 {
                return None;
            }
            (first, second, last)
        } else if first > 12 && second > 12 {
            return Some(rest);
        } else if first > 12 {
            (last, second, first)
        } else {
            (last, first, second)
        };
        self.year = Some(full_year(year));
        self.month = Some(month);
        self.day = Some(day);
        Some(rest)
    }

    /// The moment, once there is a year, a month and a day. Whatever is more
    /// than its place holds goes on into the next (31 February is in March).
    fn moment(self) -> Option<Timestamp> {
        let (year, month, day) = (self.year?, self.month?, self.day?);
        if year > LAST_YEAR {
            return None;
        }
        // The month 0 is the December before.
        let months = year * 12 + month - 1;
        let year = i16::try_from(months.div_euclid(12)).ok()?;
        let month = i8::try_from(months.rem_euclid(12) + 1).ok()?;
        // Past the last year a timestamp has, which a site writes for
        // "never", is its last moment.
        let Ok(first) = civil::Date::new(year, month, 1) else {
            return Some(Timestamp::MAX);
        };
        let (hour, minute, second) = self.time.unwrap_or_default();
        let minutes =
            ((day - 1) * 24 + hour) * 60 + minute - self.offset.or(self.zone).unwrap_or_default();
        let after = SignedDuration::from_secs(minutes * 60 + second);
        Some(
            utc_midnight(first)
                .checked_add(after)
                .unwrap_or(Timestamp::MAX),
        )
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::read;

    #[test]
    fn a_date_is_read_as_firefox_reads_it() {
        for (text, moment) in [
            ("Wed, 21 Oct 2026 07:28:00 GMT", "2026-10-21T07:28:00Z"),
            ("Wednesday, 21-Oct-26 07:28:00 GMT", "2026-10-21T07:28:00Z"),
            ("Wed Oct 21 07:28:00 2026", "2026-10-21T07:28:00Z"),
            // Seen in a real Firefox (the QA round's try 057): each ended
            // its cookie.
            ("Thu, 01 Jan 1970", "1970-01-01T00:00:00Z"),
            ("Thu, 01 Jan 1970 00:00 GMT", "1970-01-01T00:00:00Z"),
            ("Thu, 01 Jan 1600 00:00:00 GMT", "1600-01-01T00:00:00Z"),
            ("01/01/1970 00:00:00", "1970-01-01T00:00:00Z"),
            // By its source: the numbers' order, the hour's half, the zones.
            ("06/21/95 04:24:34 PM", "1995-06-21T16:24:34Z"),
            ("20/06/95 21:07", "1995-06-20T21:07:00Z"),
            ("95-06-08 19:32:48 EDT", "1995-06-08T23:32:48Z"),
            ("22-AUG-1993 12:59am", "1993-08-22T00:59:00Z"),
            ("Mon Jan 16 16:12 +0130 1989", "1989-01-16T14:42:00Z"),
            ("6 May 1992 16:41-JST (Wednesday)", "1992-05-06T07:41:00Z"),
            ("30 Feb 2026 07:28:00", "2026-03-02T07:28:00Z"),
            ("1 Jan 2026 25:00:00 UT", "2026-01-02T01:00:00Z"),
        ] {
            assert_eq!(read(text), Some(moment.parse().unwrap()), "{text}");
        }
        for never in ["Fri, 31 Dec 9999 23:59:59 GMT", "1 Jan 20000 00:00:00"] {
            assert_eq!(read(never), Some(Timestamp::MAX), "{never}");
        }
        for text in [
            "",
            "never",
            "Expires in 2026",
            // Seen in a real Firefox: each kept its cookie.
            "Thu, 32 Jan 1970 00:00:00 GMT",
            "1970-01-01T00:00:00Z",
            "Thu, 01 Foo 1970 00:00:00 GMT",
            "Thu, 01 Jan 70000 00:00:00 GMT",
            "13/13/2026",
            "1/2/123 00:00:00",
            "+",
            "-",
            "1:",
            "1:2:345",
            "1/",
            "\u{e9}\u{fc}",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
