//! Keep an on-device chat's system prefix byte-identical across turns, so
//! llama.cpp's prompt cache (`--cache-reuse 256`) rereads only what is new.
//! Whatever changes per turn rides in the `<turn-context>` block, which the
//! llama prompt path sends after the history.

use crate::client::{ContentPart, InputItem};
use crate::route::local_image::{ASKED, CAN_DRAW, NO_KIT};
use crate::slim_profile::ModelSizeProfile;

const OPEN: &str = "\n\n<turn-context>\n";
const CLOSE: &str = "\n</turn-context>";

/// A system prompt split into its stable prefix and its per-turn context.
/// Text appended after the context block belongs to the prefix.
pub(crate) fn split(system: &str) -> (String, String) {
    let Some(at) = system.find(OPEN) else {
        return (system.trim_end().to_string(), String::new());
    };
    let body = &system[at + OPEN.len()..];
    let Some(end) = body.rfind(CLOSE) else {
        return (system.trim_end().to_string(), String::new());
    };
    let mut prefix = system[..at].trim_end().to_string();
    let after = body[end + CLOSE.len()..].trim();
    if !after.is_empty() {
        push(&mut prefix, after);
    }
    (prefix, body[..end].to_string())
}

/// [`split`] for a prompt that has a turn context, leaving an unchanged
/// prefix exactly as written.
pub(crate) fn parts(system: &str) -> Option<(String, String)> {
    let (head, body) = system.split_once(OPEN)?;
    let end = body.rfind(CLOSE)?;
    if body[end + CLOSE.len()..].is_empty() {
        return Some((head.to_string(), body[..end].to_string()));
    }
    Some(split(system))
}

pub(crate) fn join(prefix: &str, context: &str) -> String {
    let context = context.trim_matches('\n');
    if context.trim().is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}{OPEN}{context}{CLOSE}")
    }
}

fn push(text: &mut String, part: &str) {
    let part = part.trim();
    if part.is_empty() {
        return;
    }
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(part);
}

/// Keep the closing safety instruction last in the context.
fn add_context(context: &mut String, part: &str) {
    let closer = nyx_core::talk::VOLATILE_SAFETY_CLOSER.trim();
    let current = context.trim_end();
    if !closer.is_empty()
        && let Some(head) = current.strip_suffix(closer)
    {
        let mut out = head.trim_end().to_string();
        push(&mut out, part);
        push(&mut out, closer);
        *context = out;
        return;
    }
    push(context, part);
}

/// Name the model in the prefix and the call's effort in the turn context.
pub(crate) fn stamp(
    input: &mut Vec<InputItem>,
    model: &str,
    name: Option<&str>,
    effort: Option<&str>,
) {
    let context = super::system_mut(input).map(|text| {
        let (prefix, context) = split(text);
        *text = prefix;
        context
    });
    crate::route::identity::stamp(input, model, name, None);
    let mut context = context.unwrap_or_default();
    if let Some(e) = effort.map(str::trim).filter(|e| !e.is_empty()) {
        let label = match e {
            "none" => "off".to_string(),
            other => nyx_core::effort_label(other).to_string(),
        };
        add_context(
            &mut context,
            &format!("[Effort] This reply's reasoning effort: {label}. Say so if asked."),
        );
    }
    if let Some(text) = super::system_mut(input) {
        *text = join(text, &context);
    }
}

/// Settle the picture lines into their places and put the context last.
pub(crate) fn settle(input: &mut [InputItem]) {
    let Some(text) = super::system_mut(input) else {
        return;
    };
    if !text.contains(OPEN) && !text.contains(ASKED) && !text.contains(NO_KIT) {
        return;
    }
    let (mut prefix, mut context) = split(text);
    let both = format!("{CAN_DRAW} {ASKED}");
    if prefix.contains(&both) {
        prefix = prefix.replacen(&both, CAN_DRAW, 1);
        add_context(&mut context, &format!("[Pictures] {ASKED}"));
    }
    if prefix.contains(NO_KIT) {
        prefix = prefix
            .replacen(&format!("\n\n{NO_KIT}"), "", 1)
            .replacen(NO_KIT, "", 1)
            .trim_end()
            .to_string();
        add_context(&mut context, NO_KIT);
    }
    *text = join(&prefix, &context);
}

/// Move the window fit's trim note into the turn context.
pub(crate) fn settle_fit(input: &mut [InputItem]) {
    let note = crate::route::local_fit::TRIMMED_NOTE;
    let Some(text) = super::system_mut(input) else {
        return;
    };
    if let Some(head) = text.strip_suffix(note).and_then(|h| h.strip_suffix("\n\n")) {
        let (prefix, mut context) = split(head);
        add_context(&mut context, note);
        *text = join(&prefix, &context);
    }
}

/// The slim prefix one conversation settled on.
#[derive(Debug, Clone)]
pub(crate) struct Pinned {
    source: String,
    stable: String,
    map: String,
    profile: ModelSizeProfile,
    examples: String,
    /// Per-turn text the first pass added, kept for a rebuild.
    extra: String,
}

impl Pinned {
    fn prefix(&self) -> String {
        let mut out = self.stable.trim_end().to_string();
        push(&mut out, &self.map);
        out.trim_end().to_string()
    }
}

/// Paragraphs of `now` that `stable` lacks.
fn extras(stable: &str, now: &str) -> String {
    let unwrap = |s: &str| {
        s.lines()
            .filter(|l| {
                !matches!(
                    l.trim(),
                    "<code_skills>" | "</code_skills>" | "<agents>" | "</agents>"
                ) && !l.starts_with("[Unmatched AGENTS/CLAUDE sections deferred")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let have = unwrap(stable);
    let have: std::collections::HashSet<&str> = have.split("\n\n").map(str::trim).collect();
    unwrap(now)
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty() && !have.contains(p) && !stable.contains(p))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn slimmed(
    source: &str,
    ask: &str,
    profile: ModelSizeProfile,
    examples: &str,
) -> (String, crate::slim_profile::SlimReport) {
    let mut one = [InputItem::Message {
        role: "system".into(),
        content: vec![ContentPart::InputText(source.to_string())],
    }];
    let report = crate::slim_profile::apply_profile(&mut one, ask, profile, examples);
    let now = super::system_mut(&mut one)
        .map(std::mem::take)
        .unwrap_or_default();
    (now, report)
}

/// Apply the slim local profile, keeping the first turn's result as the
/// stable prefix while the prompt it came from and the profile stay the
/// same. `examples` is asked once per prefix.
pub(crate) fn slim(
    id: &str,
    input: &mut [InputItem],
    ask: &str,
    profile: ModelSizeProfile,
    examples: &dyn Fn() -> String,
) -> crate::slim_profile::SlimReport {
    let make = || {
        if profile == ModelSizeProfile::Small {
            examples()
        } else {
            String::new()
        }
    };
    let Some(text) = super::system_mut(input).filter(|_| !id.is_empty()) else {
        return crate::slim_profile::apply_profile(input, ask, profile, &make());
    };
    let (mut source, mut context) = split(text);
    let mut pinned = super::session(id).and_then(|s| s.prefix);
    let mut map = String::new();
    let mut again = false;
    if let Some(p) = pinned.take_if(|p| p.prefix() == source) {
        if p.profile == profile {
            *text = join(&source, &context);
            return crate::slim_profile::SlimReport::default();
        }
        // The model that answers reads another profile than the one this
        // prompt was prepared for.
        if !p.extra.is_empty() {
            context = context
                .replacen(&p.extra, "", 1)
                .replace("\n\n\n\n", "\n\n");
        }
        source = p.source;
        map = p.map;
        again = true;
    }
    let pinned = pinned.filter(|p| p.source == source && p.profile == profile);
    let shown = match &pinned {
        Some(p) => p.examples.clone(),
        None => make(),
    };
    let (now, report) = slimmed(&source, ask, profile, &shown);
    let stable = match pinned {
        Some(p) => {
            let extra = extras(&p.stable, &now);
            if !extra.is_empty() {
                add_context(&mut context, &extra);
            }
            super::with_session(id, |s| {
                if let Some(p) = s.prefix.as_mut() {
                    p.extra = extra;
                }
            });
            p.stable
        }
        None => {
            let p = Pinned {
                source,
                stable: now,
                map,
                profile,
                examples: shown,
                extra: String::new(),
            };
            let stable = if again { p.prefix() } else { p.stable.clone() };
            super::with_session(id, |s| s.prefix = Some(p));
            stable
        }
    };
    *text = join(&stable, &context);
    report
}

/// Append the repository map this conversation was first given.
pub(crate) fn repo_map(
    id: &str,
    input: &mut [InputItem],
    workspace: &std::path::Path,
    ask: &str,
    budget: usize,
) {
    let Some(text) = super::system_mut(input).filter(|_| !id.is_empty()) else {
        crate::tools::coding::apply_repo_map(input, workspace, ask, budget);
        return;
    };
    if text.contains("<repo_map ") {
        return;
    }
    let (mut prefix, context) = split(text);
    let held = super::session(id)
        .and_then(|s| s.repo_map)
        .filter(|(w, _)| w == workspace)
        .map(|(_, m)| m);
    let map = match held {
        Some(m) => m,
        None => {
            let mut one = [InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(String::new())],
            }];
            crate::tools::coding::apply_repo_map(&mut one, workspace, ask, budget);
            let map = super::system_mut(&mut one)
                .map(std::mem::take)
                .unwrap_or_default();
            if map.is_empty() {
                return;
            }
            super::with_session(id, |s| {
                s.repo_map = Some((workspace.to_path_buf(), map.clone()))
            });
            map
        }
    };
    super::with_session(id, |s| {
        if let Some(p) = s.prefix.as_mut().filter(|p| p.stable.trim_end() == prefix) {
            p.map = map.clone();
        }
    });
    push(&mut prefix, &map);
    *text = join(&prefix, &context);
}
