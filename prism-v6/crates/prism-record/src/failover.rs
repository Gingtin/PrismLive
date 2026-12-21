//! Multi-CDN failover pool with EWMA latency scoring, circuit breaker cooldowns,
//! proactive URL lease renewal, and stream stall watchdog.

use serde::{Deserialize, Serialize};

const EWMA_ALPHA: f64 = 0.3;
const CIRCUIT_FAILURE_THRESHOLD: u32 = 2;
const BASE_COOLDOWN_MS: i64 = 15_000;
const MAX_COOLDOWN_MS: i64 = 120_000;
pub const DEFAULT_STALL_TIMEOUT_MS: i64 = 6_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdnLine {
    pub id: String,
    pub url: String,
    pub priority: u8,
    pub ewma_ttfb_ms: f64,
    pub consecutive_failures: u32,
    pub circuit_open_until_ms: i64,
}

impl CdnLine {
    pub fn new(id: impl Into<String>, url: impl Into<String>, priority: u8) -> Self {
        Self {
            id: id.into(),
            url: url.into(),
            priority,
            ewma_ttfb_ms: 250.0,
            consecutive_failures: 0,
            circuit_open_until_ms: 0,
        }
    }

    pub fn is_available(&self, now_ms: i64) -> bool {
        now_ms >= self.circuit_open_until_ms
    }

    /// Lower score is better. Combines priority tier and EWMA TTFB latency.
    pub fn score(&self) -> f64 {
        f64::from(self.priority) * 100.0 + self.ewma_ttfb_ms
    }
}

#[derive(Debug, Default, Clone)]
pub struct FailoverPool {
    lines: Vec<CdnLine>,
}

impl FailoverPool {
    pub fn new(lines: Vec<CdnLine>) -> Self {
        Self { lines }
    }

    /// Picks the best available non-tripped CDN line. If every line is tripped,
    /// falls back to the one whose cooldown expires earliest so playback can recover.
    pub fn select_best(&self, now_ms: i64) -> Option<&CdnLine> {
        let available = self
            .lines
            .iter()
            .filter(|l| l.is_available(now_ms))
            .min_by(|a, b| a.score().total_cmp(&b.score()));

        if available.is_some() {
            return available;
        }
        self.lines.iter().min_by_key(|l| l.circuit_open_until_ms)
    }

    pub fn report_success(&mut self, line_id: &str, ttfb_ms: f64) {
        if let Some(line) = self.lines.iter_mut().find(|l| l.id == line_id) {
            line.consecutive_failures = 0;
            line.circuit_open_until_ms = 0;
            let clamped = ttfb_ms.clamp(1.0, 30_000.0);
            line.ewma_ttfb_ms = EWMA_ALPHA * clamped + (1.0 - EWMA_ALPHA) * line.ewma_ttfb_ms;
        }
    }

    pub fn report_failure(&mut self, line_id: &str, now_ms: i64) {
        if let Some(line) = self.lines.iter_mut().find(|l| l.id == line_id) {
            line.consecutive_failures = line.consecutive_failures.saturating_add(1);
            if line.consecutive_failures >= CIRCUIT_FAILURE_THRESHOLD {
                let shift = (line.consecutive_failures - CIRCUIT_FAILURE_THRESHOLD).min(4);
                let cooldown = (BASE_COOLDOWN_MS << shift).min(MAX_COOLDOWN_MS);
                line.circuit_open_until_ms = now_ms.saturating_add(cooldown);
            }
        }
    }

    /// Returns true if the stream URL should be proactively refreshed before CDN token expiry.
    #[inline]
    pub fn needs_lease_renewal(now_ms: i64, expires_at_ms: i64, lead_ms: i64) -> bool {
        expires_at_ms > 0 && now_ms.saturating_add(lead_ms) >= expires_at_ms
    }

    /// Returns true if no upstream bytes have arrived within `stall_timeout_ms`.
    #[inline]
    pub fn is_stalled(last_byte_ms: i64, now_ms: i64, stall_timeout_ms: i64) -> bool {
        now_ms.saturating_sub(last_byte_ms) >= stall_timeout_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circuit_breaker_shifts_traffic_to_healthy_backup_line() {
        let mut pool = FailoverPool::new(vec![
            CdnLine::new("primary", "https://cdn1.example/live.flv", 0),
            CdnLine::new("backup", "https://cdn2.example/live.flv", 1),
        ]);

        assert_eq!(pool.select_best(1_000).unwrap().id, "primary");

        // Two consecutive failures trip primary for 15s
        pool.report_failure("primary", 1_000);
        pool.report_failure("primary", 2_000);
        assert_eq!(pool.select_best(3_000).unwrap().id, "backup");

        // After cooldown expires, primary becomes eligible again
        assert_eq!(pool.select_best(20_000).unwrap().id, "primary");
    }

    #[test]
    fn ewma_prefers_faster_line_within_same_priority() {
        let mut pool = FailoverPool::new(vec![
            CdnLine::new("cdn_a", "https://a.example/live.flv", 0),
            CdnLine::new("cdn_b", "https://b.example/live.flv", 0),
        ]);
        pool.report_success("cdn_a", 600.0);
        pool.report_success("cdn_b", 40.0);
        assert_eq!(pool.select_best(1_000).unwrap().id, "cdn_b");
    }

    #[test]
    fn lease_renewal_and_stall_watchdog_thresholds() {
        assert!(!FailoverPool::needs_lease_renewal(10_000, 100_000, 30_000));
        assert!(FailoverPool::needs_lease_renewal(75_000, 100_000, 30_000));
        assert!(!FailoverPool::is_stalled(
            10_000,
            15_999,
            DEFAULT_STALL_TIMEOUT_MS
        ));
        assert!(FailoverPool::is_stalled(
            10_000,
            16_000,
            DEFAULT_STALL_TIMEOUT_MS
        ));
    }
}
