//! The live eval's tasks: small original repositories in Rust, TypeScript,
//! Python and Go, each graded by tests the model never sees.
//!
//! One task is one text file in `fixtures/repo_coding/tasks/`: `key: value`
//! lines, then sections that open with `=== <section> <path>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{fixtures_dir, git, init_repo, put, Scratch};

const GRADE_LIMIT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lang {
    Rust,
    TypeScript,
    Python,
    #[default]
    Go,
}

impl Lang {
    pub const ALL: [Lang; 4] = [Lang::Rust, Lang::TypeScript, Lang::Python, Lang::Go];

    pub fn label(self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::TypeScript => "typescript",
            Lang::Python => "python",
            Lang::Go => "go",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.label() == raw)
    }

    fn program(self) -> &'static str {
        match self {
            Lang::Rust => "cargo",
            Lang::TypeScript => "node",
            Lang::Python if cfg!(windows) => "python",
            Lang::Python => "python3",
            Lang::Go => "go",
        }
    }

    /// Why this machine can't run the language's tasks.
    pub fn missing(self) -> Option<String> {
        let probe = match self {
            // Runs TypeScript as it is, which needs Node 22.18 or later.
            Lang::TypeScript => vec!["-e", "process.exit(process.features.typescript ? 0 : 1)"],
            Lang::Go => vec!["version"],
            _ => vec!["--version"],
        };
        let mut cmd = nyx_core::proc_util::command(self.program());
        cmd.args(probe);
        let ok = nyx_core::proc_util::capture_within(&mut cmd, Duration::from_secs(30), 1 << 16)
            .is_some_and(|o| o.success);
        (!ok).then(|| match self {
            Lang::TypeScript => "needs Node 22.18 or later".to_string(),
            _ => format!("needs {} on PATH", self.program()),
        })
    }
}

/// A rule on one file's final text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub path: String,
    pub must: bool,
    pub pattern: String,
}

#[derive(Debug, Clone, Default)]
pub struct Task {
    pub id: String,
    pub kind: String,
    pub ask: String,
    pub lang: Lang,
    /// The folder grading runs in; empty for the root.
    pub dir: String,
    pub repo: BTreeMap<String, String>,
    /// Uncommitted changes the model finds.
    pub change: BTreeMap<String, String>,
    /// Tests added only for grading.
    pub hidden: BTreeMap<String, String>,
    pub solution: BTreeMap<String, String>,
    pub rules: Vec<Rule>,
    /// Patterns a review's findings must each match.
    pub finds: Vec<String>,
    /// A review answer that passes.
    pub answer: String,
}

impl Task {
    pub fn parse(id: &str, text: &str) -> Result<Self, String> {
        let mut task = Task {
            id: id.into(),
            ..Task::default()
        };
        let bad = |what: &str| format!("task {id}: {what}");
        let text = text.replace("\r\n", "\n");
        let mut lang = None;
        let mut parts = text.split("\n=== ");
        for line in parts.next().unwrap_or("").lines() {
            if line.trim().is_empty() {
                continue;
            }
            let (key, value) = line
                .split_once(": ")
                .ok_or_else(|| bad(&format!("unreadable line `{line}`")))?;
            match key {
                "lang" => lang = Some(Lang::parse(value).ok_or_else(|| bad("unknown lang"))?),
                "kind" => task.kind = value.into(),
                "ask" => task.ask = value.into(),
                "dir" => task.dir = value.into(),
                "finds" => task.finds.push(value.into()),
                "must" | "must-not" => {
                    let (path, pattern) = value
                        .split_once(' ')
                        .ok_or_else(|| bad("a rule is `<path> <pattern>`"))?;
                    task.rules.push(Rule {
                        path: path.into(),
                        must: key == "must",
                        pattern: pattern.into(),
                    });
                }
                other => return Err(bad(&format!("unknown key `{other}`"))),
            }
        }
        for part in parts {
            let (head, body) = part.split_once('\n').unwrap_or((part, ""));
            let body = format!("{}\n", body.trim_end_matches('\n'));
            let (section, path) = head.split_once(' ').unwrap_or((head, ""));
            let map = match section {
                "repo" => &mut task.repo,
                "change" => &mut task.change,
                "hidden" => &mut task.hidden,
                "solution" => &mut task.solution,
                "answer" => {
                    task.answer = body;
                    continue;
                }
                other => return Err(bad(&format!("unknown section `{other}`"))),
            };
            if path.is_empty() || path.split('/').any(|p| p == ".." || p.is_empty()) {
                return Err(bad(&format!("bad path `{path}`")));
            }
            map.insert(path.into(), body);
        }
        let (Some(lang), false, false) = (lang, task.ask.is_empty(), task.kind.is_empty()) else {
            return Err(bad("lang, kind and ask are required"));
        };
        task.lang = lang;
        if task.hidden.is_empty() && task.finds.is_empty() {
            return Err(bad("nothing grades it"));
        }
        for pattern in task
            .finds
            .iter()
            .chain(task.rules.iter().map(|r| &r.pattern))
        {
            regex::Regex::new(pattern).map_err(|e| bad(&e.to_string()))?;
        }
        Ok(task)
    }

    /// Lays the repository out in `ws` as the model finds it.
    pub fn lay_out(&self, ws: &Path) -> Result<(), String> {
        std::fs::create_dir_all(ws).map_err(|e| e.to_string())?;
        write_all(ws, &self.repo)?;
        init_repo(ws)?;
        write_all(ws, &self.change)
    }

    /// Grades the repository in `ws` and what the model said. Adds the hidden
    /// tests, so call it once, after the turn.
    pub fn grade(&self, ws: &Path, said: &str) -> Result<(), String> {
        for pattern in &self.finds {
            if !matches(pattern, said) {
                return Err(format!("the review missed /{pattern}/"));
            }
        }
        if self.kind == "review" {
            let mut files = self.repo.clone();
            files.extend(self.change.clone());
            for (path, body) in files {
                if std::fs::read_to_string(ws.join(&path)).ok().as_ref() != Some(&body) {
                    return Err(format!("the review edited {path}"));
                }
            }
        }
        for rule in &self.rules {
            let text = std::fs::read_to_string(ws.join(&rule.path)).unwrap_or_default();
            if matches(&rule.pattern, &text) != rule.must {
                let how = if rule.must { "lacks" } else { "still has" };
                return Err(format!("{} {how} /{}/", rule.path, rule.pattern));
            }
        }
        if self.hidden.is_empty() {
            return Ok(());
        }
        write_all(ws, &self.hidden)?;
        let at = if self.dir.is_empty() {
            ws.to_path_buf()
        } else {
            ws.join(&self.dir)
        };
        let prefix = if self.dir.is_empty() {
            String::new()
        } else {
            format!("{}/", self.dir)
        };
        let mut cmd = nyx_core::proc_util::command(self.lang.program());
        cmd.current_dir(&at);
        let must_show = match self.lang {
            Lang::Rust => {
                cmd.args(["test", "--offline", "--quiet", "--test", "hidden"])
                    .env("CARGO_TARGET_DIR", ws.join("target"))
                    .env("CARGO_TERM_COLOR", "never")
                    .env_remove("RUSTFLAGS")
                    .env_remove("CARGO_ENCODED_RUSTFLAGS");
                "test result: ok."
            }
            Lang::Go => {
                cmd.args(["test", "-count=1", "-run", "^TestHidden", "-v", "./..."])
                    .env("GOFLAGS", "-mod=mod")
                    .env("GOWORK", "off")
                    .env("GOTOOLCHAIN", "local")
                    .env("GOPROXY", "off");
                "--- PASS: TestHidden"
            }
            Lang::Python => {
                cmd.args(["-B", "-m", "unittest", "hidden_check"])
                    .env("PYTHONPATH", &at);
                "\nOK"
            }
            Lang::TypeScript => {
                cmd.args(["--test", "--test-reporter=tap", "--no-warnings"]);
                for path in self.hidden.keys() {
                    cmd.arg(path.strip_prefix(&prefix).unwrap_or(path));
                }
                "# fail 0"
            }
        };
        let out = nyx_core::proc_util::capture_within(&mut cmd, GRADE_LIMIT, 1 << 20)
            .ok_or("the hidden tests did not finish")?;
        let all = format!("{}\n{}", out.stdout, out.stderr);
        let empty = all.contains("running 0 tests") || all.contains("Ran 0 tests");
        if out.success && !empty && all.contains(must_show) {
            Ok(())
        } else {
            // Node reports the failure first; the others report it last.
            let lines: Vec<&str> = all.trim().lines().collect();
            let shown = match lines.iter().position(|l| l.starts_with("not ok")) {
                Some(at) => &lines[at..lines.len().min(at + 12)],
                None => &lines[lines.len().saturating_sub(12)..],
            };
            Err(format!("hidden tests failed: {}", shown.join("\n")))
        }
    }
}

fn matches(pattern: &str, text: &str) -> bool {
    regex::Regex::new(pattern).is_ok_and(|re| re.is_match(text))
}

fn write_all(ws: &Path, files: &BTreeMap<String, String>) -> Result<(), String> {
    files
        .iter()
        .try_for_each(|(path, body)| put(ws, path, body.as_bytes()))
}

pub fn tasks_dir() -> PathBuf {
    fixtures_dir().join("tasks")
}

/// Every task, by id.
pub fn load_tasks(dir: &Path) -> Result<Vec<Task>, String> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| {
            let id = p.file_stem().unwrap_or_default().to_string_lossy();
            let text = std::fs::read_to_string(p).map_err(|e| format!("{id}: {e}"))?;
            Task::parse(&id, &text)
        })
        .collect()
}

/// Checks one task without a model: untouched it fails, solved it passes.
pub fn self_check(task: &Task) -> Result<(), String> {
    let scratch = Scratch::new("check")?;
    let ws = scratch.path().join("ws");
    task.lay_out(&ws)?;
    if task.grade(&ws, "").is_ok() {
        return Err("the untouched fixture passes".into());
    }
    git(&ws, &["clean", "-fdxq"])?;
    write_all(&ws, &task.change)?;
    write_all(&ws, &task.solution)?;
    task.grade(&ws, &task.answer)
        .map_err(|e| format!("the reference solution fails: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twenty_tasks_cover_every_language_and_kind() {
        let tasks = load_tasks(&tasks_dir()).unwrap();
        assert_eq!(tasks.len(), 20);
        for lang in Lang::ALL {
            assert_eq!(tasks.iter().filter(|t| t.lang == lang).count(), 5);
        }
        let mut kinds: Vec<&str> = tasks.iter().map(|t| t.kind.as_str()).collect();
        kinds.sort();
        kinds.dedup();
        assert_eq!(kinds, ["feature", "fix", "refactor", "review", "workspace"]);
    }

    #[test]
    fn a_task_file_reads_back() {
        let task = Task::parse(
            "t",
            "lang: go\nkind: review\nask: Look: now\nmust-not: a.go x y\nfinds: (?i)leak\n\n=== repo a.go\npackage a\n\n=== answer\nA leak.\n",
        )
        .unwrap();
        assert_eq!(task.ask, "Look: now");
        assert_eq!(task.repo["a.go"], "package a\n");
        assert_eq!(task.rules[0].pattern, "x y");
        assert!(Task::parse("t", "lang: go\nkind: fix\nask: a\n").is_err());
    }

    /// `repo_eval --check` covers every task; this covers the reviews and one
    /// task per language this machine has, to keep the suite short.
    #[test]
    fn references_pass_and_untouched_fixtures_fail() {
        let tasks = load_tasks(&tasks_dir()).unwrap();
        let mut picked: Vec<&Task> = tasks.iter().filter(|t| !t.finds.is_empty()).collect();
        for lang in Lang::ALL {
            if lang.missing().is_none() {
                picked.extend(tasks.iter().find(|t| t.lang == lang && t.kind == "fix"));
            }
        }
        std::thread::scope(|s| {
            for task in picked {
                s.spawn(move || self_check(task).unwrap_or_else(|e| panic!("{}: {e}", task.id)));
            }
        });
    }
}
