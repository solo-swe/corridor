//! Percentiles and medians of samples.

use std::time::Duration;

/// A latency's p50 and p99.
#[derive(Debug, Clone, Copy)]
pub struct Latency {
    pub p50: Duration,
    pub p99: Duration,
}

impl Latency {
    /// The percentiles of `samples`, which must not be empty.
    pub fn of(mut samples: Vec<Duration>) -> Self {
        samples.sort_unstable();
        let at = |percent: usize| samples[(samples.len() - 1) * percent / 100];
        Self {
            p50: at(50),
            p99: at(99),
        }
    }

    /// This latency less `baseline`'s, percentile by percentile: corridor's own cost.
    pub fn minus(self, baseline: Self) -> Self {
        Self {
            p50: self.p50.saturating_sub(baseline.p50),
            p99: self.p99.saturating_sub(baseline.p99),
        }
    }
}

/// The median of `samples`, which must not be empty.
pub fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    samples[samples.len() / 2]
}
