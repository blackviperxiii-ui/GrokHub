//! Settings and composer 3-mode dial: Auto, Always Local, Prefer Cloud.
//! Settings and composer dial over Auto-Route 3 stages and Auto-Route 4 modes.

use std::path::Path;

use nyx_agent::route::route_mode::{self, RouteMode, RouteModeView, TurnOverride};

fn cloud_ready(config_dir: &Path) -> bool {
    if nyx_core::offline::enabled() {
        return false;
    }
    crate::credential::has_key()
        || crate::oauth::signed_in(&crate::oauth::Keychain).is_some()
        || !nyx_agent::route::providers::usable(
            config_dir,
            nyx_agent::route::providers::call_data(false),
        )
        .is_empty()
        || nyx_agent::chatgpt_plan::usable(
            config_dir,
            nyx_agent::route::providers::call_data(false),
        )
}

fn offline_now() -> bool {
    nyx_core::offline::enabled() || nyx_agent::route::connectivity::state().prefer_local()
}

fn resources_free() -> bool {
    nyx_agent::route::local::available() && !nyx_agent::route::contention::is_contended()
}

pub fn view(config_dir: &Path) -> RouteModeView {
    route_mode::view(
        config_dir,
        cloud_ready(config_dir),
        offline_now(),
        resources_free(),
    )
}

pub fn set(config_dir: &Path, mode: &str) -> Result<RouteModeView, String> {
    route_mode::save(config_dir, RouteMode::parse(mode))?;
    Ok(view(config_dir))
}

pub fn note_override(
    config_dir: &Path,
    conversation_id: &str,
    action: &str,
) -> Result<RouteModeView, String> {
    let kind = TurnOverride::parse(action).ok_or_else(|| "unknown override".to_string())?;
    route_mode::note_override(config_dir, conversation_id, kind)?;
    Ok(view(config_dir))
}

#[cfg(test)]
#[path = "route_mode_tests.rs"]
mod tests;
