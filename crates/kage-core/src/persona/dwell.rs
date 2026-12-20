//! How long a persona stays on a page when nobody asks for a time (spec
//! §10.4).
//!
//! Every persona has a dwell of its own, a log-normal whose median and
//! spread are part of its motor profile. The behavior engine draws that
//! profile from the persona's seed, and paces a flow by it; a page's dwell
//! is drawn here, because only Kage knows the site's `min_dwell` and the
//! contract's human dwell takes no floor (follow-up F59). [`habitual`]
//! therefore repeats the engine's derivation, bit for bit, so that a
//! persona is one person on its pages and in its flows.
//!
//! **The coupling**: [`habitual`] must give what `motorProfile(seed).dwell`
//! of `sidecar/packages/engine-core/src/behavior/profile.ts` gives. The
//! engine's profile is versioned by its label ([`MOTOR_PROFILE_LABEL`]); a
//! new version there means a new version here. The test's vectors come from
//! running that code.

use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::seed::Seed;

/// The behavior engine's derivation tag (`seeded-random.ts`).
const ENGINE_TAG: &[u8] = b"kage-sidecar-seed-v1";

/// The label of the stream the engine draws a motor profile from
/// (`profile.ts`).
const MOTOR_PROFILE_LABEL: &[u8] = b"motor-profile-v1";

/// How many numbers of that stream come before the dwell: one for every
/// trait of the profile above it.
const TRAITS_BEFORE_THE_DWELL: usize = 24;

/// The range of the personas' median dwells, in milliseconds
/// (`HUMAN_BOUNDS.dwellMedian`).
const MEDIAN_MS: (f64, f64) = (4_500.0, 8_100.0);

/// The range of the sigmas of the logarithm of a dwell
/// (`HUMAN_BOUNDS.dwellSigma`).
const SIGMA: (f64, f64) = (0.45, 0.85);

/// The longest a persona stays on a page of its own accord (spec §10.4,
/// `HUMAN_BOUNDS.dwellCapMs`), unless the site's floor asks for more.
const CAP_MS: f64 = 45_000.0;

/// The longest dwell the sidecar's contract takes.
const CONTRACT_CAP_MS: f64 = 120_000.0;

/// 2^-53: scales a 53-bit integer onto the unit interval.
const UNIT_SCALE: f64 = 1.0 / 9_007_199_254_740_992.0;

/// The dwell that is a persona's own: a log-normal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Habit {
    /// The median in milliseconds.
    pub median_ms: f64,
    /// The standard deviation of the logarithm.
    pub sigma: f64,
}

/// The stream the behavior engine draws from: xoshiro256** started by
/// SHA-256 (`SeededRandom` in `seeded-random.ts`).
struct EngineStream([u64; 4]);

impl EngineStream {
    fn new(persona: &Seed, label: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(ENGINE_TAG);
        hasher.update([0]);
        hasher.update(label);
        hasher.update([0]);
        // The engine is given the seed as Kage prints it.
        hasher.update(persona.to_string().as_bytes());
        let digest: [u8; 32] = hasher.finalize().into();
        let mut state = [0; 4];
        for (word, bytes) in state.iter_mut().zip(digest.as_chunks::<8>().0) {
            *word = u64::from_le_bytes(*bytes);
        }
        Self(state)
    }

    fn next_u64(&mut self) -> u64 {
        let [s0, s1, s2, s3] = self.0;
        let result = s1.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let (n2, n3) = (s2 ^ s0, s3 ^ s1);
        self.0 = [s0 ^ n3, s1 ^ n2, n2 ^ (s1 << 17), n3.rotate_left(45)];
        result
    }

    fn uniform(&mut self, (min, max): (f64, f64)) -> f64 {
        // The top 53 bits: exact in a double.
        #[allow(clippy::cast_precision_loss)]
        let unit = (self.next_u64() >> 11) as f64 * UNIT_SCALE;
        min + unit * (max - min)
    }
}

/// The dwell of a persona, from its seed: the same for life, and the one
/// the behavior engine paces the persona's flows by.
pub fn habitual(persona: &Seed) -> Habit {
    let mut stream = EngineStream::new(persona, MOTOR_PROFILE_LABEL);
    for _ in 0..TRAITS_BEFORE_THE_DWELL {
        stream.next_u64();
    }
    let median_ms = stream.uniform(MEDIAN_MS).round();
    let sigma = (stream.uniform(SIGMA) * 1_000.0).round() / 1_000.0;
    Habit { median_ms, sigma }
}

/// The median of a persona's dwells above a floor of `floor_ms`: its own,
/// moved up by as much as one and a half times the floor is more than the
/// shortest median a persona may have (F59).
fn median_above(habit: Habit, floor_ms: f64) -> f64 {
    habit.median_ms + (1.5 * floor_ms - MEDIAN_MS.0).max(0.0)
}

/// How long a persona stays on one page nobody named a time for: drawn
/// from the attempt's seed around the persona's own median, never below
/// `floor` (the site's `min_dwell`) and never above the cap of 45 s.
///
/// A draw outside the two is drawn again, never moved to the nearer one: a
/// pile of pages left after exactly the same time would be a signature of
/// its own. Where one and a half times the floor is more than the shortest
/// median a persona may have, every persona's median moves up by the
/// difference, and the cap is three times the floor, as for a still visit:
/// the dwells stay spread above any floor, and each persona keeps a median
/// of its own, as far from the others' as it was (F59). A floor of up to
/// 3 s, the default of 2 s among them, changes nothing.
pub fn draw(persona: &Seed, floor: Duration, attempt: &Seed) -> Duration {
    let habit = habitual(persona);
    let floor_ms = (floor.as_secs_f64() * 1_000.0).clamp(0.0, CONTRACT_CAP_MS / 2.0);
    let cap = CAP_MS.max(3.0 * floor_ms).min(CONTRACT_CAP_MS);
    let median = median_above(habit, floor_ms);
    let mut rng = attempt.child("own-dwell").rng();
    // Almost one draw in three is inside at the least (a floor of 60 s, the
    // longest median and the widest spread), whatever the persona and the
    // floor: the loop ends for any seed there will ever be, and the bound
    // only keeps that from being a matter of faith.
    let mut drawn = median;
    for _ in 0..256 {
        let value = median * (habit.sigma * rng.standard_normal()).exp();
        if (floor_ms..=cap).contains(&value) {
            drawn = value;
            break;
        }
    }
    Duration::from_secs_f64(drawn / 1_000.0)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use sha2::{Digest, Sha256};

    use super::{Habit, draw, habitual, median_above};
    use crate::seed::Seed;

    fn vector_seed(index: u32) -> Seed {
        Seed::from_bytes(Sha256::digest(format!("dwell vector {index}")).into())
    }

    /// What `motorProfile(seed).dwell` gives, computed by running the
    /// sidecar's `behavior/profile.ts` over the same 400 seeds.
    #[test]
    fn a_personas_dwell_is_the_one_the_behavior_engine_gives_it() {
        let first: Vec<(f64, f64)> = (0..8)
            .map(|index| {
                let Habit { median_ms, sigma } = habitual(&vector_seed(index));
                (median_ms, sigma)
            })
            .collect();
        assert_eq!(
            first,
            [
                (5630.0, 0.78),
                (7898.0, 0.527),
                (6765.0, 0.478),
                (6813.0, 0.622),
                (5241.0, 0.795),
                (6096.0, 0.698),
                (6938.0, 0.774),
                (6608.0, 0.504),
            ]
        );
        // And all four hundred, as the digest of `median sigma` lines.
        let lines: Vec<String> = (0..400)
            .map(|index| {
                let Habit { median_ms, sigma } = habitual(&vector_seed(index));
                format!("{median_ms} {sigma}")
            })
            .collect();
        let digest = Sha256::digest(lines.join("\n"))
            .iter()
            .fold(String::new(), |text, byte| text + &format!("{byte:02x}"));
        assert_eq!(
            digest,
            "800bf5621f1d82f03f931ee03126c02414b71145b6ddea1fff801fd905c5758a"
        );
    }

    /// The dwells of 40 personas on 100 pages each, sorted.
    fn dwells(floor: Duration) -> Vec<Duration> {
        let mut drawn: Vec<Duration> = (0..40)
            .flat_map(|persona| {
                (0..100).map(move |page| {
                    draw(
                        &vector_seed(persona),
                        floor,
                        &Seed::from_u64(u64::from(persona * 1_000 + page)),
                    )
                })
            })
            .collect();
        drawn.sort_unstable();
        drawn
    }

    #[test]
    fn no_dwell_is_below_the_floor_and_none_piles_up_at_either_end() {
        // 500 ms to 45 s is what a policy may say; 2 s is the default.
        for floor in [500, 2_000, 6_000, 15_000, 45_000].map(Duration::from_millis) {
            let drawn = dwells(floor);
            let cap = (3 * floor).clamp(Duration::from_secs(45), Duration::from_mins(2));
            assert!(drawn[0] >= floor, "{floor:?}: {:?}", drawn[0]);
            assert!(drawn[3_999] <= cap, "{floor:?}: {:?}", drawn[3_999]);
            // No two pages are left after the same time, at the ends as
            // anywhere.
            let distinct: BTreeSet<Duration> = drawn.iter().copied().collect();
            assert!(distinct.len() > 3_990, "{floor:?}: {}", distinct.len());
            // The first twentieth above the floor holds no more than a
            // smooth shape puts there.
            let near = drawn
                .iter()
                .filter(|dwell| **dwell < floor.mul_f64(1.05))
                .count();
            assert!(near < 320, "{floor:?}: {near} of 4000 just above it");
        }
    }

    #[test]
    fn each_persona_keeps_a_median_of_its_own_above_any_floor() {
        let habits: Vec<Habit> = (0..400)
            .map(|index| habitual(&vector_seed(index)))
            .collect();
        let own: BTreeSet<u64> = habits
            .iter()
            .map(|habit| habit.median_ms.to_bits())
            .collect();
        for floor_ms in [500.0, 2_000.0, 3_000.0, 5_000.0, 15_000.0, 60_000.0] {
            let medians: Vec<f64> = habits
                .iter()
                .map(|habit| median_above(*habit, floor_ms))
                .collect();
            // As many medians as the personas have of their own, each as
            // far from the others as it was.
            let distinct: BTreeSet<u64> = medians.iter().map(|median| median.to_bits()).collect();
            assert_eq!(distinct.len(), own.len(), "{floor_ms}");
            let lift = medians[0] - habits[0].median_ms;
            for (median, habit) in medians.iter().zip(&habits) {
                assert!((median - habit.median_ms - lift).abs() < 1e-9, "{floor_ms}");
                assert!(*median >= 1.5 * floor_ms, "{floor_ms}: {median}");
            }
            // Up to 3 s, the default among them, nothing moves.
            if floor_ms <= 3_000.0 {
                assert!(lift.abs() < f64::EPSILON, "{floor_ms}: {lift}");
            }
        }
        // The lowest median comes to one and a half times the floor.
        let lowest = |floor_ms| {
            habits
                .iter()
                .map(|habit| median_above(*habit, floor_ms))
                .fold(f64::INFINITY, f64::min)
        };
        let shortest = habits
            .iter()
            .map(|habit| habit.median_ms)
            .fold(f64::INFINITY, f64::min);
        assert!((lowest(15_000.0) - (22_500.0 + shortest - 4_500.0)).abs() < 1e-9);
    }

    #[test]
    fn the_floor_a_site_has_by_default_leaves_the_personas_habit_alone() {
        let persona = vector_seed(2);
        let habit = habitual(&persona);
        let mut drawn: Vec<Duration> = (0..4_000)
            .map(|page| draw(&persona, Duration::from_secs(2), &Seed::from_u64(page)))
            .collect();
        drawn.sort_unstable();
        let median = drawn[2_000].as_secs_f64() * 1_000.0;
        // The few draws under 2 s are drawn again, which moves the median
        // by a hair.
        assert!(
            (habit.median_ms * 0.97..habit.median_ms * 1.06).contains(&median),
            "{median} for {habit:?}"
        );
        // The same attempt stays as long every time.
        let seed = Seed::from_u64(9);
        let floor = Duration::from_secs(2);
        assert_eq!(draw(&persona, floor, &seed), draw(&persona, floor, &seed));
        assert_ne!(
            draw(&persona, floor, &seed),
            draw(&vector_seed(3), floor, &seed)
        );
    }
}
