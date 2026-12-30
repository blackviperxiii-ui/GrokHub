//! Nyx's personality page, heat/adults settings, and Nyx avatar portrait IPC commands.

use std::collections::HashMap;

use tauri::{AppHandle, Manager, State};

#[cfg(desktop)]
use crate::desktop_nyx;
use crate::{
    change_settings, current, nyx, off_main, off_main_in_turn, personality, settings,
    ShellSettings, ShellState,
};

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
pub(crate) async fn set_explicit_personalities(
    app: AppHandle,
    on: bool,
) -> Result<personality::Page, String> {
    off_main_in_turn(move || {
        let state = app.state::<ShellState>();
        if current(&state).adults_only(on).is_none() {
            return Ok(personality::Page {
                age_check: true,
                ..personalities(&state)
            });
        }
        let page = save_shell(&state, |now| {
            now.adults_only(on)
                .ok_or_else(|| "The 18+ check comes first.".to_string())
        })?;
        adults_changed(&app, &state);
        Ok(page)
    })
    .await?
}

/// The 18+ check's yes: remembered for good, with when it was given (never a
/// birth date), and adults-only turns on.
#[tauri::command]
pub(crate) async fn confirm_adult(app: AppHandle) -> Result<personality::Page, String> {
    off_main_in_turn(move || {
        let state = app.state::<ShellState>();
        let page = save_shell(&state, |now| Ok(now.confirm_adult(nyx_core::now_ms())))?;
        adults_changed(&app, &state);
        Ok(page)
    })
    .await?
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
pub(crate) async fn set_quip_heat(
    app: AppHandle,
    heat: nyx_core::personality::Heat,
) -> Result<personality::Page, String> {
    off_main_in_turn(move || {
        save_shell(&app.state::<ShellState>(), |now| {
            Ok(ShellSettings {
                quip_heat: settings::dial_heat(heat),
                ..now
            })
        })
    })
    .await?
}

/// Settings → Personality → Dynamic chat. Applies to the next message.
#[tauri::command]
pub(crate) async fn set_dynamic_chat(
    app: AppHandle,
    on: bool,
) -> Result<personality::Page, String> {
    off_main_in_turn(move || {
        save_shell(&app.state::<ShellState>(), |now| {
            Ok(ShellSettings {
                dynamic_chat: on,
                ..now
            })
        })
    })
    .await?
}

/// Saves the shell's settings and returns the Personality page they make.
fn save_shell(
    state: &ShellState,
    change: impl FnOnce(ShellSettings) -> Result<ShellSettings, String>,
) -> Result<personality::Page, String> {
    Ok(personality::load(&change_settings(state, change)?))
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
