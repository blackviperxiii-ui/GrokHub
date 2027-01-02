//! Named helpers a repository defines in `.nyxagent/agents/*.md` and
//! `.claude/agents/*.md`: front matter with `name`, `description` and
//! optional `tools`, `isolation` and `maxTurns`, then the instructions.

use std::path::{Path, PathBuf};

/// Where a repository keeps its agents. The first folder wins a shared name.
const FOLDERS: [&str; 2] = [".nyxagent/agents", ".claude/agents"];
/// Names the built-in helpers answer to.
const BUILT_IN: [&str; 4] = ["general", "general-purpose", "explore", "review"];
const AGENTS_MAX: usize = 32;
const FILE_MAX: u64 = 256 * 1024;
const BODY_CHARS: usize = 12_000;
const ABOUT_CHARS: usize = 240;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoAgent {
    pub name: String,
    pub description: String,
    /// The instructions, as the file has them.
    pub body: String,
    /// The tools it may use, by this harness's names. Empty: all of them.
    pub tools: Vec<String>,
    pub worktree: bool,
    pub max_turns: Option<u32>,
}

impl RepoAgent {
    /// Whether its tools only read and search.
    pub fn read_only(&self) -> bool {
        let reads = |tool: &String| crate::subagent_policy::EXPLORE_TOOLS.contains(&tool.as_str());
        self.tools.iter().any(reads)
            && self
                .tools
                .iter()
                .all(|tool| reads(tool) || matches!(tool.as_str(), "todo_write" | "skill"))
    }

    /// What its helper's system text gains.
    pub fn persona(&self) -> String {
        format!(
            "You are this project's `{}` agent. Its instructions:\n{}",
            self.name, self.body
        )
    }
}

/// The agents `workspace` defines, by name.
pub(crate) fn load(workspace: &Path) -> Vec<RepoAgent> {
    if workspace.as_os_str().is_empty() {
        return Vec::new();
    }
    let Ok(root) = workspace.canonicalize() else {
        return Vec::new();
    };
    // The home folder's own `.claude` and `.nyxagent` belong to no project.
    let home = nyx_core::user_home().and_then(|home| home.canonicalize().ok());
    if home.as_ref() == Some(&root) {
        return Vec::new();
    }
    let mut agents: Vec<RepoAgent> = Vec::new();
    for folder in FOLDERS {
        let mut files = Vec::new();
        collect(&workspace.join(folder), 2, &mut files);
        files.sort();
        for file in files {
            let Some(agent) = read(&root, &file) else {
                continue;
            };
            if !agents.iter().any(|a| same(&a.name, &agent.name)) {
                agents.push(agent);
            }
        }
    }
    agents.sort_by(|a, b| a.name.cmp(&b.name));
    agents.truncate(AGENTS_MAX);
    agents
}

/// The agent `name` names in `workspace`.
pub(crate) fn find(workspace: &Path, name: &str) -> Option<RepoAgent> {
    let name = name.trim();
    if !valid(name) {
        return None;
    }
    load(workspace).into_iter().find(|a| same(&a.name, name))
}

/// The list a project chat's prompt carries, so the lead can start them.
pub(crate) fn prompt_block(workspace: &Path) -> String {
    let agents = load(workspace);
    if agents.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "<repo-agents>\nHelpers this project defines. Start one with spawn_subagent and its \
         name as type; it gets its own instructions.\n",
    );
    for agent in agents {
        if agent.description.is_empty() {
            out.push_str(&format!("- {}\n", agent.name));
        } else {
            out.push_str(&format!("- {}: {}\n", agent.name, agent.description));
        }
    }
    out.push_str("</repo-agents>");
    out
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !BUILT_IN.iter().any(|b| same(b, name))
}

fn collect(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten().take(200) {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                collect(&path, depth - 1, out);
            }
        } else if path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
}

fn read(root: &Path, file: &Path) -> Option<RepoAgent> {
    // A link out of the project is not the project's agent.
    let real = file.canonicalize().ok()?;
    if !real.starts_with(root) || std::fs::metadata(&real).ok()?.len() > FILE_MAX {
        return None;
    }
    let text = std::fs::read_to_string(&real).ok()?;
    parse(&text, file.file_stem()?.to_str()?)
}

fn parse(text: &str, stem: &str) -> Option<RepoAgent> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (front, body) = match text.trim_start().strip_prefix("---\n") {
        Some(rest) => {
            let (front, body) = rest.split_once("\n---")?;
            let body = body.split_once('\n').map_or("", |(_, body)| body);
            (fields(front), body.trim())
        }
        None if stem.eq_ignore_ascii_case("readme") => return None,
        None => (Vec::new(), text.trim()),
    };
    let get = |key: &str| {
        front
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    let name = match get("name") {
        "" => stem,
        name => name,
    };
    if !valid(name) || body.is_empty() {
        return None;
    }
    let about = get("description").replace("\\n", " ");
    let about = about.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut description = crate::skills::clip_chars(&about, ABOUT_CHARS);
    if description.len() < about.len() {
        description.push('…');
    }
    let turns = [get("maxTurns"), get("max_turns")]
        .into_iter()
        .find_map(|v| v.parse::<u32>().ok())
        .filter(|n| *n > 0);
    Some(RepoAgent {
        name: name.to_string(),
        description: description.replace("</repo-agents>", ""),
        body: crate::skills::clip_chars(body, BODY_CHARS),
        tools: tools(get("tools")),
        worktree: get("isolation").eq_ignore_ascii_case("worktree"),
        max_turns: turns,
    })
}

fn unquote(value: &str) -> &str {
    value.trim().trim_matches(['"', '\'']).trim()
}

/// The top-level keys of a front matter block. A list or a folded value
/// comes back on one line, list items joined by commas.
fn fields(front: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in front.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let item = trimmed.strip_prefix("- ");
        if item.is_some() || line.starts_with([' ', '\t']) {
            if let Some((_, value)) = out.last_mut() {
                let (sep, part) = match item {
                    Some(item) => (", ", unquote(item)),
                    None => (" ", trimmed),
                };
                if !value.is_empty() {
                    value.push_str(sep);
                }
                value.push_str(part);
            }
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let value = match value.trim() {
            ">" | "|" | ">-" | "|-" | ">+" | "|+" => "",
            value => unquote(value),
        };
        out.push((key.trim().to_string(), value.to_string()));
    }
    out
}

/// The `tools` value as this harness's tool names. A name it doesn't know
/// is left out, so a list of only such names gives no limit.
fn tools(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // `Bash(git add:*, git log:*)` names Bash.
    let mut depth = 0i32;
    let plain: String = value
        .trim_matches(['[', ']'])
        .chars()
        .filter(|c| match c {
            '(' => {
                depth += 1;
                false
            }
            ')' => {
                depth = (depth - 1).max(0);
                false
            }
            _ => depth == 0,
        })
        .collect();
    for raw in plain
        .split([',', ' '])
        .map(unquote)
        .filter(|t| !t.is_empty())
    {
        let lower = raw.to_lowercase();
        let names: &[&str] = match lower.as_str() {
            "*" | "all" => return Vec::new(),
            "read" => &["read_file"],
            "grep" => &["grep"],
            "glob" | "ls" | "listdir" => &["glob", "list_dir"],
            "edit" | "multiedit" | "notebookedit" => {
                &["search_replace", "multi_edit", "apply_patch"]
            }
            "write" => &["write"],
            "bash" | "powershell" | "shell" => &["run_terminal_command"],
            "bashoutput" | "taskoutput" => &["get_command_or_subagent_output"],
            "killshell" | "killbash" | "taskstop" => &["kill_command_or_subagent"],
            "webfetch" => &["web_fetch"],
            "websearch" => &["web_search"],
            "todowrite" | "taskcreate" | "taskupdate" => &["todo_write"],
            "task" | "agent" => &["spawn_subagent", "get_command_or_subagent_output"],
            "lsp" => &["lsp"],
            "skill" => &["skill"],
            other if other.starts_with("mcp__") => &["use_tool"],
            other if crate::gate::is_known(other) => &[other],
            _ => &[],
        };
        for name in names {
            if !out.iter().any(|t| t == name) {
                out.push((*name).to_string());
            }
        }
    }
    out
}
