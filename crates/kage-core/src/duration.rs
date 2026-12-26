//! Human-readable durations as written in configuration and policy files:
//! `500ms`, `30s`, `30m`, `2h`, `7d`.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::de::Unexpected;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Why a duration string was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DurationParseError {
    /// The string is empty.
    #[error("duration is empty")]
    Empty,
    /// The numeric part is missing or is not a non-negative integer.
    #[error("duration {0:?} must start with a non-negative integer")]
    InvalidNumber(String),
    /// The unit is not one of `ms`, `s`, `m`, `h`, `d`.
    #[error("duration {0:?} needs a unit: ms, s, m, h or d")]
    InvalidUnit(String),
    /// The value is longer than [`HumanDuration::MAX`]: the program could
    /// not count a date with it (QA round three api-08).
    #[error("duration {0:?} is too large: at most 3650d")]
    Overflow(String),
}

/// The moment `wait` after `at`, or the last moment a timestamp has when
/// that is beyond it: a sum of dates that never panics (QA round three
/// api-08).
pub fn after(at: Timestamp, wait: Duration) -> Timestamp {
    at.checked_add(wait).unwrap_or(Timestamp::MAX)
}

/// The moment `span` before `at`, or the first moment a timestamp has when
/// that is before it.
pub fn before(at: Timestamp, span: Duration) -> Timestamp {
    at.checked_sub(span).unwrap_or(Timestamp::MIN)
}

/// A moment as the store keeps it: to the microsecond.
pub fn whole_micros(at: Timestamp) -> Timestamp {
    Timestamp::from_microsecond(at.as_microsecond()).unwrap_or(at)
}

/// How long it is from `from` until `until`; nothing when that has passed.
pub fn between(from: Timestamp, until: Timestamp) -> Duration {
    unsigned(until.duration_since(from))
}

/// A duration that may be negative as one that may not: nothing for a
/// negative one.
pub fn unsigned(span: SignedDuration) -> Duration {
    Duration::try_from(span).unwrap_or(Duration::ZERO)
}

/// A duration as one that differences of timestamps are compared with, or
/// the longest there is.
pub fn signed(span: Duration) -> SignedDuration {
    SignedDuration::try_from(span).unwrap_or(SignedDuration::MAX)
}

/// The most days a duration, or a count of days in configuration, may
/// say: ten years.
pub const MAX_DAYS: u64 = 3650;

/// A duration that reads and writes as `30m`, `2h` and so on.
///
/// Accepted units are `ms`, `s`, `m`, `h` and `d`. The value is a
/// non-negative integer; `0` may be written without a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct HumanDuration(Duration);

impl HumanDuration {
    /// The longest duration that is read: ten years, `3650d`. A date can be
    /// counted from now with it, a few times over, without leaving the
    /// range a timestamp has; a longer value would make a sum of dates
    /// panic where it is used (QA round three api-08).
    pub const MAX: Self = Self(Duration::from_secs(MAX_DAYS * 86_400));

    /// Wraps a [`Duration`].
    pub const fn new(duration: Duration) -> Self {
        Self(duration)
    }

    /// A duration of whole seconds.
    pub const fn from_secs(secs: u64) -> Self {
        Self(Duration::from_secs(secs))
    }

    /// A duration of whole minutes.
    pub const fn from_mins(mins: u64) -> Self {
        Self(Duration::from_secs(mins * 60))
    }

    /// A duration of whole hours.
    pub const fn from_hours(hours: u64) -> Self {
        Self(Duration::from_secs(hours * 3600))
    }

    /// The wrapped [`Duration`].
    pub const fn get(self) -> Duration {
        self.0
    }
}

impl From<Duration> for HumanDuration {
    fn from(duration: Duration) -> Self {
        Self(duration)
    }
}

impl From<HumanDuration> for Duration {
    fn from(duration: HumanDuration) -> Self {
        duration.0
    }
}

impl FromStr for HumanDuration {
    type Err = DurationParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text.is_empty() {
            return Err(DurationParseError::Empty);
        }
        let digits_end = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        let (digits, unit) = text.split_at(digits_end);
        if digits.is_empty() {
            return Err(DurationParseError::InvalidNumber(text.to_owned()));
        }
        let value: u64 = digits
            .parse()
            .map_err(|_| DurationParseError::Overflow(text.to_owned()))?;

        let millis_per_unit: u64 = match unit.trim() {
            "ms" => 1,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            "" if value == 0 => 1,
            _ => return Err(DurationParseError::InvalidUnit(text.to_owned())),
        };
        let millis = value
            .checked_mul(millis_per_unit)
            .ok_or_else(|| DurationParseError::Overflow(text.to_owned()))?;
        let duration = Duration::from_millis(millis);
        if duration > Self::MAX.0 {
            return Err(DurationParseError::Overflow(text.to_owned()));
        }
        Ok(Self(duration))
    }
}

impl fmt::Display for HumanDuration {
    /// Writes the largest unit that represents the value exactly, so the
    /// output parses back to the same duration (rounded down to whole
    /// milliseconds).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let millis = self.0.as_millis();
        if millis == 0 {
            return f.write_str("0s");
        }
        for (unit, size) in [
            ("d", 86_400_000),
            ("h", 3_600_000),
            ("m", 60_000),
            ("s", 1_000),
        ] {
            if millis.is_multiple_of(size) {
                return write!(f, "{}{unit}", millis / size);
            }
        }
        write!(f, "{millis}ms")
    }
}

impl Serialize for HumanDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for HumanDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = HumanDuration;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a duration such as \"30m\", \"2h\" or \"500ms\", at most 3650d")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                value
                    .parse()
                    .map_err(|_| E::invalid_value(Unexpected::Str(value), &self))
            }

            // A bare `0` in YAML arrives as a number.
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                if value == 0 {
                    Ok(HumanDuration::default())
                } else {
                    Err(E::invalid_value(Unexpected::Unsigned(value), &self))
                }
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                match u64::try_from(value) {
                    Ok(value) => self.visit_u64(value),
                    Err(_) => Err(E::invalid_value(Unexpected::Signed(value), &self)),
                }
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::{SignedDuration, Timestamp};

    use super::{
        DurationParseError, HumanDuration, after, before, between, signed, unsigned, whole_micros,
    };

    fn parse(text: &str) -> Result<Duration, DurationParseError> {
        text.parse::<HumanDuration>().map(HumanDuration::get)
    }

    #[test]
    fn parses_every_unit() {
        assert_eq!(parse("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse("30s"), Ok(Duration::from_secs(30)));
        assert_eq!(parse("30m"), Ok(Duration::from_mins(30)));
        assert_eq!(parse("2h"), Ok(Duration::from_hours(2)));
        assert_eq!(parse("7d"), Ok(Duration::from_hours(7 * 24)));
        assert_eq!(parse(" 24h "), Ok(Duration::from_hours(24)));
        assert_eq!(parse("0"), Ok(Duration::ZERO));
        assert_eq!(parse("0s"), Ok(Duration::ZERO));
    }

    #[test]
    fn rejects_malformed_input() {
        assert_eq!(parse(""), Err(DurationParseError::Empty));
        assert_eq!(parse("   "), Err(DurationParseError::Empty));
        assert!(matches!(
            parse("m"),
            Err(DurationParseError::InvalidNumber(_))
        ));
        assert!(matches!(
            parse("-5m"),
            Err(DurationParseError::InvalidNumber(_))
        ));
        assert!(matches!(
            parse("5"),
            Err(DurationParseError::InvalidUnit(_))
        ));
        assert!(matches!(
            parse("5 minutes"),
            Err(DurationParseError::InvalidUnit(_))
        ));
        assert!(matches!(
            parse("1.5h"),
            Err(DurationParseError::InvalidUnit(_))
        ));
        assert!(matches!(
            parse("99999999999999999999s"),
            Err(DurationParseError::Overflow(_))
        ));
        assert!(matches!(
            parse("18446744073709551615d"),
            Err(DurationParseError::Overflow(_))
        ));
    }

    #[test]
    fn a_duration_is_at_most_ten_years() {
        // api-08: 200000000d parsed, and a date counted with it panicked.
        assert_eq!(parse("3650d"), Ok(HumanDuration::MAX.get()));
        assert_eq!(parse("87600h"), Ok(HumanDuration::MAX.get()));
        for text in ["3651d", "87601h", "200000000d", "315360000001ms"] {
            let refused = parse(text).unwrap_err();
            assert!(matches!(refused, DurationParseError::Overflow(_)), "{text}");
            assert!(refused.to_string().contains("at most 3650d"), "{refused}");
        }
        // A date counted from now with the longest duration, many times
        // over, stays in a timestamp's range, which ends with the year 9999.
        let most = signed(HumanDuration::MAX.get()) * 100;
        assert!(Timestamp::now().checked_add(most).is_ok());
    }

    #[test]
    fn a_date_after_another_stops_at_the_last_a_timestamp_has() {
        let now = Timestamp::new(1_800_000_000, 0).unwrap();
        assert_eq!(
            after(now, Duration::from_secs(60)).as_second(),
            1_800_000_060
        );
        assert_eq!(after(now, Duration::MAX), Timestamp::MAX);
        assert_eq!(
            after(now, Duration::from_hours(200_000_000 * 24)),
            Timestamp::MAX
        );
    }

    #[test]
    fn a_date_before_another_stops_at_the_first_a_timestamp_has() {
        let now = Timestamp::new(1_800_000_000, 0).unwrap();
        assert_eq!(
            before(now, Duration::from_secs(60)).as_second(),
            1_799_999_940
        );
        assert_eq!(before(now, Duration::MAX), Timestamp::MIN);
    }

    #[test]
    fn the_store_keeps_microseconds() {
        let at = Timestamp::new(1_800_000_000, 123_456_789).unwrap();
        assert_eq!(
            whole_micros(at),
            Timestamp::new(1_800_000_000, 123_456_000).unwrap()
        );
        assert_eq!(whole_micros(whole_micros(at)), whole_micros(at));
    }

    #[test]
    fn what_has_passed_is_no_time_to_wait() {
        let now = Timestamp::new(1_800_000_000, 0).unwrap();
        let later = after(now, Duration::from_millis(1500));
        assert_eq!(between(now, later), Duration::from_millis(1500));
        assert_eq!(between(later, now), Duration::ZERO);
        assert_eq!(unsigned(SignedDuration::from_secs(-1)), Duration::ZERO);
        assert_eq!(signed(Duration::from_secs(1)), SignedDuration::from_secs(1));
        assert_eq!(signed(Duration::MAX), SignedDuration::MAX);
    }

    #[test]
    fn displays_the_largest_exact_unit() {
        let shown = |millis: u64| HumanDuration::new(Duration::from_millis(millis)).to_string();
        assert_eq!(shown(0), "0s");
        assert_eq!(shown(1), "1ms");
        assert_eq!(shown(1_500), "1500ms");
        assert_eq!(shown(30_000), "30s");
        assert_eq!(shown(90_000), "90s");
        assert_eq!(shown(1_800_000), "30m");
        assert_eq!(shown(7_200_000), "2h");
        assert_eq!(shown(172_800_000), "2d");
    }

    #[test]
    fn display_round_trips() {
        for text in ["1ms", "45s", "30m", "6h", "24h", "7d", "0s"] {
            let parsed: HumanDuration = text.parse().unwrap();
            let again: HumanDuration = parsed.to_string().parse().unwrap();
            assert_eq!(parsed, again, "{text}");
        }
    }

    #[test]
    fn serde_uses_the_string_form() {
        let value: HumanDuration = serde_json::from_str("\"30m\"").unwrap();
        assert_eq!(value, HumanDuration::from_mins(30));
        assert_eq!(serde_json::to_string(&value).unwrap(), "\"30m\"");

        assert_eq!(
            serde_json::from_str::<HumanDuration>("0").unwrap(),
            HumanDuration::default()
        );
        assert!(serde_json::from_str::<HumanDuration>("30").is_err());
        assert!(serde_json::from_str::<HumanDuration>("-1").is_err());
        assert!(serde_json::from_str::<HumanDuration>("true").is_err());
        assert!(serde_json::from_str::<HumanDuration>("\"soon\"").is_err());
    }

    #[test]
    fn constructors_and_conversions_agree() {
        assert_eq!(HumanDuration::from_secs(60), HumanDuration::from_mins(1));
        assert_eq!(HumanDuration::from_hours(1), HumanDuration::from_mins(60));
        let duration: Duration = HumanDuration::from_hours(2).into();
        assert_eq!(duration, Duration::from_hours(2));
        assert_eq!(HumanDuration::from(duration).get(), duration);
    }
}
