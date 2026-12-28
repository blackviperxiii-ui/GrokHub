//! Settings > Slicer engines: list, install, update, remove and choose the
//! slicers in [`nyx_core::print3d::engines`]. Installs run on their own thread
//! and Settings reads their step from [`slicer_engines_list`].

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use nyx_agent::harness as hx;
use nyx_core::print3d::engines::detect::Host;
use nyx_core::print3d::engines::install::{self, Ports};
use nyx_core::print3d::engines::jobs::{End, JobView, Jobs, Step};
use nyx_core::print3d::engines::{self, EngineId, EngineView};
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::local_engine::HttpEngineFetch;
use crate::print_lab::{plate::lock_slicer, require_print_lab};
use crate::{off_main, ShellState};

/// A release's file list. The largest of these runs to a few hundred KB.
const RELEASE_CAP: u64 = 4 * 1024 * 1024;
/// GitHub answers a renamed repository with one redirect.
const REDIRECTS_MAX: usize = 3;

static JOBS: LazyLock<Arc<Jobs>> = LazyLock::new(Arc::default);

#[derive(Serialize)]
pub(crate) struct EngineRow {
    #[serde(flatten)]
    engine: EngineView,
    job: Option<JobView>,
}

fn host() -> Result<Host, String> {
    require_print_lab()?;
    Host::current().ok_or_else(|| "Slicers run on a computer.".into())
}

fn rows(config: &Path, host: &Host) -> Vec<EngineRow> {
    engines::list(config, host)
        .into_iter()
        .map(|engine| EngineRow {
            job: JOBS.view(engine.id),
            engine,
        })
        .collect()
}

/// Do `work` off the main thread, then answer with the new list.
async fn then_list(
    state: State<'_, ShellState>,
    work: impl FnOnce(&Path, &Host) -> Result<(), String> + Send + 'static,
) -> Result<Vec<EngineRow>, String> {
    let config = state.config_dir.clone();
    off_main(move || {
        let host = host()?;
        work(&config, &host)?;
        Ok(rows(&config, &host))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn slicer_engines_list(
    state: State<'_, ShellState>,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, |_, _| Ok(())).await
}

/// Look again and start what is found. `again` also restarts the engines that
/// were checked before.
#[tauri::command]
pub(crate) async fn slicer_engines_redetect(
    state: State<'_, ShellState>,
    again: bool,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, move |config, host| {
        engines::check_found(config, host, None, again, &install::check)
    })
    .await
}

/// Install an engine, or update the app's own copy of it.
#[tauri::command]
pub(crate) async fn slicer_engine_install(
    state: State<'_, ShellState>,
    id: EngineId,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, move |config, host| start_install(config, host, id)).await
}

fn start_install(config: &Path, host: &Host, id: EngineId) -> Result<(), String> {
    nyx_core::offline::refuse()?;
    let ticket = JOBS.begin_install(id)?;
    let (config, host) = (config.to_path_buf(), host.clone());
    std::thread::spawn(move || {
        let ports = Ports {
            release: &|url| release_list(&config, url),
            fetch: &HttpEngineFetch,
            check: &install::check,
            webkit_41: nyx_core::runtime_download::system_lib_found("libwebkit2gtk-4.1.so.0"),
        };
        let run = || install::install(&config, &host, id, &ports, &ticket.ctl, &|s| ticket.step(s));
        let end = if id == EngineId::OrcaSlicer {
            match lock_slicer(&|| ticket.ctl.cancelled()) {
                Some(_guard) => run(),
                None => End::Cancelled,
            }
        } else {
            run()
        };
        ticket.end(end);
    });
    Ok(())
}

/// The program `id` slices with, installed first when it is missing. Joins an
/// install Settings already started. `on` gets each new step.
pub(crate) fn ensure_installed(
    config: &Path,
    id: EngineId,
    stop: &dyn Fn() -> bool,
    on: &mut dyn FnMut(&Step),
) -> Result<PathBuf, String> {
    let host = host()?;
    let find = || engines::resolve(config, &host, id).map(|found| found.path);
    if let Some(program) = find() {
        return Ok(program);
    }
    let name = engines::engine(id).name;
    let running = || matches!(JOBS.view(id), Some(JobView::Running { .. }));
    let started = start_install(config, &host, id);
    // Settings may be installing it already.
    let joined = started.is_err() && running();
    if !joined {
        started?;
    }
    let mut shown = None;
    loop {
        match JOBS.view(id) {
            Some(JobView::Running { step, .. }) => {
                if stop() {
                    if !joined {
                        JOBS.cancel(id);
                    }
                    return Err(format!("The {name} download stopped."));
                }
                if shown.as_ref() != Some(&step) {
                    on(&step);
                    shown = Some(step);
                }
            }
            Some(JobView::Failed { message }) => return Err(message),
            None => return find().ok_or_else(|| format!("The {name} download stopped.")),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tauri::command]
pub(crate) async fn slicer_engine_cancel(
    state: State<'_, ShellState>,
    id: EngineId,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, move |_, _| {
        JOBS.cancel(id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn slicer_engine_remove(
    state: State<'_, ShellState>,
    id: EngineId,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, move |config, host| {
        let ticket = JOBS.begin_remove(id)?;
        let (config, host) = (config.to_path_buf(), host.clone());
        std::thread::spawn(move || {
            let _guard = (id == EngineId::OrcaSlicer).then(|| lock_slicer(&|| false));
            ticket.end(match install::remove(&config, &host, id) {
                Ok(()) => End::Done,
                Err(why) => End::Failed(why),
            });
        });
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn slicer_engine_set_default(
    state: State<'_, ShellState>,
    id: EngineId,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, move |config, _| engines::set_default(config, id)).await
}

fn set_path(config: &Path, host: &Host, id: EngineId, path: &str) -> Result<(), String> {
    engines::set_custom_path(config, host, id, path)?;
    JOBS.dismiss(id);
    engines::check_found(config, host, Some(id), false, &install::check)
}

/// Run an engine from `path`; an empty path goes back to looking for it.
#[tauri::command]
pub(crate) async fn slicer_engine_set_path(
    state: State<'_, ShellState>,
    id: EngineId,
    path: String,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, move |config, host| set_path(config, host, id, &path)).await
}

/// Choose the program in the system's file window.
#[tauri::command]
pub(crate) async fn slicer_engine_browse(
    app: AppHandle,
    state: State<'_, ShellState>,
    id: EngineId,
) -> Result<Vec<EngineRow>, String> {
    then_list(state, move |config, host| {
        #[cfg(desktop)]
        {
            use tauri_plugin_dialog::DialogExt;
            let picked = app
                .dialog()
                .file()
                .set_title(format!("Choose {}", engines::engine(id).name))
                .blocking_pick_file()
                .and_then(|p| p.into_path().ok());
            match picked {
                Some(path) => set_path(config, host, id, &path.to_string_lossy()),
                None => Ok(()),
            }
        }
        #[cfg(mobile)]
        {
            let _ = (app, config, host, id);
            Ok(())
        }
    })
    .await
}

fn release_url_ok(url: &str) -> Result<(), String> {
    nyx_core::offline::refuse()?;
    if url.starts_with("https://api.github.com/") {
        return Ok(());
    }
    Err("The release list must come from GitHub.".into())
}

/// Read a release's file list from GitHub.
fn release_list(config: &Path, url: &str) -> Result<String, String> {
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(20),
        overall: Some(Duration::from_secs(60)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    });
    let resp = nyx_core::http::get_following(
        &agent,
        url,
        &[
            ("user-agent", nyx_agent::USER_AGENT),
            ("accept", "application/vnd.github+json"),
        ],
        REDIRECTS_MAX,
        "while looking up the slicer release",
        &|hop| {
            release_url_ok(hop)?;
            hx::guard_quiet(config, &hx::EgressReq::new(hop, &[]))
        },
    )?;
    if let Some(why) = refusal(resp.status()) {
        return Err(why);
    }
    let mut body = Vec::new();
    resp.into_reader()
        .take(RELEASE_CAP + 1)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() as u64 > RELEASE_CAP {
        return Err("The release list is larger than expected.".into());
    }
    String::from_utf8(body).map_err(|e| e.to_string())
}

fn refusal(status: u16) -> Option<String> {
    match status {
        200 => None,
        403 | 429 => Some(
            "GitHub is limiting downloads from this network right now. Try again in an hour."
                .into(),
        ),
        404 => Some("The maker took this release down. Update the app and try again.".into()),
        other => Some(format!("GitHub answered with error {other}. Try again.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_list_only_comes_from_githubs_api() {
        let repo =
            "https://api.github.com/repos/CrealityOfficial/CrealityPrint/releases/tags/v7.3.3";
        assert_eq!(release_url_ok(repo), Ok(()));
        for other in [
            "http://api.github.com/repos/a/b",
            "https://api.github.com.example.com/repos/a/b",
            "https://example.com/https://api.github.com/",
        ] {
            assert!(release_url_ok(other).is_err(), "{other}");
        }
    }

    #[test]
    fn offline_only_refuses_the_lookup() {
        let _off = nyx_core::offline::force_for_thread(true);
        assert!(release_url_ok("https://api.github.com/repos/a/b").is_err());
    }

    #[test]
    fn a_github_limit_is_explained() {
        assert_eq!(refusal(200), None);
        let limited = refusal(403).unwrap();
        assert!(limited.contains("Try again in an hour"), "{limited}");
        assert_eq!(refusal(429), Some(limited));
        assert!(refusal(500).unwrap().contains("500"));
    }

    #[test]
    fn a_row_is_one_flat_object_with_its_job() {
        let dir = std::env::temp_dir().join(format!("nyx-slicer-rows-{}", std::process::id()));
        let host = Host {
            os: engines::Os::Linux,
            arm: false,
            home: None,
            path: vec![],
            roots: vec![],
            flatpak: vec![],
            tools: None,
        };
        let json = serde_json::to_value(rows(&dir, &host)).unwrap();
        assert_eq!(json[0]["id"], "orca-slicer");
        assert_eq!(json[0]["default"], true);
        assert_eq!(json[0]["offeredVersion"], "2.5.4");
        assert_eq!(json[0]["job"], serde_json::Value::Null);
        assert_eq!(json[1]["id"], "creality-print");
        assert_eq!(json[1]["default"], false);
    }
}
