//! Personality presets, heat/adults settings, and Nyx avatar portrait IPC commands.

use std::collections::HashMap;

use tauri::{AppHandle, State};

#[cfg(desktop)]
use crate::desktop_nyx;
use crate::{current, nyx, off_main, personality, settings, ShellSettings, ShellState};

#[tauri::command]
pub(crate) async fn get_personalities(
    state: State<'_, ShellState>,
) -> Result<personality::Page, String> {
    let (dir, now) = (state.config_dir.clone(), current(&state));
    off_main(move || personality::load(&dir, &now)).await
}

/// The default voice for every chat; applies to the next message.
#[tauri::command]
pub(crate) fn set_personality(
    state: State<'_, ShellState>,
    id: String,
) -> Result<personality::Page, String> {
    let now = current(&state);
    let picked = personality::allowed(personality::pick(&state.config_dir, &id)?, now.adults_on())?;
    let next = ShellSettings {
        personality: personality::stored_id(&picked.id),
        ..now
    };
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(personalities(&state))
}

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
    personality::load(&state.config_dir, &current(state))
}

/// Returns the copy's id with the page, so the editor can open it.
#[tauri::command]
pub(crate) fn duplicate_personality(
    state: State<'_, ShellState>,
    id: String,
) -> Result<(String, personality::Page), String> {
    let copy = personality::duplicate(&state.config_dir, &id)?;
    Ok((copy, personalities(&state)))
}

#[tauri::command]
pub(crate) fn save_personality(
    state: State<'_, ShellState>,
    edit: personality::Edit,
) -> Result<personality::Page, String> {
    personality::save(&state.config_dir, edit)?;
    Ok(personalities(&state))
}

/// Deleting the default voice's preset puts chats back on the default voice.
#[tauri::command]
pub(crate) fn delete_personality(
    state: State<'_, ShellState>,
    id: String,
) -> Result<personality::Page, String> {
    personality::delete(&state.config_dir, &id)?;
    let mut now = current(&state);
    if personality::shown_id(&now.personality) == id.trim() {
        now.personality = String::new();
        settings::save(&state.config_dir, &now)?;
        *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = now.clone();
    }
    Ok(personalities(&state))
}

/// The chat's Nyx for the voice in use (or `voice`) and what the chat is
/// doing: a running tool's title, else `mood`. Explicit art only with
/// Adults-only personalities on.
#[tauri::command]
pub(crate) fn nyx_look(
    state: State<'_, ShellState>,
    voice: Option<String>,
    mood: Option<nyx_core::companion::Mood>,
    tool: Option<String>,
) -> Option<nyx::NyxLook> {
    let now = current(&state);
    nyx::look(
        &state.config_dir,
        voice.as_deref().unwrap_or(&now.personality),
        now.adults_on(),
        nyx::activity(mood, tool.as_deref()),
    )
}

/// Settings → Personality's pictures, by preset id.
#[tauri::command]
pub(crate) fn nyx_tiles(state: State<'_, ShellState>, ids: Vec<String>) -> HashMap<String, String> {
    nyx::tiles(&ids, current(&state).adults_on())
}
