# ADR 0028: `jiff` in place of `chrono`

Status: accepted by the owner: "Yes, replace it (Recommended)", on the
question whether `chrono` is replaced by `jiff`. Decision D65. It changes a
convention of `CLAUDE.md`.

## Context

`chrono` 0.4.45 carried every timestamp of Kage, and `chrono-tz` 0.10.4 a
persona's local day and waking hours. Both are unmaintained
(RUSTSEC-2026-0543 and -0555, no flaw named), and their maintainer
recommends `jiff`. The two advisories were ignored until 2027-03-31.

`chrono-tz` also held the time zones of 2025 (2025b). Fifteen zones have
changed since: western and central Canada has kept summer time all year
since November 2026, so a persona there kept hours that were an hour off
(F495).

## Decision

1. **`jiff` 1.1.1**, not the 0.2 line, which has ended.
2. **Two types.** `jiff::Timestamp` for a moment and `jiff::SignedDuration`
   for a length of time. `Span` is not used: it holds calendar units, and a
   `Span` of days added to a `Timestamp` is an error at run time. A day is 24
   hours, as before.
3. **The zone data is the one compiled in, never the system's.** jiff's
   default features are off; `std`, `serde` and `tzdb-bundle-always` are on.
   jiff's own global database prefers `/usr/share/zoneinfo` where it may, so
   a new base image could move a persona's midnight without a line in Kage's
   history. Three things keep the data from changing unnoticed:
   - `kage_core::persona::place` is the one module that looks up a zone, in
     `TimeZoneDatabase::bundled()`. `clippy.toml` refuses jiff's functions
     that ask another database or the host's zone.
   - `jiff-tzdb` is pinned (`=1.0.0`), as every dependency is.
   - A test of `kage-core` names the version of the data, 2026f. Who moves
     the pin has to say so there.
4. **sqlx reads and writes times through `jiff-sqlx` 1.0.0.** sqlx itself
   knows only `chrono` and `time`. `crates/kage-store/sqlx.toml` tells its
   macros which types a moment and a day of the database are; that needs
   sqlx's feature `sqlx-toml` and holds for the whole crate. The wrapper
   stays inside `kage-store`, whose public types carry `jiff::Timestamp`. No
   column, no query and no migration changes.
5. **The OpenAPI document does not change.** utoipa has nothing for jiff 1.x,
   so each member says its type itself (`value_type`, `format = DateTime`).
   The sidecar's contract does not change either.
6. **The ignored advisories.** `deny.toml` ignores none any more.
   `.cargo/audit.toml` keeps -0543: cargo-audit reads `Cargo.lock`, where
   `serde_with` names `chrono` as an optional dependency. It comes with
   `testcontainers`, for tests only, and no build of Kage has `chrono` in it.

## Where jiff differs, and what Kage does

| `chrono` | `jiff` | What Kage does |
|---|---|---|
| A zone's name must have the right letter case | `europe/vienna` is found too | `is_zone` takes only the database's own spelling. Else a name of a geo lookup or of the operator's list would reach the browser in a spelling no computer has |
| No zone `Factory` or `Etc/Unknown` | Both are found | Refused: no place has them |
| A time in a spring gap is none | It is moved on by the gap's length (02:30 becomes 03:30) | Keeps its rule: the first instant after the gap (03:00) |
| The last moment is in the year 262142 | 9999-12-30T22:00:00.999999999Z | Sites write 31 December 9999 for "never". Such a date of a cookie, a header, a sitemap or a page is the last moment, not an unreadable one. Sums of dates that could pass it stop there (`kage_core::duration::after`) |
| Years before 0 have four digits | Six: `-004713-11-25` | The API reads the longer form |
| `.100Z` in JSON: 0, 3, 6 or 9 digits of a second | `.1Z`: only the digits needed | Nothing: the number varied before, and every reader takes any (below) |
| `:60` is a leap second | Read as `:59` | Matters for a page's dates and a sitemap's only |
| `parse_from_rfc3339` is strict | The reader takes more forms of ISO 8601 | One reader, `kage_crawl::written`, for the dates of pages and sitemaps. It checks the form itself before jiff reads the numbers: `YYYY-MM-DD`, then `HH:MM` with or without seconds, then `Z` or an offset |

So the number of digits after the point varies, from none to nine. All that
reads a time Kage writes was looked at:

- The sidecar's schemas (`z.iso.datetime()`) take any number, and it reckons
  with `Date`, which does too. A test of the contract holds both.
- The generated TypeScript client has a time as a text, and the client
  written on it reads it with `Date`.
- A webhook's body is signed as the text that is sent and stored. The time
  in its header is whole seconds.
- What is stored as JSON is read back into a `Timestamp`, and no query reads
  a time out of JSON. Times are sorted and compared as timestamps, in Rust
  and in Postgres, never as text.

Seeds that hold a time use its milliseconds as an `i64`, and a page's cursor
its microseconds. Both are the same numbers as before, so recorded seeds
replay. Postgres keeps microseconds as before.

## What a site could see

The zone, the midnight and the waking hours of a persona come from this data.
All offsets of 2026 to 2028 were compared for every zone both crates have:
only the fifteen of F495 differ, and there the newer data is right. A browser
reckons with the zones of its own build, which this does not touch.

## What was not chosen

- **The image's zone data.** The tests on a developer's machine, in CI and in
  the image would each have their own.
- **`time` 0.3.** sqlx and utoipa support it, but it has no IANA zones, so a
  second crate would be needed for a persona's day.
- **Own types in place of `jiff-sqlx`.** They would repeat what jiff's author
  maintains.
- **Staying on `chrono` until sqlx supports `jiff`.** There is no date for
  that, and the exception ended on 2027-03-31.
