//! Times as sites write them in pages and sitemaps: a date, a wall-clock
//! time without a zone, or a moment with its offset, in the forms of
//! ISO 8601 that the web uses (RFC 3339, and the W3C's note, whose moments
//! may leave out the seconds).

use jiff::fmt::temporal::Pieces;
use jiff::{Timestamp, civil};

/// A time as it was written: no zone is made up for one that names none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    /// A date alone.
    Date(civil::Date),
    /// A wall-clock time without a zone.
    Local(civil::DateTime),
    /// A moment.
    Moment(Timestamp),
}

/// Reads `YYYY-MM-DD`, alone or with a time after a `T` or a space, and the
/// offset after that. A moment past the last one a timestamp has, in the
/// last two days of the year 9999, is that last one: sites write it for
/// "never". `None` for anything else.
pub fn read(text: &str) -> Option<Written> {
    let bytes = text.as_bytes();
    let dashed = bytes.len() >= 10
        && [4, 7].iter().all(|&at| bytes[at] == b'-')
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&at| bytes[at].is_ascii_digit());
    if !dashed || !(bytes.len() == 10 || is_a_time(&bytes[11..])) {
        return None;
    }
    let pieces = Pieces::parse(text).ok()?;
    let date = pieces.date();
    Some(match (pieces.time(), pieces.to_numeric_offset()) {
        (None, _) => Written::Date(date),
        (Some(time), None) => Written::Local(date.to_datetime(time)),
        (Some(time), Some(offset)) => {
            Written::Moment(offset.to_timestamp(date.to_datetime(time)).unwrap_or(
                if date.year() < 1 {
                    Timestamp::MIN
                } else {
                    Timestamp::MAX
                },
            ))
        }
    })
}

/// Whether what follows the day is `HH:MM`, then `:SS` with or without a
/// fraction after a point, then nothing, `Z`, `±HH:MM` or `±HHMM`. jiff
/// reads more forms of ISO 8601, which nobody writes in a page: an hour
/// alone, `063000`, a comma, an offset of hours, a zone in brackets.
fn is_a_time(time: &[u8]) -> bool {
    let offset = time
        .iter()
        .position(|byte| matches!(byte, b'Z' | b'z' | b'+' | b'-'))
        .unwrap_or(time.len());
    let (clock, offset) = time.split_at(offset);
    let digits = |of: &[u8]| of.iter().all(u8::is_ascii_digit);
    let clock_fits = match clock {
        [h1, h2, b':', m1, m2, rest @ ..] if digits(&[*h1, *h2, *m1, *m2]) => match rest {
            [] => true,
            [b':', s1, s2, fraction @ ..] if digits(&[*s1, *s2]) => match fraction {
                [] => true,
                [b'.', figures @ ..] => !figures.is_empty() && digits(figures),
                _ => false,
            },
            _ => false,
        },
        _ => false,
    };
    let offset_fits = match offset {
        [] | [b'Z' | b'z'] => true,
        [_, h1, h2, b':', m1, m2] | [_, h1, h2, m1, m2] => digits(&[*h1, *h2, *m1, *m2]),
        _ => false,
    };
    clock_fits && offset_fits
}

#[cfg(test)]
mod tests {
    use jiff::{Timestamp, civil};

    use super::{Written, read};

    #[test]
    fn a_date_a_local_time_and_a_moment_are_told_apart() {
        let date = civil::date(2026, 3, 12);
        assert_eq!(read("2026-03-12"), Some(Written::Date(date)));
        for local in ["2026-03-12T06:30:00", "2026-03-12 06:30"] {
            assert_eq!(
                read(local),
                Some(Written::Local(date.at(6, 30, 0, 0))),
                "{local}"
            );
        }
        let moment = "2026-03-12T06:30:00Z".parse::<Timestamp>().unwrap();
        for written in [
            "2026-03-12T06:30:00Z",
            "2026-03-12t06:30:00z",
            "2026-03-12 06:30:00+00:00",
            "2026-03-12T06:30Z",
            "2026-03-12T07:30+01:00",
            "2026-03-12T08:30:00+0200",
            "2026-03-12T06:30:00-00:00",
        ] {
            assert_eq!(read(written), Some(Written::Moment(moment)), "{written}");
        }
    }

    #[test]
    fn a_leap_second_is_the_second_before_it() {
        assert_eq!(read("2016-12-31T23:59:60Z"), read("2016-12-31T23:59:59Z"));
    }

    #[test]
    fn the_last_days_of_the_year_9999_are_the_last_moment() {
        for never in [
            "9999-12-31T23:59:59Z",
            "9999-12-31T23:59:59.999+00:00",
            "9999-12-31T00:00:00-12:00",
        ] {
            assert_eq!(
                read(never),
                Some(Written::Moment(Timestamp::MAX)),
                "{never}"
            );
        }
        assert_eq!(
            read("9999-12-31"),
            Some(Written::Date(civil::date(9999, 12, 31)))
        );
    }

    #[test]
    fn what_is_no_time_is_none() {
        for odd in [
            "",
            "yesterday",
            "2026",
            "2026-3-12",
            "20260312",
            "20260312T063000Z",
            "2026-W11-4",
            "2026-02-30",
            "2026-13-01",
            "2026-03-12T25:00:00Z",
            "2026-03-12T06:30:00+01:00[Europe/Vienna]",
            "2026-03-12T06:30:00Z and more",
            "+002026-03-12T06:30:00Z",
            "2026-03-12T06",
            "2026-03-12T063000Z",
            "2026-03-12T06:30:00,5Z",
            "2026-03-12T06:30:00.Z",
            "2026-03-12T06:30:00+01",
            "2026-03-12 and more",
        ] {
            assert_eq!(read(odd), None, "{odd}");
        }
    }
}
