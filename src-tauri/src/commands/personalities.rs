//! Nyx's personality page, heat/adults settings, and Nyx avatar portrait IPC commands.

use std::collections::HashMap;

use tauri::{AppHandle, State};

#[cfg(desktop)]
use crate::desktop_nyx;
use crate::{current, nyx, off_main, personality, settings, ShellSettings, ShellState};

#[tauri::command]
pub(crate) async fn get_personalities(
    state: State<'_, ShellState>,
) -> Result<personality::Page, String> {
    let now = current(&state);
    off_main(move || personality::load(&now)).await
}

/// Nyx is every chat's voice; a pick of any other id is refused.
#[tauri::command]
pub(crate) fn set_personality(
    state: State<'_, ShellState>,
    id: String,
) -> Result<personality::Page, String> {
    if !matches!(id.trim(), "" | nyx_core::personality::DEFAULT_ID) {
        return Err(ONE_VOICE.into());
    }
    Ok(personalities(&state))
}

/// Why a pick, copy, edit or delete of another voice is refused.
const ONE_VOICE: &str =
    "Nyx is the only personality now. Shape how she talks in Personal → How Nyx responds.";

/// Settings → Personality → Adults-only personalities. The first time it
/// turns on, nothing changes and the page comes back with `ageCheck`, so the
/// one-time 18+ check comes first ([`confirm_adult`]).
#[tauri::command]
pub(crate) fn set_explicit_personalities(
    app: AppHandle,
    state: State<'_, ShellState>,
    on: bool,
) -> Result<personality::Page, String> {
    match current(&state).adults_only(on) {
        Some(next) => {
            let page = save_shell(&state, next)?;
            adults_changed(&app, &state);
            Ok(page)
        }
        None => Ok(personality::Page {
            age_check: true,
            ..personalities(&state)
        }),
    }
}

/// The 18+ check's yes: remembered for good, with when it was given (never a
/// birth date), and adults-only turns on.
#[tauri::command]
pub(crate) fn confirm_adult(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<personality::Page, String> {
    let page = save_shell(&state, current(&state).confirm_adult(nyx_core::now_ms()))?;
    adults_changed(&app, &state);
    Ok(page)
}

/// Adults-only decides which outfits the desktop companion may wear, so her
/// window, the dock's wardrobe and Labs hear it.
fn adults_changed(app: &AppHandle, state: &ShellState) {
    #[cfg(desktop)]
    desktop_nyx::publish(app, &current(state));
    #[cfg(mobile)]
    let _ = (app, state);
}

/// Settings → Personality → Heat. Clean is not a stop on the dial, so it reads
/// as Cheeky. Applies to the next message.
#[tauri::command]
pub(crate) fn set_quip_heat(
    state: State<'_, ShellState>,
    heat: nyx_core::personality::Heat,
) -> Result<personality::Page, String> {
    save_shell(
        &state,
        ShellSettings {
            quip_heat: settings::dial_heat(heat),
            ..current(&state)
        },
    )
}

/// Settings → Personality → Dynamic chat. Applies to the next message.
#[tauri::command]
pub(crate) fn set_dynamic_chat(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<personality::Page, String> {
    save_shell(
        &state,
        ShellSettings {
            dynamic_chat: on,
            ..current(&state)
        },
    )
}

/// Saves the shell's settings and returns the Personality page they make.
fn save_shell(state: &ShellState, next: ShellSettings) -> Result<personality::Page, String> {
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(personalities(state))
}

fn personalities(state: &ShellState) -> personality::Page {
    personality::load(&current(state))
}

/// Custom voices are gone: Nyx is the only one.
#[tauri::command]
pub(crate) fn duplicate_personality() -> Result<(String, personality::Page), String> {
    Err(ONE_VOICE.into())
}

/// Custom voices are gone: Nyx is the only one.
#[tauri::command]
pub(crate) fn save_personality() -> Result<personality::Page, String> {
    Err(ONE_VOICE.into())
}

/// Custom voices are gone: Nyx is the only one.
#[tauri::command]
pub(crate) fn delete_personality() -> Result<personality::Page, String> {
    Err(ONE_VOICE.into())
}

/// The chat's Nyx for what the chat is doing: a running tool's title, else
/// `mood`. Explicit art only with Adults-only personalities on. Every chat
/// speaks as Nyx, so a `voice` the page sends is not read.
#[tauri::command]
pub(crate) fn nyx_look(
    state: State<'_, ShellState>,
    mood: Option<nyx_core::companion::Mood>,
    tool: Option<String>,
) -> Option<nyx::NyxLook> {
    nyx::look(
        current(&state).adults_on(),
        nyx::activity(mood, tool.as_deref()),
    )
}

/// Settings → Personality's pictures, by preset id: Nyx's alone.
#[tauri::command]
pub(crate) fn nyx_tiles(ids: Vec<String>) -> HashMap<String, String> {
    nyx::tiles(&ids)
}
