//! The shell in normal Chat is for the user's own PC: installing and
//! uninstalling apps, settings, local actions. Repository and coding work
//! stays in the Code tab, so a coding command is turned back here and a Chat
//! command never starts inside a repository. The gate, the sandbox and the
//! backup rails still decide first for everything that does run.

use std::path::{Path, PathBuf};

use super::set::CHAT_CODE_TOOL_REFUSED;
use super::shell::{is_shell, line_words, program_heads, shell_run};

/// Programs that mean repository, build or coding work.
const CODING_PROGRAMS: &[&str] = &[
    "git", "gh", "cargo", "rustc", "rustup", "rustfmt", "npm", "npx", "pnpm", "yarn", "bun",
    "deno", "node", "tsc", "make", "cmake", "ninja", "gradle", "gradlew", "mvn", "go", "dotnet",
    "javac", "gcc", "g++", "clang", "clang++", "pytest", "python", "python3", "py", "pip", "pip3",
    "poetry", "uv", "ruby", "gem", "bundle", "rake", "php", "composer", "docker", "kubectl", "vim",
    "nvim", "nano", "emacs",
];

/// File names that mark a repository or its agent rules.
const REPO_MARKERS: &[&str] = &[
    "agents.md",
    "claude.md",
    "cargo.toml",
    "package.json",
    "tsconfig.json",
    "pyproject.toml",
];

/// Shell wrappers whose script argument is read for coding programs too.
const WRAPPERS: &[&str] = &["powershell", "pwsh", "cmd"];

/// What the Chat shell tool says it is for.
pub const PC_SHELL_DESCRIPTION: &str = "Run a command on the user's own PC: install or uninstall apps (winget or the Microsoft Store on Windows, brew on a Mac, apt, dnf, pacman, snap or flatpak on Linux), change settings, start, stop or inspect local apps and services. Bash on Linux and macOS, PowerShell on Windows. Not for repository or code work (that is the Code tab). timeout is milliseconds (default 120000, max 300000). Timeout may move it to the background; halt kills it. A command that changes the whole machine (installing or removing an app) sets outside_sandbox true; it is backed up first or refused with the reason.";

/// The refusal for a command that is repository or coding work, or `None`
/// when it is a plain PC command.
pub fn refusal(command: &str) -> Option<String> {
    coding_word(command, 0).map(|word| {
        format!(
            "{CHAT_CODE_TOOL_REFUSED}: `{word}` is coding or repository work and is not available in normal Chat (use the Code tab). Nothing ran. The shell here is for the user's own PC: installing and uninstalling apps, settings and local actions."
        )
    })
}

fn coding_word(command: &str, depth: u8) -> Option<String> {
    if let Some(word) = raw_scan(command) {
        return Some(word);
    }
    if depth < 4 {
        if let Some(word) = substitutions(command)
            .iter()
            .find_map(|inner| coding_word(inner, depth + 1))
        {
            return Some(word);
        }
    }
    let heads = program_heads(command);
    for (program, args) in &heads {
        if CODING_PROGRAMS.contains(&program.as_str()) {
            return Some(program.clone());
        }
        if depth < 2 && WRAPPERS.contains(&program.as_str()) {
            if let Some(word) =
                wrapper_script(program, args).and_then(|s| coding_word(&s, depth + 1))
            {
                return Some(word);
            }
        }
    }
    // A shell fed by a pipe or here-document (`echo 'git status' | bash`)
    // runs words from elsewhere on the line: each is read as a script.
    let piped = heads
        .iter()
        .any(|(program, args)| is_shell(program) && shell_run(args).stdin);
    if piped && depth < 4 {
        return line_words(command)
            .iter()
            .filter(|word| word.as_str() != command)
            .find_map(|word| coding_word(word, depth + 1));
    }
    None
}

/// The scripts inside `$(…)`, `<(…)`, `>(…)` and backticks, which a shell
/// runs before the command that holds them, so `echo $(git status)` runs git.
/// A `(` or `)` inside quotes or after a `\` does not open or close one.
fn substitutions(command: &str) -> Vec<String> {
    let chars: Vec<char> = command.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let opens = chars[i] == '(' && i > 0 && matches!(chars[i - 1], '$' | '<' | '>');
        if opens {
            let mut depth = 1;
            let mut quote: Option<char> = None;
            let mut j = i + 1;
            while j < chars.len() && depth > 0 {
                match (quote, chars[j]) {
                    (Some('\''), '\'') => quote = None,
                    (Some('\''), _) => {}
                    (_, '\\') => j += 1,
                    (Some(_), '"') => quote = None,
                    (Some(_), _) => {}
                    (None, '\'' | '"') => quote = Some(chars[j]),
                    (None, '(') => depth += 1,
                    (None, ')') => depth -= 1,
                    (None, _) => {}
                }
                j += 1;
            }
            let j = j.min(chars.len());
            let end = if depth == 0 { j - 1 } else { j };
            out.push(chars[i + 1..end].iter().collect());
            i += 1;
        } else if chars[i] == '`' {
            let end = chars[i + 1..]
                .iter()
                .position(|c| *c == '`')
                .map_or(chars.len(), |p| i + 1 + p);
            out.push(chars[i + 1..end].iter().collect());
            i = end + 1;
        } else {
            i += 1;
        }
    }
    out
}

fn wrapper_script(program: &str, args: &[String]) -> Option<String> {
    if let Some(i) = args.iter().position(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "-command" | "-c" | "/c" | "/k"
        )
    }) {
        return args.get(i + 1..).map(|rest| rest.join(" "));
    }
    if !matches!(program, "powershell" | "pwsh") {
        return None;
    }
    // PowerShell defaults to -Command for the first positional argument after flags.
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "-file" | "-f") {
            return None;
        }
        if matches!(
            lower.as_str(),
            "-executionpolicy"
                | "-ep"
                | "-ex"
                | "-windowstyle"
                | "-w"
                | "-inputformat"
                | "-if"
                | "-outputformat"
                | "-of"
                | "-psconsolefile"
                | "-settingsfile"
                | "-configurationname"
                | "-workingdirectory"
                | "-wd"
                | "-version"
        ) {
            i += 2;
            continue;
        }
        if lower.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    args.get(i..)
        .filter(|rest| !rest.is_empty())
        .map(|rest| rest.join(" "))
}

/// Paths in the raw text, read with `\` as a folder separator: a `.git`
/// folder, a repo marker file, or a coding program's `.exe` by path. The
/// word splitter treats `\` as an escape, so Windows paths need this pass.
fn raw_scan(command: &str) -> Option<String> {
    let text = command.replace('\\', "/").to_ascii_lowercase();
    for token in text
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | ')' | '(' | '|' | ','))
    {
        if token.split('/').any(|part| part == ".git") {
            return Some(".git".into());
        }
        let leaf = token.rsplit('/').next().unwrap_or(token);
        if REPO_MARKERS.contains(&leaf) {
            return Some(leaf.to_string());
        }
        if token.contains('/') {
            let stem = [".exe", ".cmd", ".bat"]
                .iter()
                .find_map(|ext| leaf.strip_suffix(ext));
            if let Some(stem) = stem.filter(|s| CODING_PROGRAMS.contains(s)) {
                return Some(stem.to_string());
            }
        }
    }
    None
}

/// True when `dir` or a parent holds a `.git` entry.
fn inside_repo(dir: &Path) -> bool {
    dir.ancestors().any(|d| d.join(".git").exists())
}

/// Where a Chat command starts: the chat's folder, unless that folder is
/// inside a repository, which Chat never works in; then `fallback`.
pub fn workdir(workspace: &Path, fallback: impl FnOnce() -> PathBuf) -> PathBuf {
    if inside_repo(workspace) {
        fallback()
    } else {
        workspace.to_path_buf()
    }
}

/// Most path-like words of one command checked against the disk.
const PATHS_CHECKED: usize = 64;

/// The refusal for a Chat command that names a folder or file inside a
/// repository (`cd ~/code/my-app`, `cat /home/user/my-app/src/main.rs`),
/// read from `cwd` with `~` and `$HOME` as `home`. Only paths that exist
/// count.
pub fn repo_path_refusal(command: &str, cwd: &Path, home: Option<&Path>) -> Option<String> {
    let mut text = command.replace('\\', "/");
    if let Some(home) = home.and_then(Path::to_str) {
        text = text.replace("${HOME}", home).replace("$HOME", home);
    }
    let found = text
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | ';' | ')' | '(' | '|' | ',' | '=' | '&' | '<' | '>' | '`'
                )
        })
        .filter(|token| !token.is_empty() && !token.starts_with('-') && !token.contains("://"))
        .take(PATHS_CHECKED)
        .find_map(|token| {
            let path = match (token.strip_prefix('~'), home) {
                (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
                    home.join(rest.trim_start_matches('/'))
                }
                _ => cwd.join(token),
            };
            (path.exists() && inside_repo(&path)).then(|| token.to_string())
        })?;
    Some(format!(
        "{CHAT_CODE_TOOL_REFUSED}: `{found}` is inside a repository, which is coding work and not available in normal Chat (use the Code tab). Nothing ran. The shell here is for the user's own PC: installing and uninstalling apps, settings and local actions."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(command: &str) -> bool {
        refusal(command).is_some()
    }

    #[test]
    fn pc_commands_for_every_os_package_manager_are_not_refused() {
        for command in [
            "winget uninstall --id Raycast.Raycast --silent",
            "winget list raycast",
            "Get-AppxPackage *raycast* | Remove-AppxPackage",
            "powershell -NoProfile -Command \"winget uninstall Raycast\"",
            "powershell -NoProfile \"winget list\"",
            "powershell -NoProfile -File install-app.ps1",
            "brew uninstall --cask raycast",
            "brew install --cask firefox",
            "sudo apt remove -y raycast",
            "sudo dnf install -y vlc",
            "sudo pacman -Rns --noconfirm raycast",
            "flatpak uninstall -y org.videolan.VLC",
            "snap remove spotify",
            "systemctl --user status bluetooth",
            "defaults write com.apple.dock autohide -bool true",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn coding_and_repo_commands_are_refused_with_the_named_prefix() {
        for command in [
            "git status",
            "cargo test",
            "npm run build",
            "cd app && npm install",
            "sudo git pull",
            "FOO=1 make all",
            "bash -c 'cargo build'",
            "bash.exe -c \"git status\"",
            "\"C:/Program Files/Git/bin/bash.exe\" -c \"cargo check\"",
            "powershell -Command \"git log\"",
            "powershell \"git status\"",
            "powershell -NoProfile \"git status\"",
            "powershell -ExecutionPolicy Bypass \"npm install\"",
            "pwsh -NoProfile \"cargo test\"",
            "pwsh -c \"cargo check\"",
            "cat .git/config",
            "type C:\\work\\repo\\.git\\HEAD",
            "cat AGENTS.md",
            "cat Cargo.toml; echo done",
            "(cat package.json)",
            "cat AGENTS.md|head",
            "echo x,tsconfig.json,y",
            "python3 build.py",
            "C:\\Program Files\\Git\\cmd\\git.exe status",
        ] {
            assert!(refused(command), "{command}");
        }

        assert_eq!(
            refusal("git status").unwrap(),
            format!(
                "{CHAT_CODE_TOOL_REFUSED}: `git` is coding or repository work and is not available in normal Chat (use the Code tab). Nothing ran. The shell here is for the user's own PC: installing and uninstalling apps, settings and local actions."
            )
        );
    }

    #[test]
    fn a_coding_program_behind_a_launcher_or_substitution_is_refused() {
        for (command, word) in [
            ("echo $(git status)", "git"),
            ("echo `git status`", "git"),
            ("echo \"now: $(cargo --version)\"", "cargo"),
            ("cat <(git diff)", "git"),
            ("echo $(echo $(git log))", "git"),
            ("ls | xargs git", "git"),
            ("xargs -n 1 -I {} git show {}", "git"),
            ("find . -exec git status ;", "git"),
            ("find . -type d -execdir npm install \\;", "npm"),
            ("eval 'git status'", "git"),
            ("eval \"cd x && cargo build\"", "cargo"),
            ("timeout -s KILL 5 git status", "git"),
            ("timeout 5 git status", "git"),
            ("timeout -k 3 10 cargo test", "cargo"),
            ("sudo -u user git status", "git"),
            ("sudo -E -- git pull", "git"),
            ("nice git status", "git"),
            ("nice -n 10 npm test", "npm"),
            ("ionice -c 3 cargo build", "cargo"),
            ("env -i git status", "git"),
            ("env -u HOME FOO=1 make all", "make"),
            ("nohup setsid python3 run.py", "python3"),
            ("(git status)", "git"),
            ("if git diff --quiet; then echo clean; fi", "git"),
            ("for d in a b; do git -C $d pull; done", "git"),
            ("Invoke-Expression 'git status'", "git"),
            ("powershell -Command \"iex 'cargo build'\"", "cargo"),
        ] {
            let why = refusal(command).unwrap_or_default();
            assert!(
                why.contains(&format!("`{word}` is coding")),
                "{command}: {why}"
            );
        }
    }

    #[test]
    fn pc_admin_commands_behind_a_launcher_or_substitution_are_not_refused() {
        for command in [
            "echo $(date)",
            "echo `whoami`",
            "echo \"installing git and python\"",
            "sudo -u user apt install -y git python3",
            "sudo apt install git",
            "brew install git",
            "winget install --id Git.Git",
            "timeout -s KILL 5 winget list",
            "timeout 30 brew update",
            "nice -n 10 flatpak update -y",
            "env -i ls /tmp",
            "ls | xargs cat",
            "find . -name '*.log' -exec ls {} \\;",
            "eval 'ls -la'",
            "cat <(ls /tmp)",
            "(cd /tmp && ls)",
            "if systemctl is-active bluetooth; then echo on; fi",
            "powershell -Command \"iex 'winget list'\"",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn a_shell_reached_through_flags_launchers_or_stdin_is_still_read() {
        for (command, word) in [
            ("bash -e -c 'git status'", "git"),
            ("bash -ec 'cargo build'", "cargo"),
            ("bash -o pipefail -c 'npm test'", "npm"),
            ("sudo bash -c 'git pull'", "git"),
            ("sudo -u user sh -c \"npm install\"", "npm"),
            ("env -S 'git status'", "git"),
            ("env -S'cargo test'", "cargo"),
            ("env --split-string='make all'", "make"),
            ("echo \"$(echo ')' && git status)\"", "git"),
            ("echo \"$(echo \\) && cargo test)\"", "cargo"),
            ("ksh -c 'git log'", "git"),
            ("fish -c 'cargo check'", "cargo"),
            ("fish --command='npm test'", "npm"),
            ("echo 'git status' | bash", "git"),
            ("echo 'cargo build' | sh -s", "cargo"),
            ("bash <<< 'git status'", "git"),
        ] {
            let why = refusal(command).unwrap_or_default();
            assert!(
                why.contains(&format!("`{word}` is coding")),
                "{command}: {why}"
            );
        }
    }

    #[test]
    fn pc_commands_through_a_shell_flag_launcher_or_pipe_are_not_refused() {
        for command in [
            "bash -e -c 'brew update'",
            "sudo bash -c 'apt update && apt upgrade -y'",
            "env -S 'ls -la /tmp'",
            "echo \"$(echo ')' && date)\"",
            "ksh -c 'uptime'",
            "fish -c 'echo hi'",
            "curl -fsSL https://example.org/install.sh | sh",
            "echo 'flatpak update -y' | bash",
            "bash <<< 'systemctl --user status bluetooth'",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn the_loop_reads_a_chat_shell_refusal_from_the_call_alone() {
        use crate::tools::chat_shell_refusal;
        assert_eq!(
            chat_shell_refusal(
                "run_terminal_command",
                r#"{"command":"sudo bash -c 'git pull'"}"#
            ),
            refusal("git pull")
        );
        assert!(chat_shell_refusal("monitor", r#"{"command":"cargo test"}"#).is_some());
        assert_eq!(
            chat_shell_refusal("run_terminal_command", r#"{"command":"winget list"}"#),
            None
        );
        assert_eq!(
            chat_shell_refusal("web_search", r#"{"command":"git status"}"#),
            None
        );
        assert_eq!(chat_shell_refusal("run_terminal_command", "not json"), None);
    }

    #[test]
    fn a_command_naming_a_path_inside_a_repo_is_refused() {
        let root = std::env::temp_dir().join(format!("pc-scope-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("my-app");
        let plain = root.join("plain");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/lib.rs"), "").unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("notes.txt"), "").unwrap();
        let home = root.as_path();
        let repo_text = repo.display().to_string();
        let lib = format!("{repo_text}/src/lib.rs");
        let home_src = format!("{}/my-app/src", root.display());

        for (command, found) in [
            (format!("cd {repo_text}"), repo_text.as_str()),
            (format!("cat {lib}"), lib.as_str()),
            ("cd ~/my-app && ls".to_string(), "~/my-app"),
            ("ls $HOME/my-app/src".to_string(), home_src.as_str()),
            (
                "cat ../my-app/src/lib.rs".to_string(),
                "../my-app/src/lib.rs",
            ),
            (
                format!("tar czf /tmp/a.tgz -C {repo_text} ."),
                repo_text.as_str(),
            ),
        ] {
            assert_eq!(
                repo_path_refusal(&command, &plain, Some(home)),
                Some(format!(
                    "{CHAT_CODE_TOOL_REFUSED}: `{found}` is inside a repository, which is coding work and not available in normal Chat (use the Code tab). Nothing ran. The shell here is for the user's own PC: installing and uninstalling apps, settings and local actions."
                )),
                "{command}"
            );
        }
        for command in [
            "cat notes.txt",
            "ls ~/plain",
            "ls -la",
            "cd ~/missing/my-app",
            "curl -o out.html https://example.org/my-app/src",
        ] {
            assert_eq!(
                repo_path_refusal(command, &plain, Some(home)),
                None,
                "{command}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_chat_folder_inside_a_repo_falls_back_and_a_plain_folder_stays() {
        let root = std::env::temp_dir().join(format!("pc-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let sub = repo.join("src");
        let plain = root.join("plain");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        let fallback = || root.join("chat-work");
        assert_eq!(workdir(&repo, fallback), root.join("chat-work"));
        assert_eq!(workdir(&sub, fallback), root.join("chat-work"));
        assert_eq!(workdir(&plain, fallback), plain);
        let _ = std::fs::remove_dir_all(&root);
    }
}
