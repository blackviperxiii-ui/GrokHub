//! Per-endpoint circuit breaker (`Closed -> Open -> HalfOpen -> Closed/Open`).
//!
//! Tracks consecutive transport/server failures per endpoint key (e.g. `mcp:<server>`,
//! `local:<url>`, `xai:<url>`) in a bounded registry so dead endpoints fail fast
//! and probe once after cooldown instead of burning retries and wall time.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Circuit state for a single endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

/// Configuration for [`CircuitBreakerRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitConfig {
    /// Consecutive failures required to trip from `Closed` to `Open`.
    pub failure_threshold: u32,
    /// Duration an `Open` circuit rejects calls before allowing a `HalfOpen` probe.
    pub cooldown: Duration,
    /// Maximum tracked endpoints before evicting the least-recently-used entry.
    pub max_endpoints: usize,
}

impl Default for CircuitConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 3,
            cooldown: Duration::from_secs(30),
            max_endpoints: 128,
        }
    }
}

/// Error returned when a circuit is open or a half-open probe is already in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CircuitOpenError {
    pub endpoint: String,
    pub consecutive_failures: u32,
    pub retry_after_secs: u64,
}

impl fmt::Display for CircuitOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "circuit open for {} after {} consecutive failures; retry in {}s",
            self.endpoint, self.consecutive_failures, self.retry_after_secs
        )
    }
}

impl std::error::Error for CircuitOpenError {}

#[derive(Debug, Clone)]
struct Entry {
    state: CircuitState,
    consecutive_failures: u32,
    opened_at: Option<Instant>,
    probe_in_flight: bool,
    probe_started_at: Option<Instant>,
    last_touched: u64,
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            state: CircuitState::Closed,
            consecutive_failures: 0,
            opened_at: None,
            probe_in_flight: false,
            probe_started_at: None,
            last_touched: 0,
        }
    }
}

#[derive(Debug, Default)]
struct RegistryState {
    entries: HashMap<String, Entry>,
    seq: u64,
}

impl RegistryState {
    fn touch(&mut self, endpoint: &str, max_endpoints: usize) -> &mut Entry {
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        if !self.entries.contains_key(endpoint) && self.entries.len() >= max_endpoints {
            if let Some(evict) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_touched)
                .map(|(key, _)| key.clone())
            {
                self.entries.remove(&evict);
            }
        }
        let entry = self.entries.entry(endpoint.to_string()).or_default();
        entry.last_touched = seq;
        entry
    }
}

/// Thread-safe bounded registry of per-endpoint circuit breakers.
pub struct CircuitBreakerRegistry {
    config: CircuitConfig,
    inner: Mutex<RegistryState>,
}

impl CircuitBreakerRegistry {
    pub fn new(config: CircuitConfig) -> Self {
        Self {
            config: CircuitConfig {
                failure_threshold: config.failure_threshold.max(1),
                cooldown: config.cooldown,
                max_endpoints: config.max_endpoints.max(1),
            },
            inner: Mutex::new(RegistryState::default()),
        }
    }

    pub fn config(&self) -> CircuitConfig {
        self.config
    }

    /// Check whether a request to `endpoint` may proceed right now.
    pub fn check(&self, endpoint: &str) -> Result<(), CircuitOpenError> {
        self.check_at(endpoint, Instant::now())
    }

    /// Deterministic check using an explicit `now` timestamp.
    pub fn check_at(&self, endpoint: &str, now: Instant) -> Result<(), CircuitOpenError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let max_endpoints = self.config.max_endpoints;
        let cooldown = self.config.cooldown;
        let entry = guard.touch(endpoint, max_endpoints);
        match entry.state {
            CircuitState::Closed => Ok(()),
            CircuitState::Open => {
                let elapsed = entry
                    .opened_at
                    .map(|t| now.saturating_duration_since(t))
                    .unwrap_or(cooldown);
                if elapsed >= cooldown {
                    entry.state = CircuitState::HalfOpen;
                    entry.probe_in_flight = true;
                    entry.probe_started_at = Some(now);
                    Ok(())
                } else {
                    let rem = cooldown.saturating_sub(elapsed);
                    let retry_after_secs = rem.as_secs().max(u64::from(rem.subsec_nanos() > 0));
                    Err(CircuitOpenError {
                        endpoint: endpoint.to_string(),
                        consecutive_failures: entry.consecutive_failures,
                        retry_after_secs,
                    })
                }
            }
            CircuitState::HalfOpen => {
                let stale = entry.probe_in_flight
                    && !cooldown.is_zero()
                    && entry
                        .probe_started_at
                        .is_some_and(|started| now.saturating_duration_since(started) >= cooldown);
                if !entry.probe_in_flight || stale {
                    entry.probe_in_flight = true;
                    entry.probe_started_at = Some(now);
                    Ok(())
                } else {
                    Err(CircuitOpenError {
                        endpoint: endpoint.to_string(),
                        consecutive_failures: entry.consecutive_failures,
                        retry_after_secs: 1,
                    })
                }
            }
        }
    }

    /// Record a successful response from `endpoint`, closing any open/half-open circuit.
    pub fn record_success(&self, endpoint: &str) {
        self.record_success_at(endpoint);
    }

    /// Deterministic success recorder.
    pub fn record_success_at(&self, endpoint: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let max_endpoints = self.config.max_endpoints;
        let entry = guard.touch(endpoint, max_endpoints);
        entry.state = CircuitState::Closed;
        entry.consecutive_failures = 0;
        entry.opened_at = None;
        entry.probe_in_flight = false;
        entry.probe_started_at = None;
    }

    /// End a half-open probe that said nothing about the endpoint's health
    /// (stopped, or cut off mid-reply), so the next call probes again
    /// instead of waiting on a probe that will never report. A no-op in any
    /// other state.
    pub fn release_probe(&self, endpoint: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(endpoint) {
            if entry.state == CircuitState::HalfOpen {
                entry.probe_in_flight = false;
                entry.probe_started_at = None;
            }
        }
    }

    /// Record a transport or 5xx failure for `endpoint`.
    pub fn record_failure(&self, endpoint: &str) {
        self.record_failure_at(endpoint, Instant::now());
    }

    /// Deterministic failure recorder using an explicit `now` timestamp.
    pub fn record_failure_at(&self, endpoint: &str, now: Instant) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let max_endpoints = self.config.max_endpoints;
        let threshold = self.config.failure_threshold;
        let entry = guard.touch(endpoint, max_endpoints);
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        if entry.state == CircuitState::HalfOpen || entry.consecutive_failures >= threshold {
            entry.state = CircuitState::Open;
            entry.opened_at = Some(now);
            entry.probe_in_flight = false;
            entry.probe_started_at = None;
        }
    }

    /// Inspect the current state of `endpoint` right now.
    pub fn state(&self, endpoint: &str) -> CircuitState {
        self.state_at(endpoint, Instant::now())
    }

    /// Deterministic state inspection using an explicit `now` timestamp.
    pub fn state_at(&self, endpoint: &str, now: Instant) -> CircuitState {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get(endpoint) else {
            return CircuitState::Closed;
        };
        match entry.state {
            CircuitState::Open => {
                let elapsed = entry
                    .opened_at
                    .map(|t| now.saturating_duration_since(t))
                    .unwrap_or(self.config.cooldown);
                if elapsed >= self.config.cooldown {
                    CircuitState::HalfOpen
                } else {
                    CircuitState::Open
                }
            }
            other => other,
        }
    }

    pub fn tracked_len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    pub fn reset(&self, endpoint: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.remove(endpoint);
    }

    pub fn reset_prefix(&self, prefix: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.retain(|k, _| !k.starts_with(prefix));
    }

    pub fn reset_all(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.clear();
    }
}

impl Default for CircuitBreakerRegistry {
    fn default() -> Self {
        Self::new(CircuitConfig::default())
    }
}

/// Process-wide circuit breaker registry shared across MCP, local LLM, and xAI endpoints.
pub fn global() -> &'static CircuitBreakerRegistry {
    static REGISTRY: OnceLock<CircuitBreakerRegistry> = OnceLock::new();
    REGISTRY.get_or_init(CircuitBreakerRegistry::default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions_closed_to_open_to_half_open_to_closed_and_reopens_on_probe_fail() {
        let reg = CircuitBreakerRegistry::new(CircuitConfig {
            failure_threshold: 3,
            cooldown: Duration::from_secs(30),
            max_endpoints: 8,
        });
        let ep = "mcp:dead-server";
        let t0 = Instant::now();

        assert_eq!(reg.state_at(ep, t0), CircuitState::Closed);
        assert_eq!(reg.check_at(ep, t0), Ok(()));

        // 2 failures stay Closed.
        reg.record_failure_at(ep, t0);
        reg.record_failure_at(ep, t0);
        assert_eq!(reg.state_at(ep, t0), CircuitState::Closed);
        assert_eq!(reg.check_at(ep, t0), Ok(()));

        // 3rd failure trips to Open.
        reg.record_failure_at(ep, t0);
        assert_eq!(reg.state_at(ep, t0), CircuitState::Open);
        let err = reg.check_at(ep, t0 + Duration::from_secs(5)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "circuit open for mcp:dead-server after 3 consecutive failures; retry in 25s"
        );

        // After cooldown, moves to HalfOpen and permits exactly one probe.
        let t_probe = t0 + Duration::from_secs(30);
        assert_eq!(reg.state_at(ep, t_probe), CircuitState::HalfOpen);
        assert_eq!(reg.check_at(ep, t_probe), Ok(()));
        let concurrent_err = reg.check_at(ep, t_probe).unwrap_err();
        assert_eq!(
            concurrent_err.to_string(),
            "circuit open for mcp:dead-server after 3 consecutive failures; retry in 1s"
        );

        // Probe failure immediately re-opens the circuit.
        reg.record_failure_at(ep, t_probe);
        assert_eq!(reg.state_at(ep, t_probe), CircuitState::Open);
        let reopened_err = reg
            .check_at(ep, t_probe + Duration::from_secs(10))
            .unwrap_err();
        assert_eq!(
            reopened_err.to_string(),
            "circuit open for mcp:dead-server after 4 consecutive failures; retry in 20s"
        );

        // Second cooldown -> HalfOpen -> probe succeeds -> Closed.
        let t_recover = t_probe + Duration::from_secs(30);
        assert_eq!(reg.check_at(ep, t_recover), Ok(()));
        reg.record_success_at(ep);
        assert_eq!(reg.state_at(ep, t_recover), CircuitState::Closed);
        assert_eq!(reg.check_at(ep, t_recover), Ok(()));
    }

    #[test]
    fn a_released_probe_lets_one_more_probe_through_and_keeps_the_count() {
        let reg = CircuitBreakerRegistry::new(CircuitConfig {
            failure_threshold: 2,
            cooldown: Duration::from_secs(10),
            max_endpoints: 8,
        });
        let ep = "xai:http://127.0.0.1:4711/v1/responses";
        let t0 = Instant::now();
        reg.release_probe(ep);
        assert_eq!(reg.state_at(ep, t0), CircuitState::Closed);

        reg.record_failure_at(ep, t0);
        reg.record_failure_at(ep, t0);
        let t_probe = t0 + Duration::from_secs(10);
        assert_eq!(reg.check_at(ep, t_probe), Ok(()));
        reg.release_probe(ep);
        assert_eq!(reg.state_at(ep, t_probe), CircuitState::HalfOpen);
        assert_eq!(reg.check_at(ep, t_probe), Ok(()));
        let err = reg.check_at(ep, t_probe).unwrap_err();
        assert_eq!(
            err.to_string(),
            "circuit open for xai:http://127.0.0.1:4711/v1/responses after 2 consecutive failures; retry in 1s"
        );
    }

    #[test]
    fn isolates_endpoints_and_evicts_oldest_at_max_capacity() {
        let reg = CircuitBreakerRegistry::new(CircuitConfig {
            failure_threshold: 2,
            cooldown: Duration::from_secs(15),
            max_endpoints: 2,
        });
        let t0 = Instant::now();

        reg.record_failure_at("local:http://127.0.0.1:8765", t0);
        reg.record_failure_at("local:http://127.0.0.1:8765", t0);
        assert_eq!(
            reg.state_at("local:http://127.0.0.1:8765", t0),
            CircuitState::Open
        );
        // Healthy second endpoint stays Closed.
        assert_eq!(
            reg.check_at("xai:https://api.x.ai/v1/responses", t0),
            Ok(())
        );
        assert_eq!(reg.tracked_len(), 2);

        // Adding a 3rd endpoint evicts the LRU endpoint (`local:...`).
        assert_eq!(reg.check_at("mcp:notion", t0), Ok(()));
        assert_eq!(reg.tracked_len(), 2);
        assert_eq!(
            reg.state_at("local:http://127.0.0.1:8765", t0),
            CircuitState::Closed
        );
    }

    #[test]
    fn wedged_half_open_probe_expires_after_cooldown() {
        let reg = CircuitBreakerRegistry::new(CircuitConfig {
            failure_threshold: 2,
            cooldown: Duration::from_secs(10),
            max_endpoints: 8,
        });
        let ep = "xai:https://api.x.ai/v1/responses";
        let t0 = Instant::now();
        reg.record_failure_at(ep, t0);
        reg.record_failure_at(ep, t0);
        let t1 = t0 + Duration::from_secs(10);
        assert_eq!(reg.check_at(ep, t1), Ok(()));
        assert!(reg.check_at(ep, t1 + Duration::from_secs(9)).is_err());
        // Original probe never reported within cooldown; allow a fresh probe.
        assert_eq!(reg.check_at(ep, t1 + Duration::from_secs(10)), Ok(()));
        assert!(reg.check_at(ep, t1 + Duration::from_secs(10)).is_err());
    }
}
