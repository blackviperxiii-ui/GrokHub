//! App self-update status, channel, download/install IPC commands, and update watcher.

#[cfg(desktop)]
use std::path::PathBuf;
#[cfg(desktop)]
use std::time::Duration;

use tauri::{AppHandle, State};

#[cfg(desktop)]
use crate::startup_timing;
use crate::{off_main, off_main_in_turn, shell_update, ShellState};

#[tauri::command]
pub(crate) async fn get_update_status(
    state: State<'_, ShellState>,
) -> Result<shell_update::UpdateView, String> {
    let dir = state.config_dir.clone();
    off_main(move || shell_update::UpdateView::now(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_update_channel(
    state: State<'_, ShellState>,
    channel: String,
) -> Result<shell_update::UpdateView, String> {
    let channel = nyx_core::Channel::parse(&channel).ok_or("unknown channel")?;
    let dir = state.config_dir.clone();
    off_main_in_turn(move || {
        shell_update::set_channel(&dir, channel)?;
        Ok(shell_update::UpdateView::now(&dir))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn check_shell_update(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<shell_update::UpdateView, String> {
    let dir = state.config_dir.clone();
    #[cfg(desktop)]
    {
        let mut view = shell_update::UpdateView::now(&dir);
        if view.updatable {
            view.available = shell_update::plugin::check(&app, &dir)
                .await?
                .map(|u| u.version);
            // `now` read the record before this check cleared it.
            view.check_failed = None;
        }
        Ok(view)
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(shell_update::UpdateView::now(&dir))
    }
}

#[tauri::command]
pub(crate) async fn install_shell_update(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    #[cfg(desktop)]
    {
        if !shell_update::UpdateView::now(&dir).updatable {
            return Err("This install doesn't update itself.".into());
        }
        // Download only: restart is a separate tap so chat stays free.
        shell_update::plugin::download(&app, &dir).await
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, dir);
        Err("Updates aren't available on this device.".into())
    }
}

#[tauri::command]
pub(crate) fn get_shell_update_phase() -> shell_update::UpdatePhase {
    #[cfg(desktop)]
    {
        shell_update::plugin::phase()
    }
    #[cfg(not(desktop))]
    {
        shell_update::UpdatePhase::Idle
    }
}

#[tauri::command]
pub(crate) async fn restart_shell_update(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    #[cfg(desktop)]
    {
        if !shell_update::UpdateView::now(&dir).updatable {
            return Err("This install doesn't update itself.".into());
        }
        // Manual Install / Restart: may proceed during a print, with a warning.
        shell_update::plugin::apply(&app, &dir, true).await
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, dir);
        Err("Updates aren't available on this device.".into())
    }
}

/// One-click go-back to the lasting previous signed version (Windows / macOS).
#[tauri::command]
pub(crate) fn go_back_shell_update(state: State<'_, ShellState>) -> Result<(), String> {
    #[cfg(desktop)]
    {
        use crate::update_rollback::{self, LaunchAction};
        let dir = state.config_dir.clone();
        let running = shell_update::version();
        match update_rollback::go_back(&dir, &running)? {
            LaunchAction::Continue => Err("Couldn't go back to the previous version.".into()),
            LaunchAction::Relaunch(old) => {
                let mut cmd = nyx_core::proc_util::command(&old);
                cmd.args(std::env::args_os().skip(1));
                cmd.spawn()
                    .map_err(|e| format!("Couldn't start the previous version: {e}"))?;
                std::process::exit(0);
            }
            LaunchAction::ExitAfterInstaller => {
                std::process::exit(0);
            }
        }
    }
    #[cfg(not(desktop))]
    {
        let _ = state;
        Err("Going back isn't available on this device.".into())
    }
}

/// Look for an update now and then while the shell runs; tell the UI.
/// Auto-install only runs for a deferred update once every known print is idle.
#[cfg(desktop)]
pub(crate) fn watch_for_updates(app: AppHandle, config_dir: PathBuf) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(90)).await;
        loop {
            let mut view = shell_update::UpdateView::now(&config_dir);
            if view.updatable {
                // A failure is no longer swallowed: check() records it for
                // the Updates page (offline mode records nothing), and an
                // open page hears it now, and again when a later check
                // clears it.
                let had_failed = view.check_failed.is_some();
                let found = shell_update::plugin::check(&app, &config_dir).await;
                view.check_failed = shell_update::last_check_failed();
                view.available = found.ok().flatten().map(|u| u.version);
                if view.available.is_some() || view.check_failed.is_some() || had_failed {
                    startup_timing::emit_or_queue(&app, shell_update::UPDATE_EVENT, &view);
                }
                // Deferred install after a print: once idle, finish the update.
                if crate::update_defer::load_deferred(&config_dir).is_some() {
                    if let Err(e) =
                        shell_update::plugin::apply_if_deferred_and_idle(&app, &config_dir).await
                    {
                        eprintln!("deferred update install: {e}");
                    }
                }
            }
            // While a print-deferred update is waiting, poll more often than
            // the two-hour check so install happens soon after the job ends.
            let wait = if crate::update_defer::load_deferred(&config_dir).is_some() {
                Duration::from_secs(60)
            } else {
                shell_update::CHECK_EVERY
            };
            tokio::time::sleep(wait).await;
        }
    });
}
