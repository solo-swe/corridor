//! How long to wait before reconnecting: 1 s, doubling to 60 s, with jitter (the design's §7.1).

use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

/// The wait before attempt `attempt` (from 1): a base of `first` that doubles each attempt up to `max`, and a point in
/// the upper half of it that `random` picks, so clients that lost the same link don't come back at once.
pub(super) fn delay(attempt: u32, first: Duration, max: Duration, random: u64) -> Duration {
    let doubling = 2_u32.saturating_pow(attempt.saturating_sub(1));
    let base = first.saturating_mul(doubling).min(max);
    let half = base / 2;
    let span = u128::from(u64::try_from(half.as_nanos()).unwrap_or(u64::MAX));
    let extra = (span * u128::from(random)) >> 64;
    half + Duration::from_nanos(u64::try_from(extra).unwrap_or(u64::MAX))
}

/// A random number, from the standard library's randomly keyed hasher.
pub(crate) fn random() -> u64 {
    RandomState::new().hash_one(std::time::SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);
    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn the_wait_doubles_from_1_s_up_to_60_s() {
        let bases: Vec<u64> = (1..=9)
            .map(|attempt| (delay(attempt, SECOND, MINUTE, 0) * 2).as_secs())
            .collect();
        assert_eq!(bases, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(delay(u32::MAX, SECOND, MINUTE, 0) * 2, MINUTE);
    }

    #[test]
    fn the_jitter_keeps_the_wait_in_the_upper_half() {
        assert_eq!(delay(3, SECOND, MINUTE, 0), 2 * SECOND);
        assert_eq!(delay(3, SECOND, MINUTE, u64::MAX / 2 + 1), 3 * SECOND);
        assert!(delay(3, SECOND, MINUTE, u64::MAX) < 4 * SECOND);
    }

    #[test]
    fn random_numbers_differ() {
        assert_ne!(random(), random());
    }
}
