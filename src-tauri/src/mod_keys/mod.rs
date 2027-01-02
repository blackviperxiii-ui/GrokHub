//! The user's own keys for mod sources, saved and forgotten on the Mods page:
//! a Steam Web API key (Workshop search) and an optional Nexus Mods key.
//! Keys are sealed with the keyring key and never go back to the page.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use nyx_agent::harness::{forget_mod_key, open_mod_key, seal_mod_key};
use nyx_core::mods::{allowlist, ids, suggest, GameKey, Keys, Source, SourceError};
use serde::Serialize;
use tauri::State;

use crate::{capabilities, mods, off_main, ShellState};

/// One save or forget at a time, so the client matches what is sealed.
static CHANGING: Mutex<()> = Mutex::new(());

/// What the page knows about the keys: whether each is saved, never the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeysView {
    /// A Steam Web API key is saved.
    pub workshop: bool,
    pub nexus: bool,
    /// Game id → its Workshop on the web, for browsing without a key.
    pub workshop_pages: BTreeMap<&'static str, String>,
}

fn key_of(keys: &Keys, source: Source) -> Option<&str> {
    match source {
        Source::Workshop => keys.steam.as_deref(),
        Source::Nexus => keys.nexus.as_deref(),
        _ => None,
    }
}

fn view(config_dir: &Path) -> KeysView {
    let client = mods::client(config_dir);
    let keys = client.keys();
    KeysView {
        workshop: key_of(keys, Source::Workshop).is_some(),
        nexus: key_of(keys, Source::Nexus).is_some(),
        workshop_pages: allowlist::ALLOWLIST
            .iter()
            .filter_map(|e| match ids::key(e.id, Source::Workshop)? {
                GameKey::Workshop(app) => Some((
                    e.id,
                    format!("https://steamcommunity.com/app/{app}/workshop/"),
                )),
                _ => None,
            })
            .collect(),
    }
}

fn keyed_source(id: &str) -> Result<Source, String> {
    match Source::from_id(id) {
        Some(s @ (Source::Workshop | Source::Nexus)) => Ok(s),
        _ => Err("That mod source doesn't take a key.".into()),
    }
}

/// Seal `key` for one source, replacing any earlier one, and use it at once.
fn save(config_dir: &Path, source: &str, key: &str) -> Result<KeysView, String> {
    let source = keyed_source(source)?;
    let key = key.trim();
    if key.is_empty() {
        return Err("Paste a key first.".into());
    }
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("That doesn't look like an API key. Copy just the key and try again.".into());
    }
    let _one = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    seal_mod_key(config_dir, source.id(), key)
        .map_err(|why| format!("Couldn't save the key. {why}"))?;
    mods::reset_client();
    // For you may have tried these games without the key; let it ask again now.
    let pooled =
        |game: &String| allowlist::by_id(game).is_some_and(|e| e.sources.first() == Some(&source));
    if suggest::Prefs::load(config_dir)
        .refreshed
        .keys()
        .any(pooled)
    {
        let _ = mods::change_prefs(config_dir, |p| p.refreshed.retain(|g, _| !pooled(g)));
    }
    Ok(view(config_dir))
}

/// Remove one source's key and stop using it at once.
fn forget(config_dir: &Path, source: &str) -> Result<KeysView, String> {
    let source = keyed_source(source)?;
    let _one = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    forget_mod_key(config_dir, source.id());
    mods::reset_client();
    if open_mod_key(config_dir, source.id()).is_some() {
        return Err("Couldn't remove the key. Try again.".into());
    }
    Ok(view(config_dir))
}

/// The line over a failed list, naming the key when the key is the cause.
pub fn failure_line(keys: &Keys, source: Source, e: &SourceError) -> String {
    match (source, key_of(keys, source), e) {
        (Source::Workshop, None, SourceError::Unsupported(_)) => {
            "Workshop search needs a Steam Web API key.".into()
        }
        (Source::Workshop, Some(_), SourceError::Http(401 | 403)) => {
            "Steam refused the saved Steam Web API key. Forget it and save a new one.".into()
        }
        (Source::Nexus, Some(_), SourceError::Http(401)) => {
            "Nexus Mods refused the saved key. Forget it and save a new one.".into()
        }
        _ => e.line(),
    }
}

/// Which source keys are saved.
#[tauri::command]
pub(crate) async fn mods_keys(state: State<'_, ShellState>) -> Result<KeysView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    off_main(move || view(&dir)).await
}

#[tauri::command]
pub(crate) async fn mods_save_key(
    state: State<'_, ShellState>,
    source: String,
    key: String,
) -> Result<KeysView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    off_main(move || save(&dir, &source, &key)).await?
}

#[tauri::command]
pub(crate) async fn mods_forget_key(
    state: State<'_, ShellState>,
    source: String,
) -> Result<KeysView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    off_main(move || forget(&dir, &source)).await?
}

#[cfg(test)]
mod tests;
