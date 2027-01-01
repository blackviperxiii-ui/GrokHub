//! The AI's hands on the Slicer tab: read the live setup, put settings in with
//! a reason for each, and undo them. The rules live in
//! [`nyx_core::print3d::session`]; what the person set stays theirs.

use nyx_core::print3d::profiles::{settings_catalog, SettingKey};
use nyx_core::print3d::safety::Rule;
use nyx_core::print3d::session::{self, RevertTo, TuneRequest};
use serde::Deserialize;
use serde_json::{json, Value};

use super::prepare::resolve_model;
use super::schema;
use crate::tools::{ToolCtx, ToolOutput};

pub const TUNE: &str = "print3d_tune";

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Ask {
    /// The whole setup as it stands.
    Read {},
    /// Every setting with the values it takes.
    Settings {},
    Apply {
        #[serde(default)]
        goal: Option<session::Goal>,
        #[serde(default)]
        settings: Vec<session::TuneSetting>,
        #[serde(default)]
        change_pinned: Vec<SettingKey>,
    },
    /// Without `keys`, everything.
    Revert {
        #[serde(default)]
        keys: Option<Vec<SettingKey>>,
        #[serde(default)]
        to: RevertTo,
        #[serde(default)]
        change_pinned: Vec<SettingKey>,
    },
    /// Make the change a warning suggests.
    Fix {
        rule: Rule,
        #[serde(default)]
        change_pinned: Vec<SettingKey>,
    },
}

fn answer(ctx: &ToolCtx<'_>, args: &Value) -> Result<Value, String> {
    let ask: Ask = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    let changes = !matches!(ask, Ask::Read {} | Ask::Settings {});
    if changes
        && ctx
            .session
            .is_some_and(crate::tools::registry::session_is_readonly)
    {
        return Err(crate::gate::readonly_refusal(TUNE));
    }
    let config = crate::perm::app_config_dir();
    let find = |name: &str| resolve_model(&config, name).map(|(_, path)| path);
    match ask {
        Ask::Settings {} => Ok(settings_catalog()),
        Ask::Read {} => {
            let state = session::measure(&config, &find)?;
            serde_json::to_value(state).map_err(|e| e.to_string())
        }
        Ask::Apply {
            goal,
            settings,
            change_pinned,
        } => {
            session::measure(&config, &find)?;
            if (ctx.stop)() {
                return Err("Stopped. Nothing was changed.".into());
            }
            let (filtered, guard_notes) = if settings.is_empty() {
                (settings, Vec::new())
            } else {
                let review_ctx = session::with(&config, |s, reg| {
                    s.build_ai_review_context(reg, goal.unwrap_or_default(), None)
                })
                .ok()
                .map(|(c, _)| c);
                if let Some(rc) = review_ctx {
                    let guard_ctx = nyx_core::print3d::ai_review::GuardContext {
                        engine: rc.engine,
                        capabilities: &rc.capabilities,
                        preset: &rc.preset,
                        rules_effective: &rc.rules_effective,
                        user_locked: &rc.user_locked,
                        pinned: &rc.pinned,
                        filament_facts: &rc.filament_facts,
                        has_measured_pa: rc.has_measured_pa,
                        analysis: rc.analysis.as_ref(),
                        model_source: "chat",
                    };
                    nyx_core::print3d::ai_review::filter_chat_settings(
                        &settings,
                        &change_pinned,
                        &guard_ctx,
                    )
                } else {
                    (settings, Vec::new())
                }
            };
            let request = TuneRequest {
                goal,
                settings: filtered,
                change_pinned,
            };
            let (mut reply, state) = session::tune(&config, request)?;
            reply.adjusted.extend(guard_notes);
            let mut out = serde_json::to_value(reply).map_err(|e| e.to_string())?;
            out["revision"] = json!(state.revision);
            Ok(out)
        }
        Ask::Revert {
            keys,
            to,
            change_pinned,
        } => {
            let (kept, state) = session::with(&config, |session, _| {
                Ok(session.revert_own(keys.as_deref(), to, &change_pinned))
            })?;
            let shown = |key: &SettingKey| keys.as_ref().is_none_or(|keys| keys.contains(key));
            let settings: Vec<_> = state.settings.iter().filter(|s| shown(&s.key)).collect();
            Ok(json!({
                "revision": state.revision,
                "keptUser": kept,
                "settings": settings,
                "warnings": state.warnings,
            }))
        }
        Ask::Fix {
            rule,
            change_pinned,
        } => {
            let (_, state) = session::with(&config, |session, registry| {
                session.fix_own(registry, rule, &change_pinned)
            })?;
            Ok(json!({"revision": state.revision, "warnings": state.warnings}))
        }
    }
}

pub fn run(ctx: &ToolCtx<'_>, args: &Value) -> ToolOutput {
    match answer(ctx, args) {
        // Model names and vendor presets come from files the person imported.
        Ok(value) => ToolOutput::ok(crate::tools::fence::fence_workspace(&format!(
            "Tier 1: {value}"
        ))),
        Err(why) => ToolOutput::err(why),
    }
}

pub fn tune_schema() -> Value {
    let key_enum: Vec<String> = nyx_core::print3d::profiles::SETTINGS
        .iter()
        .map(|s| s.key.name())
        .collect();
    schema(
        TUNE,
        "Tier 1. Read and change the live settings on the Print Lab Slicer tab. The person sees every change at once, with your reason next to it, and can undo it. What the person set by hand (source \"user\") stays; name it in change_pinned only when they asked you to change that setting. Unsafe values are corrected and reported in adjusted. This never slices, uploads or prints.",
        json!({
            "action": {"type": "string", "enum": ["read", "settings", "apply", "revert", "fix"], "description": "read: the model, its measured shape, printer, filaments, slots, every setting with its source, and warnings. settings: every setting key with the values it takes. apply: put settings in. revert: undo. fix: make the change a warning suggests."},
            "goal": {"type": "string", "enum": ["balanced", "quality", "speed", "strength", "articulated"], "description": "apply: work out a whole profile for this from the model's shape, filaments and printer. It replaces your earlier values; settings listed below go on top."},
            "settings": {"type": "array", "items": {"type": "object", "properties": {
                "key": {"type": "string", "enum": key_enum},
                "value": {"description": "A number, true or false, or an option's id. colorChanges takes a list of heights from the bed up, such as [{\"z\": 5, \"filament\": 2}, {\"z\": 10, \"filament\": 3}]: filament 1 prints below the first height, and four color bands are three changes. A filament number the job doesn't have yet is added on the Slicer tab as another roll of the last one, and matched to a loaded slot. Read again afterwards to see each filament's slot and color."},
                "why": {"type": "string", "description": "One plain sentence for the person: what it does for this print."}
            }, "required": ["key", "value", "why"]}, "description": "apply: single settings, such as walls or infill."},
            "change_pinned": {"type": "array", "items": {"type": "string", "enum": key_enum}, "description": "Settings the person set and has now asked you to change or undo."},
            "keys": {"type": "array", "items": {"type": "string", "enum": key_enum}, "description": "revert: only these settings. Without it, all of yours."},
            "to": {"type": "string", "enum": ["ai", "preset"], "description": "revert: ai (default) uncovers your value under a pinned one, preset drops yours."},
            "rule": {"type": "string", "description": "fix: the warning's rule."}
        }),
        &["action"],
    )
}

#[cfg(test)]
#[path = "print3d_tune_tests.rs"]
mod tests;
