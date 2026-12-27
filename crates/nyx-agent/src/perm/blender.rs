//! Which rules reach a Blender call. A model file it opens is read, so Read
//! rules hold it. A script can run commands and edit files, so Bash and Edit
//! rules hold what it says too.

use std::path::Path;

use super::{Action, Policy, Tool};
use crate::tools::blender::{script_text, INSPECT, PREVIEW, RUN_SCRIPT};

pub(super) fn is_governed(name: &str) -> bool {
    matches!(name, INSPECT | PREVIEW | RUN_SCRIPT)
}

/// Whether a deny or ask rule reaches the call.
pub(super) fn rule_hit(
    policy: &Policy,
    action: Action,
    name: &str,
    arguments: &str,
    workspace: &Path,
) -> bool {
    let args: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    let file = Some(crate::tools::str_field(&args, "file")).filter(|file| !file.is_empty());
    let paths_hit =
        |kind, paths: &[String]| super::rule_hit_paths(policy, action, kind, workspace, paths);
    // With no file, only a rule about every read reaches it.
    if paths_hit(Tool::Read, file.as_slice()) {
        return true;
    }
    if name != RUN_SCRIPT {
        return false;
    }
    let said = said(&script_text(arguments).unwrap_or_default());
    super::rule_hit(policy, action, Tool::Bash, &said)
        || paths_hit(Tool::Edit, &said)
        || paths_hit(Tool::Read, &said)
}

/// What a script says that a rule may name: the script, each line, each
/// quoted text (a command, or a path with spaces), each list of quoted texts
/// as the command it spells (`['git', 'push']`) and each word.
fn said(script: &str) -> Vec<String> {
    let mut parts: Vec<String> = std::iter::once(script)
        .chain(script.lines())
        .chain(script.split(['"', '\'']))
        .chain(crate::harness::script_words(script))
        .map(str::to_string)
        .chain(spelled_lists(script))
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    parts.sort();
    parts.dedup();
    parts
}

/// Quoted texts with only commas between them, joined with spaces: the whole
/// list, and what is left of it from each later text on.
fn spelled_lists(script: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut list: Vec<&str> = Vec::new();
    let mut rest = script;
    while let Some(open) = rest.find(['"', '\'']) {
        let between = rest[..open].trim();
        if between != "," {
            list.clear();
        }
        let quote = &rest[open..=open];
        let inside = &rest[open + 1..];
        let Some(close) = inside.find(quote) else {
            break;
        };
        list.push(&inside[..close]);
        rest = &inside[close + 1..];
        // Ends here unless another text follows; each longer one is kept too.
        found.extend((0..list.len().saturating_sub(1)).map(|from| list[from..].join(" ")));
    }
    found
}
