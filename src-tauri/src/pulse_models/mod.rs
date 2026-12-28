//! Desktop rendering and vision tagging for indexed 3D models.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use nyx_core::pulse_models::visual::{self, PendingKind, RenderGeometry, VisualTags};
use nyx_core::pulse_models::{ModelIndex, DB_FILE};
use nyx_core::UpdateCard;
use serde::Serialize;
use tauri::State;

use crate::ShellState;

const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const UNAVAILABLE_RETRY: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Backoff {
    models: HashMap<(PathBuf, String), Instant>,
    unavailable: HashMap<PathBuf, Instant>,
    synced: HashMap<PathBuf, Instant>,
}

static BACKOFF: Mutex<Option<Backoff>> = Mutex::new(None);
static CARDS: Mutex<()> = Mutex::new(());

fn backoff<T>(f: impl FnOnce(&mut Backoff) -> T) -> T {
    let mut guard = BACKOFF.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Backoff::default))
}

fn defer(config: &Path, hash: &str) {
    backoff(|b| {
        b.models.insert(
            (config.to_path_buf(), hash.to_string()),
            Instant::now() + RETRY_AFTER,
        );
    });
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Job {
    kind: PendingKind,
    hash: String,
    format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes_base64: Option<String>,
}

fn open(config: &Path) -> Result<ModelIndex, String> {
    ModelIndex::open(&config.join(DB_FILE))
}

fn enabled(config: &Path) -> bool {
    crate::pc_files::switch_on(config, "modelDrop") && config.join(DB_FILE).is_file()
}

fn require_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Model previews are rendered by the main window.".into())
    }
}

/// Put the stored preview and tags on one card. Returns whether it changed.
fn apply(
    config: &Path,
    index: &ModelIndex,
    card: &mut UpdateCard,
    hash: &str,
    format: &str,
    refresh: bool,
) -> Result<bool, String> {
    let data = index.card_visual(hash, format)?;
    let mut changed = false;
    if let Some(bytes) = data.thumbnail {
        let key = visual::thumbnail_key(hash);
        let file =
            crate::pulse_feed::images_dir(config).join(nyx_core::pulse::image_cache_name(&key));
        let stored =
            (!refresh && file.is_file()) || crate::pulse_feed::store_image(config, &key, &bytes);
        if stored && card.pulse.image_urls != vec![key.clone()] {
            card.pulse.image_urls = vec![key];
            changed = true;
        }
    }
    let mut body = card.body.clone().unwrap_or_default();
    if format == "glb" && body.contains(", dimensions unknown.") {
        if let Some(g) = &data.geometry {
            let [x, y, z] = g.size.map(|m| m * 1000.0);
            body = body.replacen(
                ", dimensions unknown.",
                &format!(", {x:.0} × {y:.0} × {z:.0} mm."),
                1,
            );
        }
    }
    if let Some(tags) = &data.tags {
        let summary = tags.summary();
        if !body.contains(&summary) {
            if !body.is_empty() {
                body.push(' ');
            }
            body.push_str(&summary);
        }
    }
    if !body.is_empty() && card.body.as_deref() != Some(body.as_str()) {
        card.body = Some(body);
        changed = true;
    }
    let traits = match index.indexed_model(hash, format) {
        Ok(model) => nyx_core::pulse_print3d::model_traits(&model.profile, data.tags.as_ref()),
        // A removed file keeps its card and the traits already on it.
        Err(_) => match &data.tags {
            Some(tags) => nyx_core::pulse_print3d::model_traits(
                &nyx_core::pulse_models::ModelProfile::default(),
                Some(tags),
            ),
            None => card
                .pulse
                .traits
                .iter()
                .filter(|t| t.starts_with("print3d:"))
                .cloned()
                .collect(),
        },
    };
    changed |= nyx_core::pulse_print3d::apply_traits(card, &traits);
    Ok(changed)
}

/// Update existing model-drop cards, including those posted by earlier versions.
pub(crate) fn sync_cards(
    config: &Path,
    index: &ModelIndex,
    refresh: Option<&str>,
) -> Result<usize, String> {
    let _one = CARDS.lock().unwrap_or_else(|e| e.into_inner());
    let mut error = None;
    let mut completed = Vec::new();
    let count = crate::pulse::edit_cards(config, &mut |cards| {
        let mut count = 0;
        for card in cards.iter_mut() {
            if !card.source_id.starts_with("model-drop:") {
                continue;
            }
            let result = index
                .card_model(&card.source_id)
                .and_then(|model| match model {
                    Some((hash, format)) => {
                        let mut changed = false;
                        if let Some(previous) = index.pending_card_details(&card.source_id)? {
                            changed = update_details(index, card, &hash, &format, &previous)?;
                            completed.push(card.source_id.clone());
                        }
                        let applied = apply(
                            config,
                            index,
                            card,
                            &hash,
                            &format,
                            refresh == Some(hash.as_str()),
                        )?;
                        Ok(changed || applied)
                    }
                    None => Ok(false),
                });
            match result {
                Ok(true) => count += 1,
                Ok(false) => {}
                Err(e) => {
                    error.get_or_insert(e);
                }
            }
        }
        count
    })?;
    for source_id in completed {
        index.clear_card_details(&source_id)?;
    }
    match error {
        Some(e) => Err(e),
        None => Ok(count),
    }
}

/// Replace the details written while a download was incomplete, or those of
/// earlier content at the same path.
fn update_details(
    index: &ModelIndex,
    card: &mut UpdateCard,
    hash: &str,
    format: &str,
    previous: &str,
) -> Result<bool, String> {
    let Ok(model) = index.indexed_model(hash, format) else {
        return Ok(false);
    };
    let name = card
        .source_id
        .strip_prefix("model-drop:")
        .unwrap_or_default()
        .to_string();
    let detail = nyx_core::model_drop::ModelOffer {
        file: nyx_core::model_drop::ModelFile {
            path: model.path.clone(),
            name,
            bytes: model.bytes,
        },
        dims: model
            .profile
            .geometry
            .as_ref()
            .map(|g| g.bounds.extents.map(|v| v as f32)),
        thumb: None,
    }
    .detail();
    let mut changed = false;
    if !previous.is_empty() && previous != hash {
        let old_key = visual::thumbnail_key(previous);
        if card.pulse.image_urls == vec![old_key] {
            card.pulse.image_urls.clear();
            changed = true;
        }
    }
    if let Some(body) = card.body.as_deref() {
        let end = [
            body.find(". Open it in "),
            body.find(". Get a print profile, or move it to your models folder."),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(end) = end {
            let mut rest = body[end..].to_string();
            if !previous.is_empty() && previous != hash {
                let old = index.card_visual(previous, format)?;
                if let Some(tags) = old.tags {
                    let suffix = format!(" {}", tags.summary());
                    if rest.ends_with(&suffix) {
                        rest.truncate(rest.len() - suffix.len());
                    }
                }
            }
            let updated = format!("{detail}{rest}");
            if updated != body {
                card.body = Some(updated);
                changed = true;
            }
        }
    }
    Ok(changed)
}

/// Record a newly detected download and attach any cached preview before posting.
/// A download that is still being written is bound by a later sync.
pub(crate) fn prepare_card(
    config: &Path,
    index: &ModelIndex,
    file: &nyx_core::model_drop::ModelFile,
    card: &mut UpdateCard,
) -> Result<(), String> {
    if let Some(model) = index.settled_model(&file.path)? {
        index.bind_card(&card.source_id, &model)?;
        apply(config, index, card, &model.hash, &model.format, false)?;
    } else {
        index.defer_card_details(&card.source_id, "")?;
    }
    Ok(())
}

fn next(config: &Path) -> Result<Option<Job>, String> {
    if !enabled(config) {
        return Ok(None);
    }
    let index = open(config)?;
    let now = Instant::now();
    let (skip, waiting, sync) = backoff(|b| {
        b.models.retain(|_, until| *until > now);
        b.unavailable.retain(|_, until| *until > now);
        let skip: HashSet<String> = b
            .models
            .keys()
            .filter(|(dir, _)| dir == config)
            .map(|(_, hash)| hash.clone())
            .collect();
        let sync = b
            .synced
            .get(config)
            .is_none_or(|last| now.duration_since(*last) >= Duration::from_secs(20));
        if sync {
            b.synced.insert(config.to_path_buf(), now);
        }
        (skip, b.unavailable.contains_key(config), sync)
    });
    if sync {
        sync_cards(config, &index, None)?;
    }
    let mut skip = skip;
    let include_tags = !waiting && nyx_agent::route::local_vision::model_vision_available(config);
    loop {
        let Some(pending) = index.next_visual(&skip, include_tags)? else {
            return Ok(None);
        };
        let model = pending.model;
        // Do not render or tag a download that is still being written.
        if !visual::file_settled(&model.path) {
            skip.insert(model.hash);
            continue;
        }
        let bytes_base64 = match pending.kind {
            PendingKind::Render => match index.model_bytes(&model) {
                Ok(bytes) => Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
                Err(_) => {
                    defer(config, &model.hash);
                    skip.insert(model.hash);
                    continue;
                }
            },
            PendingKind::Tag => None,
        };
        return Ok(Some(Job {
            kind: pending.kind,
            hash: model.hash,
            format: model.format,
            bytes_base64,
        }));
    }
}

fn save_render(
    config: &Path,
    hash: &str,
    format: &str,
    contact_sheet: &str,
    thumbnail: &str,
    geometry: Option<RenderGeometry>,
) -> Result<(), String> {
    if !enabled(config) {
        return Err("Model detection is turned off.".into());
    }
    let index = open(config)?;
    let model = index.indexed_model(hash, format)?;
    let sheet = visual::decode_png(contact_sheet)?;
    let thumb = visual::decode_png(thumbnail)?;
    for bytes in [&sheet, &thumb] {
        image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .map_err(|e| format!("invalid preview image: {e}"))?;
    }
    if let Some(g) = &geometry {
        if !g.size.iter().all(|v| v.is_finite() && *v >= 0.0) {
            return Err("invalid model dimensions".into());
        }
    }
    index.save_render(&model, &sheet, &thumb, geometry.as_ref())?;
    sync_cards(config, &index, Some(hash))?;
    Ok(())
}

type Ask<'a> = dyn FnMut(&[u8], &str) -> Result<Option<VisualTags>, String> + 'a;

fn tag(config: &Path, hash: &str, format: &str, ask: &mut Ask<'_>) -> Result<bool, String> {
    if !enabled(config) {
        return Ok(false);
    }
    let index = open(config)?;
    let model = index.indexed_model(hash, format)?;
    let settled = index.settled_model(&model.path)?;
    if !settled.is_some_and(|current| current.hash == hash && current.format == format) {
        return Ok(false);
    }
    match index.tag_visual(&model, ask) {
        Ok(Some(_)) => {
            sync_cards(config, &index, None)?;
            Ok(true)
        }
        Ok(None) => {
            backoff(|b| {
                b.unavailable
                    .insert(config.to_path_buf(), Instant::now() + UNAVAILABLE_RETRY);
            });
            Ok(false)
        }
        Err(e) => {
            defer(config, hash);
            Err(e)
        }
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn pulse_models_next(
    window: tauri::WebviewWindow,
    state: State<'_, ShellState>,
) -> Result<Option<Job>, String> {
    require_main(&window)?;
    let config = state.config_dir.clone();
    blocking(move || next(&config)).await
}

#[tauri::command]
pub(crate) async fn pulse_models_save_render(
    window: tauri::WebviewWindow,
    state: State<'_, ShellState>,
    hash: String,
    format: String,
    contact_sheet: String,
    thumbnail: String,
    geometry: Option<RenderGeometry>,
) -> Result<(), String> {
    require_main(&window)?;
    let config = state.config_dir.clone();
    blocking(move || {
        save_render(
            &config,
            &hash,
            &format,
            &contact_sheet,
            &thumbnail,
            geometry,
        )
    })
    .await
}

#[tauri::command]
pub(crate) async fn pulse_models_render_failed(
    window: tauri::WebviewWindow,
    state: State<'_, ShellState>,
    hash: String,
    format: String,
    error: String,
    permanent: bool,
) -> Result<(), String> {
    require_main(&window)?;
    let config = state.config_dir.clone();
    blocking(move || {
        if !enabled(&config) {
            return Ok(());
        }
        let index = open(&config)?;
        let model = index.indexed_model(&hash, &format)?;
        if permanent {
            index.save_render_error(&model, &error)
        } else {
            defer(&config, &hash);
            Ok(())
        }
    })
    .await
}

#[tauri::command]
pub(crate) async fn pulse_models_tag(
    window: tauri::WebviewWindow,
    state: State<'_, ShellState>,
    hash: String,
    format: String,
) -> Result<bool, String> {
    require_main(&window)?;
    let config = state.config_dir.clone();
    blocking(move || {
        let online = || {
            crate::model_client()
                .ok()
                .map(|(client, _)| Box::new(client) as Box<dyn nyx_agent::ModelClient>)
        };
        tag(&config, &hash, &format, &mut |png, prompt| {
            nyx_agent::route::local_vision::tag_model(&config, png, prompt, &online)
        })
    })
    .await
}

pub(crate) mod discovery;

#[cfg(test)]
mod tests;
