//! Channel pairing requests: desktop event emission and a code-free pending
//! snapshot the UI reconciles against. Pairing codes never leave this module.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use nyx_core::msg_channels::{self, ChannelKind, DmTrust};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::os_extras::{self, DeepLink};
use crate::ShellState;

/// Fired when trust.json changes. Payload has no pairing codes.
pub const PAIRING_CHANGED_EVENT: &str = "channels://pairing-changed";

static APP: OnceLock<AppHandle> = OnceLock::new();
static OS_ALERTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn os_alerted() -> &'static Mutex<HashSet<String>> {
    OS_ALERTED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Remember the window handle and listen for trust changes from channel workers.
pub fn register(app: AppHandle) {
    let _ = APP.set(app.clone());
    let dir = app.state::<ShellState>().config_dir.clone();
    nyx_agent::channels_net::set_trust_changed(Some(Box::new(move |_config_dir| {
        on_trust_changed(&dir);
    })));
}

/// One live pending pairing request, with no code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingRequest {
    pub id: String,
    pub channel: ChannelKind,
    /// Display name from [`msg_channels::KINDS`].
    pub channel_name: &'static str,
    pub label: String,
    pub expires_ms: u64,
    pub notified: bool,
}

/// Live pending requests without reading keychain tokens or pairing codes.
pub fn pending_requests(config_dir: &Path) -> Vec<PairingRequest> {
    let _guard = msg_channels::trust_lock();
    let trust = DmTrust::load_ensured(config_dir);
    let now = nyx_core::now_ms();
    trust
        .live_pending(now)
        .into_iter()
        .map(|p| PairingRequest {
            id: p.id.clone(),
            channel: p.channel,
            channel_name: p.channel.name(),
            label: p.label.clone(),
            expires_ms: p.expires_ms,
            notified: p.notified,
        })
        .collect()
}

/// Mark request ids notified after the page created their notices.
pub fn mark_notified(config_dir: &Path, ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let _guard = msg_channels::trust_lock();
    let mut trust = DmTrust::load_ensured(config_dir);
    let n = trust.mark_notified(ids, nyx_core::now_ms());
    if n > 0 {
        trust.save(config_dir)?;
    }
    Ok(())
}

/// Tell the page trust changed, and raise one OS alert per new un-notified request
/// when the window is in the background.
pub fn emit_changed(config_dir: &Path) {
    let Some(app) = APP.get() else {
        return;
    };
    let _ = app.emit(PAIRING_CHANGED_EVENT, ());
    maybe_os_alerts(app, config_dir);
}

fn on_trust_changed(config_dir: &Path) {
    emit_changed(config_dir);
}

fn maybe_os_alerts(app: &AppHandle, config_dir: &Path) {
    let requests = pending_requests(config_dir);
    let mut seen = os_alerted().lock().unwrap_or_else(|e| e.into_inner());
    for req in requests.into_iter().filter(|r| !r.notified) {
        if !seen.insert(req.id.clone()) {
            continue;
        }
        let who = if req.label.trim().is_empty() {
            "Someone"
        } else {
            req.label.as_str()
        };
        let title = format!("{who} on {} wants to message Nyx", req.channel_name);
        os_extras::notify_channel_pairing(app, &title, DeepLink::Channels);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::msg_channels::Inbound;

    #[test]
    fn pending_snapshot_has_no_code_field() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-pairing-snap-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("channels")).unwrap();
        {
            let _guard = msg_channels::trust_lock();
            let mut trust = DmTrust::default();
            let Inbound::Pair { .. } =
                trust.inbound(ChannelKind::Telegram, "9", "@snap", nyx_core::now_ms())
            else {
                panic!("expected pair");
            };
            trust.save(&dir).unwrap();
        }
        let rows = pending_requests(&dir);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].id.is_empty());
        assert_eq!(rows[0].channel_name, "Telegram");
        let json = serde_json::to_value(&rows[0]).unwrap();
        assert!(json.get("code").is_none());
        assert!(json.get("id").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
