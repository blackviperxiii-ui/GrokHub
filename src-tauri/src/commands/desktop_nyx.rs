//! Desktop-companion (floating Nyx avatar window) IPC commands and tray watcher.

use tauri::{AppHandle, Manager, State};

use crate::{current, desktop_nyx, nyx, settings, ShellSettings, ShellState};

/// Labs / dock: desktop companion state (switch, undock, wardrobe, effects).
#[tauri::command]
pub(crate) fn desktop_nyx_get(state: State<'_, ShellState>) -> desktop_nyx::State {
    desktop_nyx::state_now(&current(&state))
}

/// What the chat on screen is doing: her voice look, and the activity (a
/// running tool's title, else `mood`) whose outfit "Pick for me" wears.
/// Every page and her desk hear it when it changed.
#[tauri::command]
pub(crate) fn desktop_nyx_look(
    app: AppHandle,
    state: State<'_, ShellState>,
    look: desktop_nyx::VoiceLook,
    mood: Option<nyx_core::companion::Mood>,
    tool: Option<String>,
) {
    let mood = Some(nyx::activity(mood, tool.as_deref()));
    if desktop_nyx::set_life(desktop_nyx::Life { look, mood }) {
        desktop_nyx::publish(&app, &current(&state));
    }
}

/// The chat's spoken reply, for her talk hop: her desk alone hears it.
#[tauri::command]
pub(crate) fn desktop_nyx_talk(app: AppHandle, talk: Option<desktop_nyx::Talk>) {
    use tauri::Emitter;
    let talk = talk.and_then(desktop_nyx::Talk::checked);
    let _ = app.emit_to(desktop_nyx::LABEL, desktop_nyx::TALK_EVENT, talk);
}

/// Every desktop-companion write: save, store, apply the window when asked
/// (`show_window` hides it while docked), then the tray and every page hear
/// it, even when the window couldn't be applied.
fn desktop_nyx_commit(
    app: &AppHandle,
    state: &ShellState,
    next: ShellSettings,
    window: bool,
) -> Result<desktop_nyx::State, String> {
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    let shown = if window {
        desktop_nyx::show_window(app, &next).map(|()| {
            let _ = desktop_nyx::apply_behind(app, next.desktop_nyx_behind);
        })
    } else {
        Ok(())
    };
    let told = desktop_nyx::publish(app, &next);
    shown.map(|()| told)
}

/// One desktop-companion write at a time, from the read to the window: two
/// pop-outs at once (a double click, or the tray during the dock's) would
/// each build her window, and a read taken outside could undo a newer
/// write. Only async callers take it; the main thread never waits on it,
/// because building her window needs the main thread.
static DESKTOP_NYX_WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn desktop_nyx_write(
    app: &AppHandle,
    state: &ShellState,
    window: bool,
    change: impl FnOnce(ShellSettings) -> Result<ShellSettings, String>,
) -> Result<desktop_nyx::State, String> {
    let _one = DESKTOP_NYX_WRITES.lock().await;
    let next = change(current(state))?;
    desktop_nyx_commit(app, state, next, window)
}

/// The desktop-companion writers are async: building her webview from a
/// sync command (the main thread) can hang on Windows, and the write lock
/// must never block the main thread.
#[tauri::command]
pub(crate) async fn desktop_nyx_set(
    app: AppHandle,
    state: State<'_, ShellState>,
    patch: desktop_nyx::Patch,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, true, |now| {
        Ok(desktop_nyx::apply_patch(now, patch))
    })
    .await
}

#[tauri::command]
pub(crate) async fn desktop_nyx_undock(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, true, |mut next| {
        next.desktop_nyx = true;
        next.desktop_nyx_undocked = true;
        Ok(next)
    })
    .await
}

#[tauri::command]
pub(crate) async fn desktop_nyx_dock(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, true, |now| {
        Ok(desktop_nyx::apply_patch(
            now,
            desktop_nyx::Patch {
                undocked: Some(false),
                ..desktop_nyx::Patch::default()
            },
        ))
    })
    .await
}

#[tauri::command]
pub(crate) async fn desktop_nyx_set_outfit(
    app: AppHandle,
    state: State<'_, ShellState>,
    id: Option<String>,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, false, |now| desktop_nyx::set_outfit(now, id)).await
}

/// The tray's "Nyx on desktop". The settings decide, never the item's own
/// tick, and the window work runs off the menu callback.
pub(crate) fn desktop_nyx_from_tray(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<ShellState>();
        let toggled = desktop_nyx_write(&app, &state, true, |now| {
            desktop_nyx::tray_toggle(now).ok_or_else(|| "Labs is off".to_string())
        })
        .await;
        // A click flips the tick itself: a click that changed nothing (Labs
        // off, or the save failed) must put the settings' answer back.
        if toggled.is_err() {
            desktop_nyx::refresh_tray(&current(&state));
        }
    });
}

/// Her page's parts that take the mouse; the desk watch lets clicks
/// through everywhere else.
#[tauri::command]
pub(crate) fn desktop_nyx_set_hit(boxes: Vec<desktop_nyx::HitBox>) {
    desktop_nyx::set_hit(boxes);
}

/// A press on her: the system drags her window, and the desk watch saves
/// where she lands. Sync, so it runs on the main thread, as dragging needs.
#[tauri::command]
pub(crate) fn desktop_nyx_drag(app: AppHandle) -> Result<(), String> {
    desktop_nyx::start_drag(&app)
}

/// The desk watch: every frame, click-through follows the cursor, and a
/// dropped window saves its spot through the one desktop-companion write.
pub(crate) fn desktop_nyx_watch(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("desktop-nyx".into())
        .spawn(move || loop {
            std::thread::sleep(desktop_nyx::CURSOR_FRAME);
            let frame = desktop_nyx::tick(&app);
            let state = app.state::<ShellState>();
            if let Some(drop) = frame.landing {
                // The write publishes, and the state it sends carries the
                // game hiding too.
                let _ =
                    tauri::async_runtime::block_on(desktop_nyx_write(&app, &state, false, |now| {
                        Ok(desktop_nyx::save_pos(now, drop.pos, drop.origin, drop.size))
                    }));
            } else if frame.game_changed {
                desktop_nyx::publish(&app, &current(&state));
            }
        });
}
