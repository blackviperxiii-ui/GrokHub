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

/// One-click go-back to the lasting previous version (Windows / macOS).
#[tauri::command]
pub(crate) async fn go_back_shell_update(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    #[cfg(desktop)]
    {
        let dir = state.config_dir.clone();
        go_back_in_turn(dir, shell_update::version(), move |action| {
            finish_go_back(&app, action)
        })
        .await
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, state);
        Err("Going back isn't available on this device.".into())
    }
}

#[cfg(desktop)]
async fn go_back_in_turn(
    dir: PathBuf,
    running: String,
    finish: impl FnOnce(crate::update_rollback::LaunchAction) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    off_main_in_turn(move || {
        let action = crate::update_rollback::go_back(&dir, &running)?;
        finish(action)
    })
    .await?
}

#[cfg(desktop)]
fn finish_go_back(
    app: &AppHandle,
    action: crate::update_rollback::LaunchAction,
) -> Result<(), String> {
    use crate::update_rollback::LaunchAction;
    match action {
        LaunchAction::Continue => Err("Couldn't go back to the previous version.".into()),
        LaunchAction::Relaunch(old) => {
            // Also frees the single-instance lock, or the old version
            // would hand over to this one and quit.
            crate::before_update_exit(app);
            let mut cmd = nyx_core::proc_util::command(&old);
            cmd.args(std::env::args_os().skip(1));
            if let Err(e) = cmd.spawn() {
                eprintln!("couldn't start the previous version: {e}");
            }
            std::process::exit(0);
        }
        LaunchAction::ExitAfterInstaller => {
            crate::before_update_exit(app);
            std::process::exit(0);
        }
    }
}

/// Look for an update now and then while the shell runs; tell the UI.
/// Auto-install only runs for a deferred update once every known print is idle.
#[cfg(desktop)]
pub(crate) fn watch_for_updates(app: AppHandle, config_dir: PathBuf) {
    const FIRST_LOOK: Duration = Duration::from_secs(90);
    tauri::async_runtime::spawn(shell_update::plugin::watch_deferred(
        app.clone(),
        config_dir.clone(),
        FIRST_LOOK,
    ));
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_LOOK).await;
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
            }
            tokio::time::sleep(shell_update::CHECK_EVERY).await;
        }
    });
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;
    use crate::update_rollback;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-updates-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn go_back_in_turn_runs_off_caller_thread_and_passes_action() {
        let dir = temp_dir("off-main");
        let target = dir.join("bin/nyx-agent.exe");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "running").unwrap();
        update_rollback::save_windows_candidate(&dir, "3.5.0-beta.1", b"old-installer", None)
            .unwrap();
        update_rollback::prepare_windows(&dir, &target, "3.5.0-beta.1", "3.5.0-beta.2").unwrap();
        update_rollback::mark_healthy(&dir, "3.5.0-beta.2");

        let caller_tid = std::thread::current().id();
        let (tx, rx) = std::sync::mpsc::channel();
        let res = tauri::async_runtime::block_on(go_back_in_turn(
            dir.clone(),
            "3.5.0-beta.2".into(),
            move |action| {
                let _ = tx.send((std::thread::current().id(), action));
                Ok(())
            },
        ));
        assert_eq!(res, Ok(()));
        let (worker_tid, action) = rx.recv().expect("finish callback invoked");
        assert_ne!(worker_tid, caller_tid);
        assert_eq!(action, update_rollback::LaunchAction::ExitAfterInstaller);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn go_back_in_turn_preserves_missing_backup_error() {
        let dir = temp_dir("missing-backup");
        let err = tauri::async_runtime::block_on(go_back_in_turn(
            dir.clone(),
            "3.5.0-beta.2".into(),
            |_action| Ok(()),
        ))
        .unwrap_err();
        assert_eq!(err, "no previous version to go back to");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
