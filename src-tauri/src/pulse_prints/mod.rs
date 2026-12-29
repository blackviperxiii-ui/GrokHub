//! Pulse 3D Prints: card details and one-tap handoff to Print Lab.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use nyx_agent::harness as hx;
use nyx_core::http;
use nyx_core::pulse_print3d::{self as p3, view, Provider, Request};
use nyx_core::UpdateCard;
use tauri::{AppHandle, State};

use crate::ShellState;

const IMPORTS: &str = "pulse-print3d-imports.json";
const LIST_CAP: u64 = 16 * 1024 * 1024;
static IMPORTS_LOCK: Mutex<()> = Mutex::new(());

pub(crate) trait Net {
    fn get(&self, url: &str, headers: &[(String, String)], cap: u64) -> Result<Vec<u8>, String>;
}

struct Live<'a> {
    config: &'a Path,
}

impl Net for Live<'_> {
    fn get(&self, url: &str, headers: &[(String, String)], cap: u64) -> Result<Vec<u8>, String> {
        if nyx_core::offline::enabled() {
            return Err("Offline only is on. Turn it off to download this model.".into());
        }
        let mut url = url.to_string();
        for hop in 0..=5 {
            if !nyx_core::public_http_url(&url) || p3::outbound_only(&url) {
                return Err("This model download address is not allowed.".into());
            }
            // API keys can be in the query; the egress check needs only the endpoint.
            let endpoint = url.split('?').next().unwrap_or(&url);
            hx::guard_quiet(
                self.config,
                &hx::EgressReq::new(endpoint, &[hx::DataClass::Chat]),
            )
            .map_err(|_| "The network settings block this model download.".to_string())?;
            let agent = http::agent(http::Opts {
                redirects: 0,
                overall: Some(Duration::from_secs(60)),
                public_only: true,
                ..Default::default()
            });
            let mut call = agent.get(&url).header("user-agent", nyx_agent::USER_AGENT);
            // Credentials go only to the original API request.
            if hop == 0 {
                for (name, value) in headers {
                    call = call.header(name, value);
                }
            }
            let resp = call.call().map_err(|e| match e {
                http::Error::Status { code, .. } => {
                    format!("The model download failed (HTTP {code}).")
                }
                http::Error::Transport { .. } => {
                    "The model download failed because of a network error.".to_string()
                }
            })?;
            let status = resp.status();
            if (300..400).contains(&status) {
                let location = resp
                    .header("location")
                    .ok_or_else(|| format!("The model download failed (HTTP {status})."))?;
                url = view::resolve_redirect(&url, location)?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(format!("The model download failed (HTTP {status})."));
            }
            let mut buf = Vec::new();
            resp.into_reader()
                .take(cap + 1)
                .read_to_end(&mut buf)
                .map_err(|_| "The model download timed out or was interrupted.".to_string())?;
            if buf.len() as u64 > cap {
                return Err("The model download is too large.".into());
            }
            return Ok(buf);
        }
        Err("The model download redirected too many times.".into())
    }
}

fn imports(config: &Path) -> BTreeMap<String, String> {
    std::fs::read(config.join(IMPORTS))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn previous(config: &Path, card: &UpdateCard) -> Option<String> {
    let name = imports(config).remove(&card.id)?;
    crate::print_lab::library::library_path(config, &name)
        .ok()
        .map(|_| name)
}

fn remember(config: &Path, card: &UpdateCard, name: &str) -> Result<(), String> {
    let _guard = IMPORTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = imports(config);
    map.insert(card.id.clone(), name.to_string());
    let text = serde_json::to_string(&map).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&config.join(IMPORTS), &text)
}

/// Attach 3D Print details to the posts of one Pulse page.
pub(crate) fn attach(config: &Path, cards: &[UpdateCard], posts: &mut [crate::pulse::Post]) {
    if !cards.iter().any(view::is_print_card) {
        return;
    }
    let local = view::LocalIndex::open(config);
    let by_id: std::collections::HashMap<&str, &UpdateCard> = cards
        .iter()
        .filter(|c| view::is_print_card(c))
        .map(|c| (c.id.as_str(), c))
        .collect();
    let saved = imports(config);
    let Ok(printer) = nyx_core::print3d::session::printer_in_use(config) else {
        return;
    };
    for post in posts {
        let Some(card) = by_id.get(post.id.as_str()) else {
            continue;
        };
        let mut details = view::view(card, local.as_ref(), &printer);
        if let Some(d) = details.as_mut() {
            if card.pulse.print3d.is_some()
                && saved.get(&card.id).is_some_and(|name| {
                    crate::print_lab::library::library_path(config, name).is_ok()
                })
            {
                d.handoff = view::Handoff::Auto;
            }
        }
        post.print3d = details;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Prepared {
    Model(String),
    ChooseFile,
}

fn read_local(path: &Path) -> Result<Vec<u8>, String> {
    crate::print_lab::read_capped(path, nyx_core::attach::MODEL_FILE_CAP)
}

fn save(config: &Path, name: &str, bytes: &[u8]) -> Result<String, String> {
    let name = view::library_name(name)?;
    crate::print_lab::library::import_reusing(config, &name, bytes).map(|f| f.name)
}

fn save_local(config: &Path, path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("That model file has no name.")?;
    view::library_name(name)?;
    let bytes = read_local(path)?;
    save(config, name, &bytes)
}

/// Put the card's model in Print Lab, or say that the user needs to choose a
/// downloaded file.
pub(crate) fn prepare(
    config: &Path,
    card: &UpdateCard,
    settings: &dyn Fn() -> Result<p3::Settings, String>,
    net: &dyn Net,
) -> Result<Prepared, String> {
    if !view::is_print_card(card) {
        return Err("This card is not a 3D model.".into());
    }
    let local = view::LocalIndex::open(config);
    let path = view::local_path(local.as_ref(), card);
    drop(local);

    if card.pulse.print3d.is_none() {
        let path =
            path.ok_or("This downloaded model is missing or is not an STL, 3MF, OBJ or GLB file.")?;
        if !nyx_core::pulse_models::visual::file_settled(&path) {
            return Err("This model is still being written. Try again in a moment.".into());
        }
        return save_local(config, &path).map(Prepared::Model);
    }

    if let Some(name) = previous(config, card) {
        return Ok(Prepared::Model(name));
    }
    if let Some(path) = path {
        let name = save_local(config, &path)?;
        remember(config, card, &name)?;
        return Ok(Prepared::Model(name));
    }
    let info = card
        .pulse
        .print3d
        .as_ref()
        .ok_or("This card is not a 3D model.")?;
    if info.price == p3::Price::Paid
        || !matches!(info.provider, Provider::Github | Provider::Thingiverse)
    {
        return Ok(Prepared::ChooseFile);
    }
    let settings = settings()?;
    let request: Request = view::files_request(card, &settings)?;
    let list = net.get(&request.url, &request.headers, LIST_CAP)?;
    let file = view::choose_file(card, &String::from_utf8_lossy(&list))?;
    let headers = view::download_headers(card, &settings, &file);
    let bytes = net.get(&file.url, &headers, nyx_core::attach::MODEL_FILE_CAP)?;
    view::check_model_bytes(&file.name, &bytes)?;
    let name = save(config, &file.name, &bytes)?;
    remember(config, card, &name)?;
    Ok(Prepared::Model(name))
}

fn choose_file(
    app: &AppHandle,
    config: &Path,
    card: &UpdateCard,
) -> Result<Option<String>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let Some(path) = app
            .dialog()
            .file()
            .set_title("Choose the downloaded 3D model")
            .add_filter(
                "Models",
                &["stl", "3mf", "obj", "glb", "STL", "3MF", "OBJ", "GLB"],
            )
            .blocking_pick_file()
            .and_then(|p| p.into_path().ok())
        else {
            return Ok(None);
        };
        let name = save_local(config, &path)?;
        if card.pulse.print3d.is_some() {
            remember(config, card, &name)?;
        }
        Ok(Some(name))
    }
    #[cfg(mobile)]
    {
        let _ = (app, config, card);
        Err(crate::attach::NO_PICKER.into())
    }
}

/// Bring a Pulse 3D model into Print Lab and return its library name.
/// `None` when the user closes the file picker.
#[tauri::command]
pub(crate) async fn pulse_print3d_open(
    app: AppHandle,
    state: State<'_, ShellState>,
    id: String,
    choose: Option<bool>,
) -> Result<Option<String>, String> {
    crate::capabilities::needs(crate::capabilities::current().print_lab, "Print Lab")?;
    let config = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let card = crate::pulse::find(&config, &id)?;
        if !view::is_print_card(&card) {
            return Err("This card is not a 3D model.".to_string());
        }
        if choose == Some(true) {
            return choose_file(&app, &config, &card);
        }
        let prepared = prepare(
            &config,
            &card,
            &|| p3::Settings::load(&config),
            &Live { config: &config },
        )?;
        match prepared {
            Prepared::Model(name) => Ok(Some(name)),
            Prepared::ChooseFile => choose_file(&app, &config, &card),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
