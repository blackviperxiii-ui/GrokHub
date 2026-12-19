//! Per-device verdict for the on-device orchestrator + worker pair.
//!
//! Mirrors [`local_draft`](crate::local_draft): a fixed local eval runs once
//! on the main model alone and once with the worker beside it. The pair stays
//! on when the worker's pass rate is within [`MIN_PASS_DELTA`] of single and
//! wall time improves by at least [`MIN_WALL_GAIN`]. A negative verdict
//! disables the pair until models or the device change. Everything here is
//! pure apart from the verdict file.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The verdicts file, next to `draft_bench.json` / `autotune.json`.
pub const VERDICTS_FILE: &str = "pair_bench.json";
/// Pass-rate points the pair may trail the single-model run and still keep.
pub const MIN_PASS_DELTA: f64 = 0.05;
/// Wall-time speed-up the pair must give (`single_wall / pair_wall`).
pub const MIN_WALL_GAIN: f64 = 1.20;
/// How long a live-off verdict stays before a retest.
pub const RETEST_SECS: u64 = 7 * 24 * 3600;

/// One timed eval pass: pass rate 0–1 and wall milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    pub pass_rate: f64,
    pub wall_ms: u64,
}

/// The pair speed test's call on one device and model pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub keep: bool,
    /// Single-model pass rate, 0–1.
    pub single_pass: f64,
    /// Pair pass rate, 0–1.
    pub pair_pass: f64,
    /// `single_wall / pair_wall` (higher is better for the pair).
    pub wall_gain: f64,
    /// KV type labels used when the verdict was taken (hybrid-aware sizing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orch_kv: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_kv: Option<String>,
    /// When a negative verdict expires (unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retest_at: Option<u64>,
}

impl Verdict {
    /// Whether this verdict still decides, or is due for a new speed test.
    pub fn standing(&self, now_secs: u64) -> bool {
        self.retest_at.is_none_or(|t| now_secs < t)
    }
}

/// Whether the worker pair runs beside the main model, and why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Helpers stay on the main model.
    Off(&'static str),
    /// Both models don't fit without spilling dense layers, or VRAM is short.
    RoleSplit(&'static str),
    /// The pair could load; the speed test hasn't run on this device yet.
    NeedsTest,
    /// The pair loads and the speed test said it helps.
    On,
}

/// Inputs to [`decide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check {
    /// The pair fits under the VRAM equation (no dense-layer spill).
    pub fits: bool,
    /// A dense model would need layer spill to make room — never allowed.
    pub dense_spill: bool,
    /// The stored speed-test verdict, when there is one.
    pub verdict: Option<bool>,
}

/// A pair turned off by the bench needs no room: the verdict comes first.
pub fn decide(c: Check) -> Decision {
    if c.verdict == Some(false) {
        return Decision::Off("the pair speed test found the worker didn't help");
    }
    if c.dense_spill {
        return Decision::RoleSplit(
            "loading both would spill dense layers off the GPU, which is too slow",
        );
    }
    if !c.fits {
        return Decision::RoleSplit("both models don't fit with 1 GB to spare");
    }
    match c.verdict {
        Some(true) => Decision::On,
        _ => Decision::NeedsTest,
    }
}

/// Keep the pair when pass rate is within [`MIN_PASS_DELTA`] of single and
/// wall time is at least [`MIN_WALL_GAIN`]× faster.
pub fn judge(single: &Timing, pair: &Timing) -> Verdict {
    let wall_gain = if pair.wall_ms > 0 {
        single.wall_ms as f64 / pair.wall_ms as f64
    } else {
        0.0
    };
    let pass_ok = pair.pass_rate + MIN_PASS_DELTA >= single.pass_rate;
    Verdict {
        keep: pass_ok && wall_gain >= MIN_WALL_GAIN,
        single_pass: single.pass_rate,
        pair_pass: pair.pass_rate,
        wall_gain,
        orch_kv: None,
        worker_kv: None,
        retest_at: None,
    }
}

/// [`judge`] with the KV types recorded on the verdict.
pub fn judge_with_kv(
    single: &Timing,
    pair: &Timing,
    orch_kv: Option<&str>,
    worker_kv: Option<&str>,
) -> Verdict {
    let mut v = judge(single, pair);
    v.orch_kv = orch_kv.map(str::to_string);
    v.worker_kv = worker_kv.map(str::to_string);
    v
}

/// The Settings line for a verdict.
pub fn verdict_line(worker: &str, v: &Verdict) -> String {
    let single_pct = (v.single_pass * 100.0).round() as i32;
    let pair_pct = (v.pair_pass * 100.0).round() as i32;
    if v.keep {
        format!(
            "Worker {worker}: kept (pass {pair_pct}% vs single {single_pct}%, wall {:.1}× faster).",
            v.wall_gain
        )
    } else {
        format!(
            "Worker {worker}: left off (pass {pair_pct}% vs single {single_pct}%, wall {:.1}×; need within 5 pts and ≥1.2× faster).",
            v.wall_gain
        )
    }
}

/// Verdicts are per device, orchestrator file and worker file.
pub fn verdict_key(device: &str, orch_file: &str, worker_file: &str) -> String {
    format!("{device}|{orch_file}|{worker_file}")
}

pub fn load_verdicts(dir: &Path) -> BTreeMap<String, Verdict> {
    std::fs::read_to_string(dir.join(VERDICTS_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

static VERDICT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn save_verdict(dir: &Path, key: &str, v: Verdict) -> std::io::Result<()> {
    let _guard = VERDICT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load_verdicts(dir);
    all.insert(key.to_string(), v);
    let json = serde_json::to_string_pretty(&all).map_err(std::io::Error::other)?;
    crate::pulse_writer::write_atomic(&dir.join(VERDICTS_FILE), &json)
        .map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judge_keeps_pair_within_five_pts_and_twenty_pct_faster() {
        let single = Timing {
            pass_rate: 1.0,
            wall_ms: 12_000,
        };
        let keep = Timing {
            pass_rate: 0.96,
            wall_ms: 9_000, // 1.333×
        };
        let v = judge(&single, &keep);
        assert!(v.keep, "{v:?}");
        assert!((v.wall_gain - 12_000.0 / 9_000.0).abs() < 1e-9);

        let slow = Timing {
            pass_rate: 1.0,
            wall_ms: 11_000, // ~1.09×
        };
        assert!(!judge(&single, &slow).keep);

        let worse_pass = Timing {
            pass_rate: 0.90, // 10 pts behind
            wall_ms: 6_000,
        };
        assert!(!judge(&single, &worse_pass).keep);
    }

    #[test]
    fn decide_negative_verdict_disables_before_fit() {
        let off = Check {
            fits: true,
            dense_spill: false,
            verdict: Some(false),
        };
        assert!(matches!(decide(off), Decision::Off(_)));
        assert!(matches!(
            decide(Check {
                fits: false,
                dense_spill: true,
                verdict: Some(false),
            }),
            Decision::Off(_)
        ));
        assert!(matches!(
            decide(Check {
                fits: false,
                dense_spill: true,
                verdict: None,
            }),
            Decision::RoleSplit(_)
        ));
        assert_eq!(
            decide(Check {
                fits: true,
                dense_spill: false,
                verdict: Some(true),
            }),
            Decision::On
        );
        assert_eq!(
            decide(Check {
                fits: true,
                dense_spill: false,
                verdict: None,
            }),
            Decision::NeedsTest
        );
    }

    #[test]
    fn verdicts_are_kept_per_device_and_pair() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-pair-bench-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load_verdicts(&dir).is_empty());
        let key = verdict_key("cuda:RTX 4070", "orch.gguf", "worker.gguf");
        assert_eq!(key, "cuda:RTX 4070|orch.gguf|worker.gguf");
        let v = Verdict {
            keep: true,
            single_pass: 1.0,
            pair_pass: 1.0,
            wall_gain: 1.5,
            orch_kv: Some("q8".into()),
            worker_kv: Some("q8".into()),
            retest_at: None,
        };
        save_verdict(&dir, &key, v.clone()).unwrap();
        save_verdict(
            &dir,
            "cpu|a|b",
            Verdict {
                keep: false,
                ..v
            },
        )
        .unwrap();
        let all = load_verdicts(&dir);
        assert_eq!(all.get(&key).map(|x| x.keep), Some(true));
        assert_eq!(all.get("cpu|a|b").map(|x| x.keep), Some(false));
        let line = verdict_line("4B hybrid", all.get(&key).unwrap());
        assert!(line.contains("kept"), "{line}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
