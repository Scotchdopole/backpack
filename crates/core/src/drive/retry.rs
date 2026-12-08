//! Exponential backoff with full jitter for transient Google API failures.

use std::time::Duration;

/// How hard to retry. Production uses [`RetryPolicy::default`]; tests use
/// [`RetryPolicy::immediate`] so they never sleep.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self { max_attempts: 6, base_delay: Duration::from_secs(1), max_delay: Duration::from_secs(32) }
    }
}

impl RetryPolicy {
    pub fn immediate(max_attempts: u32) -> Self {
        Self { max_attempts, base_delay: Duration::ZERO, max_delay: Duration::ZERO }
    }

    /// Delay before attempt number `attempt + 1` (`attempt` starts at 1).
    /// A server-provided `Retry-After` wins when it is longer.
    pub(crate) fn delay(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        let exponential = self.base_delay.saturating_mul(1u32 << attempt.saturating_sub(1).min(16));
        let capped = exponential.min(self.max_delay);
        // Full jitter: anywhere between half and all of the capped delay.
        let jittered = capped.mul_f64(0.5 + 0.5 * random_unit());
        retry_after.map_or(jittered, |server| server.max(jittered))
    }
}

fn random_unit() -> f64 {
    let mut bytes = [0u8; 4];
    // Jitter is not security-sensitive; without randomness, use no jitter.
    if getrandom::fill(&mut bytes).is_err() {
        return 1.0;
    }
    f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX)
}

/// Whether a failed response is worth retrying.
pub(crate) fn is_transient(status: u16, reason: &str) -> bool {
    match status {
        429 | 500 | 502 | 503 | 504 => true,
        403 => matches!(reason, "rateLimitExceeded" | "userRateLimitExceeded" | "backendError"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_and_stay_capped() {
        let policy = RetryPolicy::default();
        for attempt in 1..=10 {
            let delay = policy.delay(attempt, None);
            let ceiling = (Duration::from_secs(1) * (1 << (attempt - 1))).min(Duration::from_secs(32));
            assert!(delay <= ceiling && delay >= ceiling / 2, "attempt {attempt}: {delay:?}");
        }
    }

    #[test]
    fn retry_after_is_respected() {
        let policy = RetryPolicy::default();
        assert!(policy.delay(1, Some(Duration::from_secs(20))) >= Duration::from_secs(20));
    }

    #[test]
    fn only_transient_failures_are_retried() {
        assert!(is_transient(429, ""));
        assert!(is_transient(503, ""));
        assert!(is_transient(403, "userRateLimitExceeded"));
        assert!(!is_transient(403, "storageQuotaExceeded"));
        assert!(!is_transient(404, ""));
        assert!(!is_transient(400, ""));
    }
}
