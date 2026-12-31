//! Hybrid logical clocks for collection-item merges.

use std::cmp::Ordering;

use crate::hub_sync::SyncHlc;

/// Compare two HLCs: wall time, then counter, then device id.
pub fn hlc_cmp(a: &SyncHlc, b: &SyncHlc) -> Ordering {
    (a.physical_ms, a.logical, a.node_id.as_str()).cmp(&(b.physical_ms, b.logical, b.node_id.as_str()))
}

/// True when `a` is strictly newer than `b`.
pub fn hlc_dominates(a: &SyncHlc, b: &SyncHlc) -> bool {
    hlc_cmp(a, b) == Ordering::Greater
}

/// Next HLC for `device_id` at `physical_ms`, advancing past `last` when needed.
pub fn hlc_now(device_id: &str, physical_ms: u64, last: Option<&SyncHlc>) -> SyncHlc {
    let mut wall = physical_ms;
    let mut counter = 0u32;
    if let Some(prev) = last {
        if wall < prev.physical_ms {
            wall = prev.physical_ms;
            counter = prev.logical.saturating_add(1);
        } else if wall == prev.physical_ms {
            counter = prev.logical.saturating_add(1);
        }
    }
    SyncHlc {
        physical_ms: wall,
        logical: counter,
        node_id: device_id.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlc_orders_by_wall_then_counter_then_device() {
        let a = SyncHlc {
            physical_ms: 10,
            logical: 0,
            node_id: "a".into(),
        };
        let b = SyncHlc {
            physical_ms: 10,
            logical: 1,
            node_id: "a".into(),
        };
        assert!(hlc_dominates(&b, &a));
        let c = hlc_now("b", 10, Some(&b));
        assert_eq!(c.physical_ms, 10);
        assert_eq!(c.logical, 2);
        assert_eq!(c.node_id, "b");
    }
}
