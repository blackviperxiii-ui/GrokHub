//! Settings → Labs → Plugins: the installed bundles with their trust and
//! on/off state. A bundle installs off and untrusted; trusting covers the
//! commands it lists, and only then can it be turned on. Fetching a
//! marketplace list installs nothing.

use std::path::Path;

use nyx_agent::perm::ConfigGuard;
use nyx_agent::plugins::{self, MarketEntry, PluginInfo};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub name: String,
    pub version: String,
    /// What the bundle brings: skills, hooks, MCP servers, agents.
    pub summary: String,
    /// The manifest's description, shown once under the title.
    pub description: String,
    /// The summary split into labelled lines, without its title and
    /// description.
    pub parts: Vec<Part>,
    pub trusted: bool,
    pub enabled: bool,
    /// Installed through GrokHub, so Remove can delete the copy.
    pub installed: bool,
    /// Git commit the copy was checked out at, or empty.
    pub installed_sha: String,
}

/// One labelled line of a bundle's summary, such as its skills or hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    /// Empty when the line has no known label.
    pub label: String,
    pub text: String,
    /// A refused part, or a reason the bundle can't be trusted.
    pub warn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub ok: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub rows: Vec<Row>,
    pub market_url: String,
    /// What the last action did, or why it failed.
    pub note: String,
    /// Typed outcome from plugin actions; `None` on initial load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ActionResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub author: String,
    pub category: String,
    pub homepage: String,
    pub keywords: Vec<String>,
    pub sha: String,
    pub domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Market {
    pub entries: Vec<Entry>,
    pub page: Page,
    /// The index was really read, so no entries means it is empty.
    pub read: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Act {
    Trust,
    Enable,
    Disable,
    Remove,
}

/// The summary's line prefixes (`nyx_agent::plugins` `summary_of`) and
/// the label each one shows under.
const LABELS: [(&str, &str, bool); 7] = [
    ("skills: ", "Skills", false),
    ("hooks: ", "Hooks", false),
    ("mcp: ", "MCP servers", false),
    ("agents: ", "Agents", false),
    ("commands: ", "Commands", false),
    ("unusable: ", "Can't be trusted", true),
    ("refused: ", "Refused", true),
];

/// Splits a bundle summary into labelled parts. The summary starts with
/// "{name} {version}" and the description (which may hold newlines), so
/// those are stripped as one block rather than line by line. A line with no
/// known label belongs to the part above it. When the header doesn't match,
/// the whole summary comes back as one unlabelled part, so nothing is lost.
fn parts(info: &PluginInfo) -> Vec<Part> {
    let (summary, name, version, description) = (
        info.summary.as_str(),
        info.name.as_str(),
        info.version.as_str(),
        info.description.as_str(),
    );
    let whole = || {
        vec![Part {
            label: String::new(),
            text: summary.to_string(),
            warn: false,
        }]
    };
    let Some(mut rest) = summary.strip_prefix(&format!("{name} {version}")) else {
        return whole();
    };
    if !description.is_empty() {
        match rest.strip_prefix(&format!("\n{description}")) {
            Some(after) => rest = after,
            None => return whole(),
        }
    }
    let rest = match rest.strip_prefix('\n') {
        Some(after) => after,
        None if rest.is_empty() => return Vec::new(),
        None => return whole(),
    };
    let mut out: Vec<Part> = Vec::new();
    for line in rest.lines() {
        let known = LABELS.iter().find_map(|(prefix, label, warn)| {
            line.strip_prefix(prefix).map(|t| (*label, t, *warn))
        });
        match (known, out.last_mut()) {
            (Some((label, text, warn)), _) => {
                // The servers come one by one with their own names; the
                // summary line joins keys and commands too tightly to split.
                let text = if label == "MCP servers" && !info.mcp_servers.is_empty() {
                    info.mcp_servers.join("; ")
                } else {
                    text.to_string()
                };
                out.push(Part {
                    label: label.to_string(),
                    text,
                    warn,
                });
            }
            (None, Some(last)) => {
                last.text.push('\n');
                last.text.push_str(line);
            }
            (None, None) => out.push(Part {
                label: String::new(),
                text: line.to_string(),
                warn: false,
            }),
        }
    }
    out
}

fn row(info: PluginInfo) -> Row {
    Row {
        parts: parts(&info),
        name: info.name,
        version: info.version,
        summary: info.summary,
        description: info.description,
        trusted: info.trusted,
        enabled: info.enabled,
        installed: info.installed,
        installed_sha: info.installed_sha,
    }
}

fn entry(e: MarketEntry) -> Entry {
    Entry {
        name: e.name,
        version: e.version,
        description: e.description,
        source: e.source,
        author: e.author,
        category: e.category,
        homepage: e.homepage,
        keywords: e.keywords,
        sha: e.sha,
        domains: e.domains,
    }
}

fn page(workspace: &Path, result: Option<ActionResult>) -> Page {
    let note = result.as_ref().map(|r| r.note.clone()).unwrap_or_default();
    Page {
        rows: plugins::list_plugins(workspace)
            .into_iter()
            .map(row)
            .collect(),
        market_url: plugins::marketplace_url(),
        note,
        result,
    }
}

pub fn load(config_dir: &Path, workspace: &Path) -> Page {
    let _config = ConfigGuard::set(config_dir);
    page(workspace, None)
}

pub fn act(config_dir: &Path, workspace: &Path, name: &str, act: Act) -> Page {
    let _config = ConfigGuard::set(config_dir);
    let done = match act {
        Act::Trust => plugins::trust_plugin(workspace, name)
            .map(|()| format!("Trusted {name}. It stays off until you turn it on.")),
        Act::Enable => {
            plugins::enable_plugin(workspace, name).map(|()| format!("Turned on {name}."))
        }
        Act::Disable => plugins::disable_plugin(name).map(|()| format!("Turned off {name}.")),
        Act::Remove => plugins::remove_plugin(workspace, name).map(|()| format!("Removed {name}.")),
    };
    let result = match done {
        Ok(note) => ActionResult { ok: true, note },
        Err(note) => ActionResult { ok: false, note },
    };
    page(workspace, Some(result))
}

/// An https, ssh or file URL, or an absolute folder. Nothing from it runs.
pub fn install(config_dir: &Path, workspace: &Path, source: &str, sha: Option<&str>) -> Page {
    let _config = ConfigGuard::set(config_dir);
    let result = match plugins::install_source_at(source.trim(), sha) {
        Ok(info) => ActionResult {
            ok: true,
            note: format!("Installed {}. It stays off until you trust it.", info.name),
        },
        Err(note) => ActionResult { ok: false, note },
    };
    page(workspace, Some(result))
}

/// Saves the index URL and lists its entries. An empty URL clears it.
pub fn fetch_market(config_dir: &Path, workspace: &Path, url: &str) -> Market {
    let _config = ConfigGuard::set(config_dir);
    let url = url.trim();
    let (entries, result, read) = market_outcome(
        plugins::set_marketplace_url(url),
        url,
        plugins::fetch_marketplace,
    );
    Market {
        entries,
        page: page(workspace, Some(result)),
        read,
    }
}

/// What a fetch shows: only an index that was really read counts as read,
/// so the page never calls a cleared, refused or failed one empty.
fn market_outcome(
    saved: Result<(), String>,
    url: &str,
    fetch: impl FnOnce(&str) -> Result<Vec<MarketEntry>, String>,
) -> (Vec<Entry>, ActionResult, bool) {
    match saved {
        Err(note) => (Vec::new(), ActionResult { ok: false, note }, false),
        Ok(()) if url.is_empty() => (
            Vec::new(),
            ActionResult {
                ok: true,
                note: "Catalog address cleared.".to_string(),
            },
            false,
        ),
        Ok(()) => match fetch(url) {
            Ok(list) => {
                let n = list.len();
                let note = if n == 1 {
                    "1 plugin listed. Nothing was installed.".to_string()
                } else {
                    format!("{n} plugins listed. Nothing was installed.")
                };
                (
                    list.into_iter().map(entry).collect(),
                    ActionResult { ok: true, note },
                    true,
                )
            }
            Err(note) => (Vec::new(), ActionResult { ok: false, note }, false),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gh-shell-plugins-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cfg")).unwrap();
        std::fs::create_dir_all(dir.join("ws").join(".git")).unwrap();
        dir
    }

    fn bundle(root: &Path, name: &str) -> PathBuf {
        let src = root.join("src").join(name);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("plugin.json"),
            format!(r#"{{"name":"{name}","version":"1.2.0","description":"Demo bundle"}}"#),
        )
        .unwrap();
        src
    }

    /// A bundle with skills, a hook, an MCP server, an agent and a skills
    /// path that leaves the bundle, which is refused.
    fn rich_bundle(root: &Path, name: &str) -> PathBuf {
        let src = root.join("src").join(name);
        let write = |rel: &str, body: &str| {
            let path = src.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write(
            "plugin.json",
            &serde_json::json!({
                "name": name,
                "version": "1.2.0",
                "description": "Demo bundle",
                "skills": ["skills", "../outside"],
                "hooks": "hooks/hooks.json",
                "mcpServers": ".mcp.json",
                "agents": "agents",
            })
            .to_string(),
        );
        write(
            "skills/ship/SKILL.md",
            "---\nname: ship\ndescription: Ship the change\n---\nShip body.\n",
        );
        write(
            "hooks/hooks.json",
            &serde_json::json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo rich-hook"}]}]}})
                .to_string(),
        );
        write(
            ".mcp.json",
            &serde_json::json!({"mcpServers": {"files": {"command": "plugin-mcp", "args": ["--stdio"]}}})
                .to_string(),
        );
        write(
            "agents/reviewer.md",
            "---\nname: reviewer\ndescription: Reviews patches\n---\nReview the diff.\n",
        );
        src
    }

    fn parts_of(summary: &str, name: &str, version: &str, description: &str) -> Vec<Part> {
        parts(&info(summary, name, version, description, &[]))
    }

    fn info(
        summary: &str,
        name: &str,
        version: &str,
        description: &str,
        mcp_servers: &[&str],
    ) -> PluginInfo {
        PluginInfo {
            name: name.into(),
            version: version.into(),
            description: description.into(),
            enabled: false,
            trusted: false,
            installed: true,
            installed_sha: String::new(),
            summary: summary.into(),
            mcp_servers: mcp_servers.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn part(label: &str, text: &str, warn: bool) -> Part {
        Part {
            label: label.into(),
            text: text.into(),
            warn,
        }
    }

    #[test]
    fn a_rich_bundle_lists_each_part_on_its_own_line_and_flags_the_refused_one() {
        let root = scratch("rich");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        let src = rich_bundle(&root, "rich-demo");
        let page = install(&cfg, &ws, src.to_str().unwrap(), None);
        let r = find(&page, "rich-demo");
        assert_eq!(r.description, "Demo bundle");
        assert_eq!(
            r.parts,
            vec![
                part("Skills", "skills", false),
                part("Hooks", "echo rich-hook", false),
                part("MCP servers", "files: plugin-mcp --stdio", false),
                part("Agents", "reviewer", false),
                part("Refused", "skills: path escapes the bundle", true),
            ],
            "summary was {:?}",
            r.summary
        );

        // A refused part doesn't block the rest of the bundle.
        act(&cfg, &ws, "rich-demo", Act::Trust);
        let page = act(&cfg, &ws, "rich-demo", Act::Enable);
        assert_eq!(page.note, "Turned on rich-demo.");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_description_with_newlines_is_stripped_whole() {
        assert_eq!(
            parts_of(
                "kit 2.0\nLine one\nLine two\nskills: s",
                "kit",
                "2.0",
                "Line one\nLine two"
            ),
            vec![part("Skills", "s", false)]
        );
        assert_eq!(
            parts_of("kit 2.0\nOnly words", "kit", "2.0", "Only words"),
            Vec::new()
        );
    }

    #[test]
    fn an_unlabelled_line_joins_the_part_above_it() {
        assert_eq!(
            parts_of(
                "kit 2.0\nhooks: echo a\nstill a\nagents: r",
                "kit",
                "2.0",
                ""
            ),
            vec![
                part("Hooks", "echo a\nstill a", false),
                part("Agents", "r", false)
            ]
        );
        assert_eq!(
            parts_of("kit 2.0\nunusable: hash mismatch", "kit", "2.0", ""),
            vec![part("Can't be trusted", "hash mismatch", true)]
        );
    }

    #[test]
    fn only_an_index_that_was_read_counts_as_read_even_when_it_is_empty() {
        let unused = |_: &str| -> Result<Vec<MarketEntry>, String> { panic!("no fetch") };
        assert_eq!(
            market_outcome(Ok(()), "https://h/i.json", |_| Ok(Vec::new())),
            (
                Vec::new(),
                ActionResult {
                    ok: true,
                    note: "0 plugins listed. Nothing was installed.".to_string(),
                },
                true
            )
        );
        let one = MarketEntry {
            name: "kit".into(),
            version: "2.0".into(),
            description: "Tidy".into(),
            source: "https://h/kit.zip".into(),
            ..MarketEntry::default()
        };
        let (entries, result, read) = market_outcome(Ok(()), "https://h/i.json", move |url| {
            assert_eq!(url, "https://h/i.json");
            Ok(vec![one])
        });
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["kit"]
        );
        assert_eq!(
            (&result, read),
            (
                &ActionResult {
                    ok: true,
                    note: "1 plugin listed. Nothing was installed.".to_string(),
                },
                true
            )
        );
        assert_eq!(
            market_outcome(Ok(()), "https://h/i.json", |_| Err(
                "index not reachable".into()
            )),
            (
                Vec::new(),
                ActionResult {
                    ok: false,
                    note: "index not reachable".to_string(),
                },
                false
            )
        );
        assert_eq!(
            market_outcome(Err("refused".into()), "http://h", unused),
            (
                Vec::new(),
                ActionResult {
                    ok: false,
                    note: "refused".to_string(),
                },
                false
            )
        );
        assert_eq!(
            market_outcome(Ok(()), "", unused),
            (
                Vec::new(),
                ActionResult {
                    ok: true,
                    note: "Catalog address cleared.".to_string(),
                },
                false
            )
        );
    }

    #[test]
    fn the_mcp_part_lists_each_server_as_the_bundle_names_it() {
        let summary = "kit 2.0\nmcp: plugin__kit__files: sh -c start; plugin__kit__helper; plugin__kit__web: https://h/plugin__kit__x";
        assert_eq!(
            parts(&info(
                summary,
                "kit",
                "2.0",
                "",
                &[
                    "files: sh -c start; plugin__kit__helper",
                    "web: https://h/plugin__kit__x"
                ]
            )),
            vec![part(
                "MCP servers",
                "files: sh -c start; plugin__kit__helper; web: https://h/plugin__kit__x",
                false
            )]
        );
        // With no server list, the line shows as the summary has it.
        assert_eq!(
            parts_of(summary, "kit", "2.0", ""),
            vec![part(
                "MCP servers",
                &summary["kit 2.0\nmcp: ".len()..],
                false
            )]
        );
    }

    #[test]
    fn a_summary_in_another_shape_comes_back_whole() {
        assert_eq!(
            parts_of("x 9\nfoo", "y", "9", ""),
            vec![part("", "x 9\nfoo", false)]
        );
        assert_eq!(
            parts_of("y 9\nother words\nskills: s", "y", "9", "Demo"),
            vec![part("", "y 9\nother words\nskills: s", false)]
        );
    }

    fn find<'a>(page: &'a Page, name: &str) -> &'a Row {
        page.rows
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("{name} not in {:?}", page.rows))
    }

    #[test]
    fn a_bundle_installs_off_then_trusts_enables_disables_and_removes() {
        let root = scratch("flow");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        let src = bundle(&root, "shell-demo");

        let page = install(&cfg, &ws, src.to_str().unwrap(), None);
        assert_eq!(
            page.result,
            Some(ActionResult {
                ok: true,
                note: "Installed shell-demo. It stays off until you trust it.".to_string(),
            })
        );
        assert_eq!(
            page.note,
            "Installed shell-demo. It stays off until you trust it."
        );
        let r = find(&page, "shell-demo");
        assert_eq!(r.version, "1.2.0");
        assert_eq!((r.trusted, r.enabled, r.installed), (false, false, true));
        assert!(
            cfg.join("plugins").exists(),
            "the copy lives in this config folder"
        );

        let page = act(&cfg, &ws, "shell-demo", Act::Trust);
        assert_eq!(
            page.result,
            Some(ActionResult {
                ok: true,
                note: "Trusted shell-demo. It stays off until you turn it on.".to_string(),
            })
        );
        let r = find(&page, "shell-demo");
        assert_eq!((r.trusted, r.enabled), (true, false));

        let page = act(&cfg, &ws, "shell-demo", Act::Enable);
        assert_eq!(
            page.result,
            Some(ActionResult {
                ok: true,
                note: "Turned on shell-demo.".to_string(),
            })
        );
        assert!(find(&page, "shell-demo").enabled);

        let page = act(&cfg, &ws, "shell-demo", Act::Disable);
        assert_eq!(
            page.result,
            Some(ActionResult {
                ok: true,
                note: "Turned off shell-demo.".to_string(),
            })
        );
        assert!(!find(&page, "shell-demo").enabled);

        let page = act(&cfg, &ws, "shell-demo", Act::Remove);
        assert_eq!(
            page.result,
            Some(ActionResult {
                ok: true,
                note: "Removed shell-demo.".to_string(),
            })
        );
        assert!(page.rows.iter().all(|r| r.name != "shell-demo"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enabling_an_untrusted_bundle_says_why_and_stays_off() {
        let root = scratch("untrusted");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        let src = bundle(&root, "shell-raw");
        install(&cfg, &ws, src.to_str().unwrap(), None);

        let page = act(&cfg, &ws, "shell-raw", Act::Enable);
        assert_eq!(
            page.result,
            Some(ActionResult {
                ok: false,
                note: "trust shell-raw 1.2.0 before enabling".to_string(),
            })
        );
        assert_eq!(page.note, "trust shell-raw 1.2.0 before enabling");
        assert!(!find(&page, "shell-raw").enabled);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_source_or_url_installs_and_fetches_nothing() {
        let root = scratch("empty");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        let page = install(&cfg, &ws, "  ", None);
        assert_eq!(
            page.result,
            Some(ActionResult {
                ok: false,
                note: "marketplace entry is not an https, ssh, or file URL, or an absolute path"
                    .to_string(),
            })
        );
        assert!(!cfg.join("plugins").exists());

        let market = fetch_market(&cfg, &ws, "");
        assert_eq!(
            market.page.result,
            Some(ActionResult {
                ok: true,
                note: "Catalog address cleared.".to_string(),
            })
        );
        assert_eq!(market.page.note, "Catalog address cleared.");
        assert_eq!(market.entries, Vec::new());
        assert_eq!(market.page.market_url, "");
        assert!(!market.read);
        // A refused URL reads nothing.
        let refused = fetch_market(&cfg, &ws, "http://example.com/index.json");
        assert!(!refused.read);
        assert_eq!(refused.page.result.as_ref().map(|r| r.ok), Some(false));
        assert_eq!(refused.entries, Vec::new());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_json_is_camel_case_and_acts_read_plain_words() {
        let page = Page {
            rows: vec![Row {
                name: "a".into(),
                version: "1".into(),
                summary: "a 1".into(),
                description: String::new(),
                parts: vec![Part {
                    label: "Skills".into(),
                    text: "s".into(),
                    warn: false,
                }],
                trusted: true,
                enabled: false,
                installed: true,
                installed_sha: String::new(),
            }],
            market_url: "https://example.com/index.json".into(),
            note: String::new(),
            result: None,
        };
        assert_eq!(
            serde_json::to_value(&page).unwrap(),
            serde_json::json!({
                "rows": [{"name": "a", "version": "1", "summary": "a 1", "description": "", "parts": [{"label": "Skills", "text": "s", "warn": false}], "trusted": true, "enabled": false, "installed": true, "installedSha": ""}],
                "marketUrl": "https://example.com/index.json",
                "note": "",
            })
        );
        let acts: Vec<Act> =
            serde_json::from_str(r#"["trust","enable","disable","remove"]"#).unwrap();
        assert_eq!(
            acts,
            vec![Act::Trust, Act::Enable, Act::Disable, Act::Remove]
        );
    }
}
