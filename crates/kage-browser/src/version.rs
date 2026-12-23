//! Which contract a sidecar speaks (spec §10.2).
//!
//! Kage and its sidecars are upgraded together. A sidecar that was left
//! behind still answers, but it refuses every request that uses what its
//! contract does not know yet, and nothing else says why.

use crate::contract::CONTRACT_VERSION;

/// `major.minor.patch` as numbers; `None` for anything else.
fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let read = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(read)
}

/// Whether the contract version a sidecar reported
/// ([`HealthResponse::contract_version`](crate::contract::HealthResponse))
/// is older than the one Kage was built against ([`CONTRACT_VERSION`]). One
/// that cannot be read is not called older.
pub fn is_older_contract(reported: &str) -> bool {
    numbers(reported)
        .zip(numbers(CONTRACT_VERSION))
        .is_some_and(|(reported, ours)| reported < ours)
}

#[cfg(test)]
mod tests {
    use super::{CONTRACT_VERSION, is_older_contract, numbers};

    #[test]
    fn only_a_version_that_comes_before_kages_own_is_older() {
        let [major, minor, patch] = numbers(CONTRACT_VERSION).unwrap();
        assert!(!is_older_contract(CONTRACT_VERSION));
        // 2.1.0 had 1.9.0, which is before 1.11.0 as numbers only.
        for older in ["1.9.0", "1.0.0", "0.99.99"] {
            assert!(is_older_contract(older), "{older}");
        }
        for newer in [
            format!("{major}.{minor}.{}", patch + 1),
            format!("{major}.{}.0", minor + 1),
            format!("{}.0.0", major + 1),
        ] {
            assert!(!is_older_contract(&newer), "{newer}");
        }
        for unreadable in ["", "1", "1.9", "1.9.0.0", "1.9.x", "1.9.0-rc.1", "v1.9.0"] {
            assert!(!is_older_contract(unreadable), "{unreadable}");
        }
    }
}
