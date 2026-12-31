//! Helpers the live Auto path still calls: `is_active`, `live_rule_tag`, and
//! [`OFFLINE_GAMING_MSG`].
//!
//! The old `auto_route()` decision table is gone. Live turns are decided by
//! [`super::live::decide`] → [`super::Router::choose`] →
//! [`super::cost_aware::choose`] (local first, then free cloud, then paid;
//! gaming / contention marks the machine busy so a small ask takes free cloud
//! when connected). Keeping a second table here would leave two routers that
//! could disagree.

thread_local! {
    static TEST_ENABLED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub const OFFLINE_GAMING_MSG: &str =
    "Offline while gaming — paused so no local model loads onto the GPU.";
pub const HYBRID_MIN_STEPS: u32 = 3;

/// Active whenever `Local first` is off (and `#[cfg(test)]` hasn't forced it off).
pub fn is_active(local_first: bool) -> bool {
    if let Some(v) = TEST_ENABLED.with(std::cell::Cell::get) {
        return v;
    }
    !local_first
}

#[cfg(test)]
pub struct ForceAutoRouteGuard(Option<bool>);

#[cfg(test)]
impl ForceAutoRouteGuard {
    pub fn set(on: Option<bool>) -> Self {
        Self(TEST_ENABLED.with(|cell| cell.replace(on)))
    }
}

#[cfg(test)]
impl Drop for ForceAutoRouteGuard {
    fn drop(&mut self) {
        TEST_ENABLED.with(|cell| cell.set(self.0));
    }
}

/// Tag a live `Router` decision with the corresponding `auto:*` rule when the
/// Auto flag is active for telemetry/eval inspection.
pub(crate) fn live_rule_tag(
    input: &super::RouteInput<'_>,
    route: &super::Route,
    size: super::sizing::TaskSize,
    planned_steps: u32,
) -> &'static str {
    if route.rule_ids.iter().any(|r| r == "chat:code_holds_local") {
        return "chat:code_holds_local";
    }
    if route.rule_ids.iter().any(|r| r == "auto:uncensored") {
        return "auto:uncensored";
    }
    if input.local.offline || super::local::is_local(&route.model) {
        return if input.local.offline
            || route.provider == super::local::PROVIDER_LOCAL
                && route
                    .rule_ids
                    .iter()
                    .any(|r| r.starts_with("offline:") || r == "local:cloud_down")
        {
            "auto:offline_local"
        } else {
            "auto:small_fit"
        };
    }
    if planned_steps >= HYBRID_MIN_STEPS
        || matches!(
            size,
            super::sizing::TaskSize::Medium | super::sizing::TaskSize::Long
        )
    {
        "auto:big_online"
    } else {
        "auto:small_fit"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_is_on_unless_local_first_is_set() {
        assert!(is_active(false));
        assert!(!is_active(true));
        let _off = ForceAutoRouteGuard::set(Some(false));
        assert!(!is_active(false));
    }
}
