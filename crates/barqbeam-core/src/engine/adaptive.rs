//! Adaptive AIMD (Additive Increase, Multiplicative Decrease) concurrency controller.
//!
//! Treats the user's configured `default_segments` (`1..=32`) as a safe **ceiling**:
//! - Starts gently at `min(max_workers, 6)` to avoid tripping server rate limits on burst.
//! - Ramps up `+2` workers only when chunks succeed AND throughput improves by >= 5%.
//! - Holds steady once throughput plateaus (line saturated) to avoid wasted TLS/router load.
//! - Halves concurrency immediately on HTTP `429`/`503` (honoring `Retry-After` up to 30s).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const DEFAULT_SAFE_START: usize = 6;
const RAMP_STEP: usize = 2;
const RAMP_MIN_IMPROVEMENT: f64 = 1.05;
const RAMP_WINDOW: Duration = Duration::from_secs(2);
const RAMP_MIN_SAMPLES: usize = 2;
const MAX_PLATEAU_HITS: u8 = 2;
const DEFAULT_BACKOFF_SECS: u64 = 2;
const MAX_BACKOFF_SECS: u64 = 30;

struct AdaptiveState {
    limit: usize,
    in_flight: usize,
    cooldown_until: Option<Instant>,
    window_start: Instant,
    window_bytes: u64,
    window_successes: usize,
    last_bps: f64,
    plateau_hits: u8,
}

#[derive(Clone)]
pub struct AdaptiveConcurrency {
    max_workers: usize,
    inner: Arc<Mutex<AdaptiveState>>,
    notify: Arc<Notify>,
}

pub struct AdaptivePermit {
    ctrl: AdaptiveConcurrency,
}

impl Drop for AdaptivePermit {
    fn drop(&mut self) {
        if let Ok(mut g) = self.ctrl.inner.lock() {
            g.in_flight = g.in_flight.saturating_sub(1);
        }
        self.ctrl.notify.notify_waiters();
    }
}

/// Parse numeric seconds from an HTTP `Retry-After` header value.
pub fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

impl AdaptiveConcurrency {
    pub fn new(max_workers: usize) -> Self {
        let max_w = max_workers.clamp(1, 32);
        let initial = max_w.min(DEFAULT_SAFE_START).max(1);
        Self {
            max_workers: max_w,
            inner: Arc::new(Mutex::new(AdaptiveState {
                limit: initial,
                in_flight: 0,
                cooldown_until: None,
                window_start: Instant::now(),
                window_bytes: 0,
                window_successes: 0,
                last_bps: 0.0,
                plateau_hits: 0,
            })),
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn max_workers(&self) -> usize {
        self.max_workers
    }

    pub fn current_limit(&self) -> usize {
        self.inner.lock().map(|g| g.limit).unwrap_or(1)
    }

    /// Acquire a concurrency permit while honoring cancel/pause flags promptly.
    /// Returns `None` if `cancelled` (or `paused`, if provided) becomes `true`.
    pub async fn acquire_cancellable(
        &self,
        cancelled: &AtomicBool,
        paused: Option<&AtomicBool>,
    ) -> Option<AdaptivePermit> {
        loop {
            if cancelled.load(Ordering::Acquire)
                || paused.is_some_and(|p| p.load(Ordering::Acquire))
            {
                return None;
            }

            let wait_for = {
                let mut g = self.inner.lock().ok()?;
                if let Some(until) = g.cooldown_until {
                    let now = Instant::now();
                    if until > now {
                        Some((until - now).min(Duration::from_millis(200)))
                    } else {
                        g.cooldown_until = None;
                        if g.in_flight < g.limit {
                            g.in_flight += 1;
                            return Some(AdaptivePermit { ctrl: self.clone() });
                        }
                        None
                    }
                } else if g.in_flight < g.limit {
                    g.in_flight += 1;
                    return Some(AdaptivePermit { ctrl: self.clone() });
                } else {
                    None
                }
            };

            if let Some(sleep_dur) = wait_for {
                tokio::time::sleep(sleep_dur).await;
            } else {
                let _ = tokio::time::timeout(Duration::from_millis(200), self.notify.notified())
                    .await;
            }
        }
    }

    /// Record completed bytes from a healthy transfer chunk/segment.
    /// Ramps concurrency by `+2` only if throughput beats the prior window by >= 5%.
    pub fn record_success(&self, bytes: u64) {
        let should_notify = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            g.window_bytes = g.window_bytes.saturating_add(bytes);
            g.window_successes += 1;

            let elapsed = g.window_start.elapsed();
            if g.window_successes < RAMP_MIN_SAMPLES || elapsed < RAMP_WINDOW {
                false
            } else {
                let cur_bps = g.window_bytes as f64 / elapsed.as_secs_f64().max(0.05);
                let mut ramped = false;
                if g.limit < self.max_workers && g.plateau_hits < MAX_PLATEAU_HITS {
                    if g.last_bps <= 0.0 || cur_bps >= g.last_bps * RAMP_MIN_IMPROVEMENT {
                        let next = (g.limit + RAMP_STEP).min(self.max_workers);
                        if next > g.limit {
                            tracing::debug!(
                                "[adaptive] ramping concurrency {} -> {} ({:.1} KB/s vs {:.1} KB/s)",
                                g.limit,
                                next,
                                cur_bps / 1024.0,
                                g.last_bps / 1024.0
                            );
                            g.limit = next;
                            ramped = true;
                        }
                        if cur_bps > g.last_bps {
                            g.last_bps = cur_bps;
                        }
                        g.plateau_hits = 0;
                    } else {
                        g.plateau_hits += 1;
                    }
                }
                g.window_start = Instant::now();
                g.window_bytes = 0;
                g.window_successes = 0;
                ramped
            }
        };

        if should_notify {
            self.notify.notify_waiters();
        }
    }

    /// Immediately halve concurrency and apply cooldown after `HTTP 429` / `503` throttling.
    pub fn record_throttle(&self, retry_after_secs: Option<u64>) {
        let delay_secs = retry_after_secs
            .unwrap_or(DEFAULT_BACKOFF_SECS)
            .clamp(1, MAX_BACKOFF_SECS);
        if let Ok(mut g) = self.inner.lock() {
            let prev = g.limit;
            g.limit = (g.limit / 2).max(1);
            g.last_bps = 0.0;
            g.plateau_hits = 0;
            g.window_bytes = 0;
            g.window_successes = 0;
            g.window_start = Instant::now();
            let target = Instant::now() + Duration::from_secs(delay_secs);
            g.cooldown_until = Some(match g.cooldown_until {
                Some(existing) if existing > target => existing,
                _ => target,
            });
            tracing::warn!(
                "[adaptive] server throttle detected; concurrency {} -> {}, cooldown {}s",
                prev,
                g.limit,
                delay_secs
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_adaptive_safe_start_and_ceiling_clamp() {
        let c32 = AdaptiveConcurrency::new(32);
        assert_eq!(c32.max_workers(), 32);
        assert_eq!(c32.current_limit(), 6);

        let c3 = AdaptiveConcurrency::new(3);
        assert_eq!(c3.max_workers(), 3);
        assert_eq!(c3.current_limit(), 3);

        let c99 = AdaptiveConcurrency::new(99);
        assert_eq!(c99.max_workers(), 32);
    }

    #[test]
    fn test_adaptive_ramp_plateau_and_throttle_backoff() {
        let ctrl = AdaptiveConcurrency::new(16);
        assert_eq!(ctrl.current_limit(), 6);

        // Simulate healthy window -> ramps 6 -> 8
        {
            let mut g = ctrl.inner.lock().unwrap();
            g.window_start = Instant::now() - Duration::from_secs(3);
        }
        ctrl.record_success(3 * 1024 * 1024);
        ctrl.record_success(3 * 1024 * 1024);
        assert_eq!(ctrl.current_limit(), 8);

        // Simulate flat/slower throughput twice -> hits plateau and stops ramping
        for _ in 0..2 {
            {
                let mut g = ctrl.inner.lock().unwrap();
                g.window_start = Instant::now() - Duration::from_secs(3);
            }
            ctrl.record_success(1024 * 1024);
            ctrl.record_success(1024 * 1024);
        }
        assert_eq!(ctrl.current_limit(), 8);

        // Simulate 429 throttle -> halves 8 -> 4 immediately and sets cooldown
        ctrl.record_throttle(Some(5));
        assert_eq!(ctrl.current_limit(), 4);
        assert!(ctrl.inner.lock().unwrap().cooldown_until.is_some());

        // Further throttle halves down to floor of 1
        ctrl.record_throttle(None);
        ctrl.record_throttle(None);
        assert_eq!(ctrl.current_limit(), 1);
    }

    #[test]
    fn test_parse_retry_after_seconds() {
        let mut hdrs = reqwest::header::HeaderMap::new();
        hdrs.insert(reqwest::header::RETRY_AFTER, "7".parse().unwrap());
        assert_eq!(parse_retry_after(&hdrs), Some(7));
        hdrs.insert(reqwest::header::RETRY_AFTER, "invalid".parse().unwrap());
        assert_eq!(parse_retry_after(&hdrs), None);
    }

    #[tokio::test]
    async fn test_permit_release_and_cancel() {
        let ctrl = AdaptiveConcurrency::new(1);
        let cancel = AtomicBool::new(false);
        let p = ctrl.acquire_cancellable(&cancel, None).await.expect("permit");
        assert_eq!(ctrl.inner.lock().unwrap().in_flight, 1);
        drop(p);
        assert_eq!(ctrl.inner.lock().unwrap().in_flight, 0);

        cancel.store(true, Ordering::Release);
        assert!(ctrl.acquire_cancellable(&cancel, None).await.is_none());
    }
}
