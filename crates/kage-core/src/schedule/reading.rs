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

/// How many days `visitors` personas need for `pages` pages of a site of
/// which each reads `pages_in_a_day`; `None` when a day is enough.
pub fn days_beyond_one(pages: u64, visitors: u32, pages_in_a_day: u32) -> Option<u64> {
    let a_day = u64::from(visitors.max(1)) * u64::from(pages_in_a_day.max(1));
    (pages > a_day).then(|| pages.div_ceil(a_day))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::days_beyond_one;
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

    #[test]
    fn a_volume_is_beyond_a_day_from_the_first_page_over_it() {
        assert_eq!(days_beyond_one(0, 1, 300), None);
        assert_eq!(days_beyond_one(299, 1, 300), None);
        assert_eq!(days_beyond_one(300, 1, 300), None);
        assert_eq!(days_beyond_one(301, 1, 300), Some(2));
        assert_eq!(days_beyond_one(600, 1, 300), Some(2));
        assert_eq!(days_beyond_one(601, 1, 300), Some(3));
        assert_eq!(days_beyond_one(900, 3, 300), None);
        assert_eq!(days_beyond_one(901, 3, 300), Some(2));
        // Nobody reads nothing: a zero is a one.
        assert_eq!(days_beyond_one(5, 0, 0), Some(5));
        assert_eq!(days_beyond_one(u64::MAX, u32::MAX, u32::MAX), Some(2));
    }
}
