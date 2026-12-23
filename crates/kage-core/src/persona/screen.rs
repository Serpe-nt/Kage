//! The screen class of a persona (spec §6.1 step 3, follow-up F19).
//!
//! The engines' generators hold real devices, but not all of them make a
//! coherent persona here. Both engines present a device pixel ratio of 1,
//! so a size that only exists as a scaled one is a contradiction a page can
//! compute: 1536x864 is 1920x1080 at 125 %, and a Mac notebook's own 1728x1117
//! always comes with a ratio of 2. Measured in milestone M6 on the pinned
//! generators (`m6-evidence/experiments/`):
//!
//! - The Firefox generator has about one recorded device per size. For
//!   Windows a third of its draws are 1376x774, one user's custom scaling
//!   that every Camoufox installation draws equally often; another fifth
//!   are scaled sizes; the device at 1680x1050 has its window outside its
//!   own screen. For macOS most draws are a notebook's built-in panel.
//! - Asking the generator for an exact size works for every size it holds:
//!   the document is then that real device's record.
//!
//! Kage therefore draws a class from its own table and sends it as exact
//! bounds. A table lists only sizes that are physical panels, that the
//! pinned generator holds a device for, and that were measured coherent;
//! never 1280x720, the default of headless tools. For macOS that leaves a
//! Mac with an external display, the only kind of Mac a ratio of 1 fits.
//!
//! The second Firefox generator (ADR 0019) has more devices per size, with
//! windows of their own, but for fewer sizes, and for Windows only. Its table
//! holds every class of the Windows table whose devices have at least three
//! different windows that pass its checks, with the shares these classes have
//! there; a test of the sidecar counts the windows in the installed model and
//! compares the lists.
//!
//! Draws are independent per persona: a real sample of households clusters
//! on 1920x1080 too. The tables are [`super::TABLES_VERSION`]; a persona
//! keeps the screen it was generated with.

use super::FirefoxGenerator;
use crate::domain::{ClaimedOs, Engine};
use crate::seed::Seed;

/// A screen size a persona may have, with its share among the personas of
/// its engine and system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScreenClass {
    /// Width in CSS pixels, which are device pixels here.
    pub width: u32,
    /// Height in CSS pixels.
    pub height: u32,
    /// Share of the class, relative to the sum of the table's weights.
    pub weight: u32,
}

const fn class(width: u32, height: u32, weight: u32) -> ScreenClass {
    ScreenClass {
        width,
        height,
        weight,
    }
}

/// Firefox claiming Windows. Left out on purpose: 1376x774, the scaled
/// sizes (1707x960, 1707x1067, 2176x1224, 3072x1728) and 1680x1050.
const FIREFOX_WINDOWS: &[ScreenClass] = &[
    class(1920, 1080, 60),
    class(2560, 1440, 18),
    class(1600, 900, 10),
    class(3440, 1440, 8),
    class(3840, 1080, 4),
];

/// Firefox claiming macOS: external displays only.
const FIREFOX_MACOS: &[ScreenClass] = &[
    class(2560, 1440, 40),
    class(1920, 1080, 30),
    class(3440, 1440, 12),
    class(2560, 1600, 10),
    class(1680, 1050, 8),
];

/// The second Firefox generator claiming Windows (ADR 0019). Left out:
/// 1600x900, whose recorded devices all have one and the same window, and
/// 3840x1080, which none has.
const OFFICIAL_WINDOWS: &[ScreenClass] = &[
    class(1920, 1080, 60),
    class(2560, 1440, 18),
    class(3440, 1440, 8),
];

/// Chrome on Linux. No 4K: software WebGL is slow at that size and
/// screenshots are large.
const CHROMIUM_LINUX: &[ScreenClass] = &[
    class(1920, 1080, 50),
    class(2560, 1440, 20),
    class(1680, 1050, 6),
    class(1366, 768, 6),
    class(1440, 900, 5),
    class(1600, 900, 4),
    class(1920, 1200, 4),
    class(2560, 1600, 3),
    class(1280, 800, 2),
];

/// The screen classes of an engine and claimed system; `generator` matters
/// for Firefox only. Empty for a
/// combination that is not in the default mix and was not measured
/// (firefox on Linux, chromium claiming another system): its personas take
/// what the generator draws inside its default bounds. Empty too for macOS
/// with the second generator, which makes none: see
/// [`FirefoxGenerator::for_os`].
pub const fn classes(
    engine: Engine,
    os: ClaimedOs,
    generator: FirefoxGenerator,
) -> &'static [ScreenClass] {
    match (engine, os, generator) {
        (Engine::Firefox, ClaimedOs::Windows, FirefoxGenerator::CamoufoxJs) => FIREFOX_WINDOWS,
        (Engine::Firefox, ClaimedOs::Macos, FirefoxGenerator::CamoufoxJs) => FIREFOX_MACOS,
        (Engine::Firefox, ClaimedOs::Windows, FirefoxGenerator::Camoufox) => OFFICIAL_WINDOWS,
        (Engine::Chromium, ClaimedOs::Linux, _) => CHROMIUM_LINUX,
        _ => &[],
    }
}

/// Draws the screen class of a persona from its seed, by weight. `None`
/// when the engine and system have no table.
pub fn draw(
    engine: Engine,
    os: ClaimedOs,
    generator: FirefoxGenerator,
    seed: &Seed,
) -> Option<ScreenClass> {
    let table = classes(engine, os, generator);
    let total: u64 = table.iter().map(|class| u64::from(class.weight)).sum();
    if total == 0 {
        return None;
    }
    let mut pick = seed.child("screen-class").rng().int_inclusive(1, total);
    table.iter().copied().find(|class| {
        let weight = u64::from(class.weight);
        if pick <= weight {
            return true;
        }
        pick -= weight;
        false
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{ScreenClass, classes, draw};
    use crate::domain::{ClaimedOs, Engine};
    use crate::persona::FirefoxGenerator::{self, Camoufox, CamoufoxJs};
    use crate::seed::Seed;

    const TABLES: [(Engine, ClaimedOs, FirefoxGenerator); 4] = [
        (Engine::Firefox, ClaimedOs::Windows, CamoufoxJs),
        (Engine::Firefox, ClaimedOs::Macos, CamoufoxJs),
        (Engine::Firefox, ClaimedOs::Windows, Camoufox),
        (Engine::Chromium, ClaimedOs::Linux, CamoufoxJs),
    ];

    /// Sizes that are a larger panel scaled down, or a notebook's own panel
    /// that always comes with a ratio above 1, or a headless default.
    const NEVER: [(u32, u32); 12] = [
        (1376, 774),
        (1536, 864),
        (1707, 960),
        (1707, 1067),
        (2176, 1224),
        (3072, 1728),
        (1728, 1117),
        (1512, 982),
        (1710, 1107),
        (1800, 1169),
        (1280, 720),
        (800, 600),
    ];

    #[test]
    fn the_tables_are_the_ones_that_were_agreed() {
        let sizes = |engine, os| -> Vec<(u32, u32, u32)> {
            classes(engine, os, CamoufoxJs)
                .iter()
                .map(|class| (class.width, class.height, class.weight))
                .collect()
        };
        assert_eq!(
            sizes(Engine::Firefox, ClaimedOs::Windows),
            [
                (1920, 1080, 60),
                (2560, 1440, 18),
                (1600, 900, 10),
                (3440, 1440, 8),
                (3840, 1080, 4)
            ]
        );
        assert_eq!(
            sizes(Engine::Firefox, ClaimedOs::Macos),
            [
                (2560, 1440, 40),
                (1920, 1080, 30),
                (3440, 1440, 12),
                (2560, 1600, 10),
                (1680, 1050, 8)
            ]
        );
        assert_eq!(sizes(Engine::Chromium, ClaimedOs::Linux).len(), 9);
        for (engine, os, generator) in TABLES {
            let table = classes(engine, os, generator);
            let total: u32 = table.iter().map(|class| class.weight).sum();
            if generator == CamoufoxJs {
                assert_eq!(total, 100, "{engine} {os}");
            }
            for class in table {
                assert!(
                    !NEVER.contains(&(class.width, class.height)),
                    "{engine} {os}: {}x{}",
                    class.width,
                    class.height
                );
                // What the sidecar contract accepts as a screen.
                assert!((640..=7680).contains(&class.width));
                assert!((480..=4320).contains(&class.height));
            }
        }
        // The incoherent Windows record is out; no 4K on software WebGL.
        assert!(
            !sizes(Engine::Firefox, ClaimedOs::Windows)
                .iter()
                .any(|(width, height, _)| (*width, *height) == (1680, 1050))
        );
        assert!(
            sizes(Engine::Chromium, ClaimedOs::Linux)
                .iter()
                .all(|(width, height, _)| *width <= 2560 && *height <= 1600)
        );
    }

    /// The second generator's classes are among the first's, with the same
    /// weights, so that their shares keep their proportion (ADR 0019).
    #[test]
    fn the_second_generators_table_is_a_part_of_the_firsts() {
        let first = classes(Engine::Firefox, ClaimedOs::Windows, CamoufoxJs);
        let second = classes(Engine::Firefox, ClaimedOs::Windows, Camoufox);
        assert_eq!(second.len(), 3);
        assert!(second.iter().all(|class| first.contains(class)));
        assert_eq!(second.iter().map(|class| class.weight).sum::<u32>(), 86);
    }

    /// What draws a system's personas has a table for it; Linux has none
    /// with the second generator, and the configuration refuses it.
    #[test]
    fn macos_stays_with_the_first_generator_whatever_is_set() {
        for set in [CamoufoxJs, Camoufox] {
            assert_eq!(set.for_os(ClaimedOs::Macos), CamoufoxJs);
            assert_eq!(set.for_os(ClaimedOs::Windows), set);
            assert_eq!(set.for_os(ClaimedOs::Linux), set);
            for os in [ClaimedOs::Windows, ClaimedOs::Macos] {
                assert_ne!(classes(Engine::Firefox, os, set.for_os(os)), []);
            }
        }
        assert_eq!(classes(Engine::Firefox, ClaimedOs::Macos, Camoufox), []);
        assert_eq!(classes(Engine::Firefox, ClaimedOs::Linux, Camoufox), []);
    }

    #[test]
    fn draws_follow_the_weights() {
        for (engine, os, generator) in TABLES {
            let table = classes(engine, os, generator);
            let total: u32 = table.iter().map(|class| class.weight).sum();
            let mut drawn: BTreeMap<(u32, u32), u32> = BTreeMap::new();
            let runs = 20_000_u32;
            for index in 0..runs {
                let class = draw(engine, os, generator, &Seed::from_u64(u64::from(index))).unwrap();
                *drawn.entry((class.width, class.height)).or_default() += 1;
            }
            for class in table {
                let share = f64::from(drawn[&(class.width, class.height)]) / f64::from(runs);
                let expected = f64::from(class.weight) / f64::from(total);
                assert!(
                    (share - expected).abs() < 0.015,
                    "{engine} {os} {}x{}: {share:.3} instead of {expected}",
                    class.width,
                    class.height
                );
            }
        }
    }

    /// How many distinct screens twenty personas have, and how many share
    /// the most common one.
    fn variety(screens: &[ScreenClass]) -> (usize, usize) {
        let mut counts: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for class in screens {
            *counts.entry((class.width, class.height)).or_default() += 1;
        }
        (counts.len(), counts.values().max().copied().unwrap_or(0))
    }

    /// The screen half of the acceptance criterion of milestone M6, on
    /// twenty seeds: every screen is from the table, there are at least
    /// three, and none is on more than three quarters of the personas. The
    /// processor half is the generator's and is tested in the sidecar.
    #[test]
    fn twenty_seeds_of_one_kind_have_at_least_three_screens_and_none_dominates() {
        for (engine, os, generator) in TABLES.into_iter().filter(|table| table.2 == CamoufoxJs) {
            let screens: Vec<ScreenClass> = (0..20_u64)
                .map(|persona| draw(engine, os, generator, &Seed::from_u64(persona)).unwrap())
                .collect();
            for class in &screens {
                assert!(classes(engine, os, generator).contains(class));
            }
            let (distinct, most) = variety(&screens);
            assert!(distinct >= 3, "{engine} {os}: only {distinct} screens");
            assert!(most <= 15, "{engine} {os}: {most} of 20 share one screen");
        }
    }

    /// The same over many pools. The draws are independent, as households
    /// are, so this is a statement about nearly all pools and not about
    /// every one: with 1920x1080 on 60 % of the Windows personas, sixteen
    /// of twenty share it in about one pool in twenty.
    #[test]
    fn nearly_every_pool_of_twenty_has_that_variety() {
        for (engine, os, generator) in TABLES {
            let pools = 2_000_u32;
            let mut three_or_more = 0_u32;
            let mut none_dominates = 0_u32;
            for pool in 0..pools {
                let screens: Vec<ScreenClass> = (0..20_u64)
                    .map(|persona| {
                        let seed =
                            Seed::derive("pool", &[&pool.to_le_bytes(), &persona.to_le_bytes()]);
                        draw(engine, os, generator, &seed).unwrap()
                    })
                    .collect();
                let (distinct, most) = variety(&screens);
                three_or_more += u32::from(distinct >= 3);
                none_dominates += u32::from(most <= 15);
            }
            let share = |count: u32| f64::from(count) / f64::from(pools);
            // The second generator has three screens and no more,
            // so its pools are less varied. ADR 0019 says so and why.
            let (varied, even) = match generator {
                CamoufoxJs => (0.98, 0.92),
                Camoufox => (0.80, 0.70),
            };
            assert!(
                share(three_or_more) >= varied,
                "{engine} {os}: three screens or more in {:.3} of the pools",
                share(three_or_more)
            );
            assert!(
                share(none_dominates) >= even,
                "{engine} {os}: no dominating screen in {:.3} of the pools",
                share(none_dominates)
            );
        }
    }

    #[test]
    fn one_persona_has_one_screen_and_unmeasured_kinds_have_no_table() {
        let seed = Seed::from_u64(42);
        assert_eq!(
            draw(Engine::Firefox, ClaimedOs::Windows, CamoufoxJs, &seed),
            draw(Engine::Firefox, ClaimedOs::Windows, CamoufoxJs, &seed)
        );
        for (engine, os) in [
            (Engine::Firefox, ClaimedOs::Linux),
            (Engine::Chromium, ClaimedOs::Windows),
            (Engine::Chromium, ClaimedOs::Macos),
        ] {
            for generator in [CamoufoxJs, Camoufox] {
                assert_eq!(classes(engine, os, generator), []);
                assert_eq!(draw(engine, os, generator, &seed), None);
            }
        }
    }
}
