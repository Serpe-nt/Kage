//! Every time zone both crates have, from 2026 to 2028: the offset at each
//! hour, and the instant of some wall-clock times of each day by the rules of
//! `kage-core/src/persona/place.rs`. Then where the two read and write
//! moments differently.

use std::collections::BTreeSet;
use std::str::FromStr as _;

use chrono::{DateTime, LocalResult, NaiveDate, NaiveDateTime, Offset as _, TimeZone as _, Utc};
use chrono_tz::{TZ_VARIANTS, Tz};
use jiff::tz::{AmbiguousOffset, TimeZone, TimeZoneDatabase};
use jiff::{SignedDuration, Timestamp, civil};

/// 1 January 2026 and 2029, 00:00 UTC.
const FROM: i64 = 1_767_225_600;
const UNTIL: i64 = 1_861_920_000;

/// Hour and minute of the wall-clock times that are compared.
const TIMES: [(i8, i8); 5] = [(0, 0), (1, 30), (2, 30), (3, 0), (7, 0)];

/// `place::instant_of` as it is.
fn old_instant(local: NaiveDateTime, zone: Tz) -> i64 {
    let mut candidate = local;
    for _ in 0..(24 * 4) {
        match zone.from_local_datetime(&candidate) {
            LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => return at.timestamp(),
            LocalResult::None => candidate += chrono::Duration::minutes(15),
        }
    }
    Utc.from_utc_datetime(&local).timestamp()
}

/// The same rule on jiff: the earlier of two, and the first instant after a
/// gap.
fn new_instant(local: civil::DateTime, zone: &TimeZone) -> i64 {
    let mut candidate = local;
    for _ in 0..(24 * 4) {
        let offset = match zone.to_ambiguous_timestamp(candidate).offset() {
            AmbiguousOffset::Unambiguous { offset } => offset,
            AmbiguousOffset::Fold { before, .. } => before,
            AmbiguousOffset::Gap { .. } => {
                candidate = candidate
                    .checked_add(SignedDuration::from_mins(15))
                    .unwrap();
                continue;
            }
        };
        return offset.to_timestamp(candidate).unwrap().as_second();
    }
    TimeZone::UTC.to_timestamp(local).unwrap().as_second()
}

/// `place::is_zone` on jiff: only the database's own spelling.
fn is_zone(database: &TimeZoneDatabase, name: &str) -> bool {
    database
        .get(name)
        .is_ok_and(|zone| zone.iana_name() == Some(name))
}

fn main() {
    let database = TimeZoneDatabase::bundled();
    println!(
        "chrono-tz has {}, jiff {:?}",
        chrono_tz::IANA_TZDB_VERSION,
        jiff_tzdb::VERSION
    );

    let old: BTreeSet<String> = TZ_VARIANTS
        .iter()
        .map(|zone| zone.name().to_owned())
        .collect();
    let new: BTreeSet<String> = database.available().map(|name| name.to_string()).collect();
    println!("{} zones and {} zones", old.len(), new.len());
    println!(
        "only in chrono-tz: {:?}",
        old.difference(&new).collect::<Vec<_>>()
    );
    println!(
        "only in jiff: {:?}",
        new.difference(&old).collect::<Vec<_>>()
    );

    let (mut offsets, mut instants, mut spellings) = (0_u64, 0_u64, 0_u64);
    let mut differing = 0;
    for name in old.intersection(&new) {
        let before = Tz::from_str(name).unwrap();
        let after = database.get(name).unwrap();
        let mut found: Vec<String> = Vec::new();
        if !is_zone(&database, name) {
            found.push(format!("its own name reads as {:?}", after.iana_name()));
        }
        let lower = name.to_lowercase();
        if lower != *name && Tz::from_str(&lower).is_ok() != is_zone(&database, &lower) {
            spellings += 1;
        }
        let mut hour = FROM;
        while hour < UNTIL {
            let was = Utc
                .timestamp_opt(hour, 0)
                .unwrap()
                .with_timezone(&before)
                .offset()
                .fix()
                .local_minus_utc();
            let is = after
                .to_offset(Timestamp::from_second(hour).unwrap())
                .seconds();
            offsets += 1;
            if was != is {
                found.push(format!(
                    "{}: {was} and {is} s",
                    Timestamp::from_second(hour).unwrap()
                ));
            }
            hour += 3600;
        }
        let mut day = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let mut date = civil::date(2026, 1, 1);
        while date.year() < 2029 {
            for (hour, minute) in TIMES {
                let was = old_instant(
                    day.and_hms_opt(hour.unsigned_abs().into(), minute.unsigned_abs().into(), 0)
                        .unwrap(),
                    before,
                );
                let is = new_instant(date.at(hour, minute, 0, 0), &after);
                instants += 1;
                if was != is {
                    found.push(format!("{date} {hour:02}:{minute:02}: {was} and {is}"));
                }
            }
            day = day.succ_opt().unwrap();
            date = date.tomorrow().unwrap();
        }
        if !found.is_empty() {
            differing += 1;
            println!(
                "{name}: {} differences, first {:?}",
                found.len(),
                &found[..found.len().min(3)]
            );
        }
    }
    println!(
        "{offsets} offsets and {instants} instants compared: {differing} zones differ, \
         {spellings} names are taken in another spelling by one only"
    );
    for name in [
        "",
        "+02:00",
        "UTC",
        "utc",
        "Mitteleuropa",
        "Etc/Unknown",
        "Asia/Calcutta",
    ] {
        println!(
            "is_zone({name:?}): {} and {}",
            Tz::from_str(name).is_ok(),
            is_zone(&database, name)
        );
    }

    println!("\nin JSON:");
    for nanos in [
        0,
        100_000_000,
        123_000_000,
        123_400_000,
        123_456_000,
        123_456_789,
    ] {
        let was: DateTime<Utc> = DateTime::from_timestamp(FROM, nanos).unwrap();
        let is = Timestamp::new(FROM, i32::try_from(nanos).unwrap()).unwrap();
        println!(
            "  {} and {}",
            serde_json::to_string(&was).unwrap(),
            serde_json::to_string(&is).unwrap()
        );
    }

    println!("\nread:");
    for text in [
        "2026-12-24T10:00:00Z",
        "2026-12-24T10:00:00.5+02:00",
        "2026-12-24t10:00:00z",
        "2026-12-24 10:00:00Z",
        "2026-12-24T10:00Z",
        "2026-12-24T10:00:60Z",
        "2026-12-24T10:00:00+0200",
        "2026-12-24T10:00:00-00:00",
        "2026-12-24T10:00:00+02:00[Europe/Vienna]",
        "20261224T100000Z",
        "2026-12-24T10:00:00",
        "2026-12-24",
        "+002026-12-24T10:00:00Z",
    ] {
        let was = DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc).to_rfc3339());
        let serde: Result<DateTime<Utc>, _> = serde_json::from_value(text.into());
        let is: Result<Timestamp, _> = text.parse();
        println!(
            "  {text:42} rfc3339 {:32} serde {:32} jiff {}",
            was.unwrap_or_else(|_| "-".to_owned()),
            serde.map_or_else(|_| "-".to_owned(), |at| at.to_rfc3339()),
            is.map_or_else(|_| "-".to_owned(), |at| at.to_string())
        );
    }
}
