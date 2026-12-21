//! What one persona reads of a site in a day, and how many such days a
//! volume takes (spec §11).
//!
//! Kage limits nobody's volume: the caller decides how much is asked of a
//! site and of how many visitors, and is told when it is more than those
//! visitors read there in a day. This is the arithmetic of that notice.

use std::time::Duration;

use crate::pacing::PacingProfile;

impl PacingProfile {
    /// The most pages one persona reads of a site in a day under this
    /// profile, when it is awake for `awake`: the daily cap, or what the
    /// gaps and the breaks leave room for where that is fewer. At least one.
    ///
    /// Only the pacing is looked at, in the middle of the persona's own
    /// paces: the time spent on a page, which the level and the site
    /// decide, makes a day shorter than this, never longer.
    pub fn pages_in_a_day(&self, awake: Duration) -> u32 {
        let middle =
            |range: crate::pacing::IntRange| f64::midpoint(range.min.into(), range.max.into());
        let burst = middle(self.burst_pages);
        let burst_break = self.burst_break_ms.mean();
        // The long break after a visit takes the place of its last burst's.
        let breaks = match (self.visit_bursts, &self.visit_break_ms) {
            (Some(bursts), Some(away)) => {
                let bursts = middle(bursts);
                ((bursts - 1.0) * burst_break + away.mean()) / (bursts * burst)
            }
            _ => burst_break / burst,
        };
        let room = awake.as_secs_f64() * 1000.0 / (self.gap_ms.mean() + breaks);
        // A float-to-integer `as` saturates and maps NaN to zero: a profile
        // without any pause leaves the cap alone.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let room = room as u32;
        self.daily_cap_per_persona_per_domain.min(room).max(1)
    }
}

/// Pages of one site under one pacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paced {
    /// The most one persona reads of the site in a day under the pacing
    /// ([`PacingProfile::pages_in_a_day`]).
    pub a_day: u32,
    /// The pages asked under it.
    pub pages: u64,
}

/// The caps of `paced`, lowest first, each with the pages of it and of the
/// caps below it; `before` with the highest.
fn levels(paced: &[Paced], before: u64) -> Vec<(u32, u64)> {
    let mut caps: Vec<Paced> = paced.iter().copied().filter(|one| one.pages > 0).collect();
    caps.sort_by_key(|one| one.a_day);
    let mut levels: Vec<(u32, u64)> = Vec::with_capacity(caps.len());
    let mut pages = 0_u64;
    for one in caps {
        pages = pages.saturating_add(one.pages);
        let a_day = one.a_day.max(1);
        match levels.last_mut() {
            Some(last) if last.0 == a_day => last.1 = pages,
            _ => levels.push((a_day, pages)),
        }
    }
    if let Some(last) = levels.last_mut() {
        last.1 = last.1.saturating_add(before);
    }
    levels
}

/// How many days `visitors` personas need to read `paced`, with `before`
/// pages of theirs on the site counted already, and the day's pages of the
/// pacing that decides it; `None` when nothing is asked.
///
/// A persona's day on a site is one count, held against the cap of the page
/// in hand (spec §11): a page under a lower cap is read only while the count
/// is below that cap. So `visitors` read everything in `days` when, for each
/// cap, the pages under it and under the lower ones are at most `days ×
/// visitors × cap`, and they do when they read the lowest caps first. The
/// pages counted already, whose pacing is not known, count with the highest
/// cap, where they hold up the least: a notice is never told for them alone.
pub fn days_of_reading(paced: &[Paced], before: u64, visitors: u32) -> Option<(u64, u32)> {
    let visitors = u64::from(visitors.max(1));
    levels(paced, before)
        .into_iter()
        .map(|(a_day, pages)| {
            let a_day_of_all = visitors.saturating_mul(u64::from(a_day));
            (pages.div_ceil(a_day_of_all).max(1), a_day)
        })
        // The most days; of as many, the lowest cap.
        .reduce(|most, one| if one.0 > most.0 { one } else { most })
}

/// How many of `paced` and `before` are certainly not read by `visitors`
/// personas in `days` days: what the caps leave over, whatever the order.
pub fn unread_after(paced: &[Paced], before: u64, visitors: u32, days: u64) -> u64 {
    let visitors = u64::from(visitors.max(1));
    levels(paced, before)
        .into_iter()
        .map(|(a_day, pages)| {
            let most = days
                .saturating_mul(visitors)
                .saturating_mul(u64::from(a_day));
            pages.saturating_sub(most)
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Paced, days_of_reading, unread_after};
    use crate::pacing::{
        Distribution, IntRange, Lognormal, PacingProfile, PacingProfiles, Uniform,
    };

    const SHIPPED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../policies/pacing-profiles.yaml"
    ));

    const DAY: Duration = Duration::from_hours(16);

    /// One page every `gap_ms`, ten to a burst, no break, at most 300 a day.
    fn even(gap_ms: f64) -> PacingProfile {
        PacingProfile {
            gap_ms: Distribution::Uniform(Uniform {
                min: gap_ms,
                max: gap_ms,
            }),
            burst_pages: IntRange { min: 10, max: 10 },
            burst_break_ms: Distribution::Uniform(Uniform { min: 0.0, max: 0.0 }),
            daily_cap_per_persona_per_domain: 300,
            domain_concurrency: 3,
            domain_rpm: 20,
            visit_bursts: None,
            visit_break_ms: None,
            rest_ms: None,
        }
    }

    #[test]
    fn a_day_under_the_shipped_profiles_is_their_daily_cap() {
        let profiles = PacingProfiles::from_yaml(SHIPPED).unwrap();
        for (name, pages) in [("human", 300), ("fast", 5000), ("patient", 150)] {
            assert_eq!(profiles.get(name).unwrap().pages_in_a_day(DAY), pages);
        }
    }

    #[test]
    fn a_slow_pacing_leaves_room_for_fewer_pages_than_its_cap() {
        // Ten minutes a page: 96 pages in 16 hours.
        let slow = even(600_000.0);
        assert_eq!(slow.pages_in_a_day(DAY), 96);
        // An hour's break after every ten pages: 100 + 60 minutes for ten.
        let breaks = PacingProfile {
            burst_break_ms: Distribution::Uniform(Uniform {
                min: 3_000_000.0,
                max: 4_200_000.0,
            }),
            ..slow
        };
        assert_eq!(breaks.pages_in_a_day(DAY), 60);
        // Two bursts a visit: 200 + 60 minutes, then four hours away.
        let visits = PacingProfile {
            visit_bursts: Some(IntRange { min: 2, max: 2 }),
            visit_break_ms: Some(Distribution::Uniform(Uniform {
                min: 14_400_000.0,
                max: 14_400_000.0,
            })),
            ..breaks
        };
        assert_eq!(visits.pages_in_a_day(DAY), 38);
        // The middle of a log-normal is not its median: the long gaps count.
        let skewed = PacingProfile {
            gap_ms: Distribution::Lognormal(Lognormal {
                median: 600_000.0,
                p95: 2_400_000.0,
                min: None,
                max: None,
            }),
            ..slow
        };
        assert_eq!(skewed.pages_in_a_day(DAY), 67);
    }

    #[test]
    fn a_day_is_at_least_one_page_and_never_more_than_the_cap() {
        assert_eq!(even(1e12).pages_in_a_day(DAY), 1);
        assert_eq!(even(0.0).pages_in_a_day(DAY), 300);
        // A p95 so far out that the mean is infinite.
        let endless = PacingProfile {
            gap_ms: Distribution::Lognormal(Lognormal {
                median: 1.0,
                p95: f64::MAX,
                min: None,
                max: None,
            }),
            ..even(0.0)
        };
        assert_eq!(endless.pages_in_a_day(DAY), 1);
    }

    const fn paced(a_day: u32, pages: u64) -> Paced {
        Paced { a_day, pages }
    }

    #[test]
    fn a_volume_is_beyond_a_day_from_the_first_page_over_it() {
        let days = |pages, visitors, a_day| {
            days_of_reading(&[paced(a_day, pages)], 0, visitors).map(|(days, _)| days)
        };
        assert_eq!(days(0, 1, 300), None);
        assert_eq!(days(299, 1, 300), Some(1));
        assert_eq!(days(300, 1, 300), Some(1));
        assert_eq!(days(301, 1, 300), Some(2));
        assert_eq!(days(600, 1, 300), Some(2));
        assert_eq!(days(601, 1, 300), Some(3));
        assert_eq!(days(900, 3, 300), Some(1));
        assert_eq!(days(901, 3, 300), Some(2));
        // Nobody reads nothing: a zero is a one.
        assert_eq!(days(5, 0, 0), Some(5));
        assert_eq!(days(u64::MAX, u32::MAX, u32::MAX), Some(2));
        // Pages counted already count with the day's.
        assert_eq!(days_of_reading(&[paced(300, 1)], 300, 1), Some((2, 300)));
        assert_eq!(days_of_reading(&[paced(300, 1)], 299, 1), Some((1, 300)));
    }

    #[test]
    fn pages_of_several_pacings_are_a_day_when_some_order_fits_one() {
        // 4999 pages under `fast` and one under `patient`: the patient page
        // first, then the fast ones, is one day of one persona.
        let mixed = [paced(5000, 4999), paced(150, 1)];
        assert_eq!(days_of_reading(&mixed, 0, 1), Some((1, 150)));
        assert_eq!(unread_after(&mixed, 0, 1, 1), 0);
        // A page more under `fast` is over the day of the fast cap.
        let over = [paced(5000, 5000), paced(150, 1)];
        assert_eq!(days_of_reading(&over, 0, 1), Some((2, 5000)));
        assert_eq!(unread_after(&over, 0, 1, 1), 1);
        // 151 patient pages are over a day whatever else is asked.
        let patient = [paced(5000, 10), paced(150, 151)];
        assert_eq!(days_of_reading(&patient, 0, 1), Some((2, 150)));
        assert_eq!(unread_after(&patient, 0, 1, 1), 1);
        // Two pacings of one cap are one.
        let same = [paced(300, 200), paced(300, 101)];
        assert_eq!(days_of_reading(&same, 0, 1), Some((2, 300)));
        // Pages counted already are held against the highest cap only.
        assert_eq!(
            days_of_reading(&[paced(150, 150), paced(5000, 1)], 4000, 1),
            Some((1, 150))
        );
        assert_eq!(
            days_of_reading(&[paced(150, 150), paced(5000, 1)], 4850, 1),
            Some((2, 5000))
        );
    }

    #[test]
    fn what_is_left_after_some_days_is_what_no_order_reads_in_them() {
        let one = [paced(300, 3000)];
        assert_eq!(unread_after(&one, 0, 1, 8), 600);
        assert_eq!(unread_after(&one, 0, 2, 8), 0);
        assert_eq!(unread_after(&one, 600, 1, 8), 1200);
        assert_eq!(unread_after(&[], 600, 1, 1), 0);
        assert_eq!(
            unread_after(&[paced(1, u64::MAX)], 0, u32::MAX, u64::MAX),
            0
        );
    }
}
