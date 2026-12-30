//! Hybrid logical clocks for collection-item merges.

use std::cmp::Ordering;

use crate::hub_sync::SyncHlc;

/// Compare two HLCs: wall time, then counter, then device id.
pub fn hlc_cmp(a: &SyncHlc, b: &SyncHlc) -> Ordering {
    (a.wall_ms, a.counter, a.device_id.as_str()).cmp(&(b.wall_ms, b.counter, b.device_id.as_str()))
}

/// True when `a` is strictly newer than `b`.
pub fn hlc_dominates(a: &SyncHlc, b: &SyncHlc) -> bool {
    hlc_cmp(a, b) == Ordering::Greater
}

/// Next HLC for `device_id` at `wall_ms`, advancing past `last` when needed.
pub fn hlc_now(device_id: &str, wall_ms: u64, last: Option<&SyncHlc>) -> SyncHlc {
    let mut wall = wall_ms;
    let mut counter = 0u32;
    if let Some(prev) = last {
        if wall < prev.wall_ms {
            wall = prev.wall_ms;
            counter = prev.counter.saturating_add(1);
        } else if wall == prev.wall_ms {
            counter = prev.counter.saturating_add(1);
        }
    }
    SyncHlc {
        wall_ms: wall,
        counter,
        device_id: device_id.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlc_orders_by_wall_then_counter_then_device() {
        let a = SyncHlc {
            wall_ms: 10,
            counter: 0,
            device_id: "a".into(),
        };
        let b = SyncHlc {
            wall_ms: 10,
            counter: 1,
            device_id: "a".into(),
        };
        assert!(hlc_dominates(&b, &a));
        let c = hlc_now("b", 10, Some(&b));
        assert_eq!(c.wall_ms, 10);
        assert_eq!(c.counter, 2);
        assert_eq!(c.device_id, "b");
    }
}
