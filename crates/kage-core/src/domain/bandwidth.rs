//! Bytes through the forwarder (decision D5, spec §18).

use jiff::Timestamp;

use super::Exit;
use crate::ids::PersonaId;

/// The `domain` of bytes that passed outside any attempt: a browser's own
/// traffic while its window is open.
pub const IDLE_DOMAIN: &str = "(idle)";

/// What one persona, or the plain client, exchanged through the forwarder
/// in one hour while one domain was being fetched, by the connection it
/// left through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BandwidthUsage {
    /// Start of the hour, UTC.
    pub hour: Timestamp,
    /// The persona; `None` for a plain client's bytes (level 0).
    pub persona_id: Option<PersonaId>,
    /// The connection the bytes left through: the pool's are the provider's
    /// and count against the plan's budget, the host's do not.
    pub egress: Exit,
    /// The host being fetched while the bytes passed, or [`IDLE_DOMAIN`].
    pub domain: String,
    /// Bytes sent towards the proxy.
    pub bytes_up: u64,
    /// Bytes received from the proxy.
    pub bytes_down: u64,
}

impl BandwidthUsage {
    /// Both directions together: what the provider bills.
    pub const fn total(&self) -> u64 {
        self.bytes_up.saturating_add(self.bytes_down)
    }
}

/// The start of the hour an instant falls in.
pub fn hour_of(at: Timestamp) -> Timestamp {
    let hour = at.as_second().div_euclid(3600) * 3600;
    Timestamp::from_second(hour).unwrap_or(at)
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{BandwidthUsage, IDLE_DOMAIN, hour_of};
    use crate::domain::Exit;
    use crate::ids::PersonaId;

    #[test]
    fn an_hour_starts_on_the_hour() {
        let at = "2026-10-10T17:59:59Z".parse::<Timestamp>().unwrap()
            + jiff::SignedDuration::from_millis(999);
        let hour = "2026-10-10T17:00:00Z".parse::<Timestamp>().unwrap();

        assert_eq!(hour_of(at), hour);
        assert_eq!(hour_of(hour), hour);
        assert_eq!(
            hour_of(hour - jiff::SignedDuration::from_nanos(1)),
            hour - jiff::SignedDuration::from_hours(1)
        );
    }

    #[test]
    fn the_total_is_both_directions() {
        let usage = BandwidthUsage {
            hour: hour_of(Timestamp::now()),
            persona_id: Some(PersonaId::new()),
            egress: Exit::Pool,
            domain: IDLE_DOMAIN.to_owned(),
            bytes_up: 1200,
            bytes_down: 98_800,
        };

        assert_eq!(usage.total(), 100_000);
        assert_eq!(usage.domain, "(idle)");
        let huge = BandwidthUsage {
            bytes_up: u64::MAX,
            ..usage
        };
        assert_eq!(huge.total(), u64::MAX);
    }
}
