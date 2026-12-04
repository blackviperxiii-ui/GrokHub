//! Runs [`grokhub_core::pulse_auto`] against the files it steers: the feed box in
//! the writer state and the source lists under `pulseSources` in `app.json`.
//! No command, no card, no setting: every Pulse check calls [`run`] and the
//! sources and the box keep up with what Pulse has learned.

use std::collections::BTreeMap;
use std::path::Path;

use grokhub_core::app_json;
use grokhub_core::interests::InterestProfile;
use grokhub_core::pulse::FEED_INSTRUCTIONS_CAP;
use grokhub_core::pulse_auto::{self as pa, AutoState, Change, Inputs};
use grokhub_core::pulse_sources::{SourceKind, SourceSettings};
use serde_json::{Map, Value};

const SOURCES_KEY: &str = "pulseSources";

fn settings_in(map: &Map<String, Value>) -> SourceSettings {
    map.get(SOURCES_KEY)
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// One pass: bring the source lists and the feed box up to date with what Pulse
/// has learned. The box is changed on the writer state without queuing a post.
pub fn run(
    config_dir: &Path,
    profile: &InterestProfile,
    source_bias: &BTreeMap<String, i32>,
) -> Result<Change, String> {
    let (topics, skipped) = pa::learned_topics(profile);
    crate::pulse_feed::with_state(config_dir, |writer| {
        let mut outcome = Ok(Change::default());
        app_json::edit(config_dir, |map| {
            outcome = apply(
                config_dir,
                map,
                &writer.prompt,
                &topics,
                &skipped,
                source_bias,
            );
            if let Ok(change) = &outcome {
                if let Some(prompt) = &change.prompt {
                    writer.prompt = prompt.chars().take(FEED_INSTRUCTIONS_CAP).collect();
                }
            }
        })?;
        outcome
    })?
}

fn apply(
    config_dir: &Path,
    map: &mut Map<String, Value>,
    box_text: &str,
    topics: &[(String, u8)],
    skipped: &[String],
    source_bias: &BTreeMap<String, i32>,
) -> Result<Change, String> {
    let mut settings = settings_in(map);
    let mut auto = pa::load(config_dir);
    let before = auto.clone();
    let setup = if auto.seeded {
        String::new()
    } else {
        crate::interests::setup_text(config_dir)
    };
    let change = pa::reconcile(
        &mut settings,
        &mut auto,
        &Inputs {
            setup_text: &setup,
            topics,
            skipped,
            box_text,
            source_bias,
        },
    );
    if auto != before {
        pa::save(config_dir, &auto)?;
    }
    if change.sources_changed() {
        map.insert(
            SOURCES_KEY.into(),
            serde_json::to_value(&settings).map_err(|e| e.to_string())?,
        );
    }
    Ok(change)
}

/// A place Pulse learned from posts the person kept: follow it, and remember
/// that Pulse added it so it can be dropped again like the rest.
pub fn follow_place(config_dir: &Path, kind: SourceKind, entry: &str) -> Result<(), String> {
    let mut outcome = Ok(());
    app_json::edit(config_dir, |map| {
        let mut settings = settings_in(map);
        if !settings.on(kind) {
            return;
        }
        let Ok(added) = settings.add(kind, entry) else {
            return;
        };
        let mut auto: AutoState = pa::load(config_dir);
        auto.note_learned(kind, &added);
        if let Err(e) = pa::save(config_dir, &auto) {
            outcome = Err(e);
            return;
        }
        match serde_json::to_value(&settings) {
            Ok(v) => {
                map.insert(SOURCES_KEY.into(), v);
            }
            Err(e) => outcome = Err(e.to_string()),
        }
    })?;
    outcome
}

#[cfg(test)]
mod tests;
