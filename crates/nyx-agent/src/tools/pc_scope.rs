//! The shell in normal Chat runs anything the user's PC work needs: apps,
//! settings, local actions and runtimes such as python, node, npx, uvx, pip
//! and docker — including launching or testing an MCP server or a user tool.
//! The one thing it does not do is change a git repository (commit, push,
//! reset and the like): reading one is fine, writing one is a Code session's
//! job. The gate still decides first, and backs up what it can, for
//! everything that does run.

use super::set::CHAT_CODE_TOOL_REFUSED;
use super::shell::{is_shell, line_words, program_heads, shell_run};

/// git verbs that only read a repository, or make a new one.
const GIT_READS: &[&str] = &[
    "status",
    "log",
    "diff",
    "show",
    "blame",
    "annotate",
    "shortlog",
    "describe",
    "rev-parse",
    "rev-list",
    "ls-files",
    "ls-tree",
    "ls-remote",
    "cat-file",
    "grep",
    "version",
    "help",
    "whatchanged",
    "show-ref",
    "for-each-ref",
    "name-rev",
    "merge-base",
    "check-ignore",
    "count-objects",
    "var",
    "clone",
    "init",
];

/// git verbs that only read when every argument is a flag and none of
/// [`LISTING_WRITE_FLAGS`] is there (`git branch -a`, `git tag --list`).
/// `git stash` is not one: alone or with flags it saves the work away.
const GIT_LISTINGS: &[&str] = &["branch", "tag", "remote", "worktree", "submodule"];

/// Flags that turn a listing verb into a write.
const LISTING_WRITE_FLAGS: &[&str] = &[
    "-d",
    "-D",
    "-m",
    "-M",
    "-c",
    "-C",
    "-f",
    "-u",
    "-s",
    "-e",
    "--delete",
    "--move",
    "--copy",
    "--force",
    "--set-upstream-to",
    "--unset-upstream",
    "--edit-description",
    "--annotate",
    "--sign",
    "--edit",
];

/// Second words of a listing verb that only read.
const LISTING_READS: &[&str] = &["list", "show", "get-url", "status", "summary"];

/// `git config` flags that only read.
const CONFIG_READS: &[&str] = &[
    "--get",
    "--get-all",
    "--get-regexp",
    "--get-urlmatch",
    "--list",
    "-l",
];

/// `git config` flags that write.
const CONFIG_WRITES: &[&str] = &[
    "--add",
    "--unset",
    "--unset-all",
    "--replace-all",
    "--rename-section",
    "--remove-section",
    "--edit",
    "-e",
];

/// git options before the verb that take the next word as their value.
const GIT_VALUED: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--exec-path",
    "--config-env",
];

/// `gh` commands that only read: the first word alone, or with a second word.
const GH_READS: &[&str] = &[
    "version",
    "help",
    "search",
    "browse",
    "status",
    "--version",
    "--help",
];
const GH_SECOND_READS: &[&str] = &[
    "list", "view", "status", "diff", "checks", "clone", "search",
];

/// Git front ends that write a repository however they are called.
const GIT_FRONT_ENDS: &[&str] = &["hub", "lazygit", "gitui"];

/// Shell wrappers whose script argument is read too.
const WRAPPERS: &[&str] = &["powershell", "pwsh", "cmd"];

/// What the Chat shell tool says it is for.
pub const PC_SHELL_DESCRIPTION: &str = "Run a command on the user's own PC: install or uninstall apps (winget or the Microsoft Store on Windows, brew on a Mac, apt, dnf, pacman, snap or flatpak on Linux), change settings, start, stop or inspect local apps and services, and run tools and runtimes (python, node, npx, uvx, pip, docker, editors). Bash on Linux and macOS, PowerShell on Windows. Reading a git repository is fine (git status, log, diff); changing one (commit, push, reset and other git writes) is a Code session's job and is refused here. timeout is milliseconds (default 120000, max 300000). Timeout may move it to the background; halt kills it.";

/// The refusal for a command that would change a git repository, or `None`
/// when it is anything else.
pub fn refusal(command: &str) -> Option<String> {
    let call = repo_write(command, 0)?;
    let what = if call == ".git" {
        "`.git` is a repository's own folder, which Chat doesn't touch"
    } else {
        &format!("`{call}` would change a git repository, which Chat doesn't do")
    };
    Some(format!(
        "{CHAT_CODE_TOOL_REFUSED}: {what}. Nothing ran. Reading a repository works here (git status, log, diff, show, gh pr view); commits, pushes, resets and other repository changes belong to a Code session."
    ))
}

fn repo_write(command: &str, depth: u8) -> Option<String> {
    if let Some(call) = raw_scan(command) {
        return Some(call);
    }
    if depth < 4 {
        if let Some(call) = substitutions(command)
            .iter()
            .find_map(|inner| repo_write(inner, depth + 1))
        {
            return Some(call);
        }
    }
    let heads = program_heads(command);
    for (program, args) in &heads {
        if let Some(call) = writes_repo(program, args) {
            return Some(call);
        }
        if depth < 2 && WRAPPERS.contains(&program.as_str()) {
            if let Some(call) =
                wrapper_script(program, args).and_then(|s| repo_write(&s, depth + 1))
            {
                return Some(call);
            }
        }
    }
    // A shell fed by a pipe or here-document (`echo 'git push' | bash`)
    // runs words from elsewhere on the line: each is read as a script.
    let piped = heads
        .iter()
        .any(|(program, args)| is_shell(program) && shell_run(args).stdin);
    if piped && depth < 4 {
        return line_words(command)
            .iter()
            .filter(|word| word.as_str() != command)
            .find_map(|word| repo_write(word, depth + 1));
    }
    None
}

/// The call as `program verb` when this program and its words would change
/// a repository. `git-commit` is read as `git commit`.
fn writes_repo(program: &str, args: &[String]) -> Option<String> {
    // A subshell's `)` stays on its last word: `(git push)` reads `push)`.
    let program = program.trim_end_matches(')');
    let args: Vec<String> = args
        .iter()
        .map(|w| w.trim_end_matches(')').to_owned())
        .collect();
    if GIT_FRONT_ENDS.contains(&program) {
        return Some(program.to_string());
    }
    if let Some(verb) = program.strip_prefix("git-") {
        let mut words = vec![verb.to_string()];
        words.extend(args);
        return git_write(&words);
    }
    match program {
        "git" => git_write(&args),
        "gh" => gh_write(&args),
        _ => None,
    }
}

fn git_write(args: &[String]) -> Option<String> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if arg == "--" {
            i += 1;
            break;
        }
        if !arg.starts_with('-') {
            break;
        }
        if let Some((flag, val)) = arg.split_once('=') {
            if matches!(flag, "-c" | "--config-env") && dangerous_git_config(val) {
                return Some("git -c".into());
            }
            if GIT_VALUED.contains(&flag) {
                i += 1;
                continue;
            }
        }
        if let Some(val) = arg.strip_prefix("-c").filter(|v| !v.is_empty()) {
            if dangerous_git_config(val) {
                return Some("git -c".into());
            }
            i += 1;
            continue;
        }
        if arg.starts_with("-C") && arg.len() > 2 {
            i += 1;
            continue;
        }
        if matches!(arg.as_str(), "-c" | "--config-env") {
            if let Some(val) = args.get(i + 1) {
                if dangerous_git_config(val) {
                    return Some("git -c".into());
                }
            }
            i += 2;
            continue;
        }
        i += 1 + usize::from(GIT_VALUED.contains(&arg.as_str()));
    }
    let verb = args.get(i)?;
    let rest = &args[i + 1..];
    let reads = GIT_READS.contains(&verb.as_str())
        || (verb == "reflog"
            && rest
                .first()
                .is_none_or(|w| w == "show" || w.starts_with('-')))
        || (verb == "stash" && rest.first().is_some_and(|w| w == "list" || w == "show"))
        || (verb == "config" && config_reads(rest))
        || (GIT_LISTINGS.contains(&verb.as_str()) && listing_reads(verb.as_str(), rest));
    (!reads).then(|| format!("git {verb}"))
}

fn dangerous_git_config(entry: &str) -> bool {
    let key = entry
        .split_once('=')
        .map_or(entry, |(k, _)| k)
        .trim()
        .to_ascii_lowercase();
    matches!(
        key.as_str(),
        "core.fsmonitor"
            | "core.pager"
            | "core.editor"
            | "core.sshcommand"
            | "core.hookspath"
            | "core.gitproxy"
            | "core.askpass"
            | "diff.external"
            | "credential.helper"
            | "include.path"
    ) || key.starts_with("alias.")
        || key.starts_with("pager.")
        || key.starts_with("filter.")
        || key.starts_with("includeif.")
        || key.starts_with("protocol.")
        || (key.starts_with("credential.") && key.ends_with(".helper"))
        || (key.starts_with("diff.") && key.ends_with(".command"))
        || (key.starts_with("merge.") && key.ends_with(".driver"))
        || key.ends_with(".textconv")
        || key.ends_with(".insteadof")
        || key.ends_with(".pushinsteadof")
}

fn listing_reads(verb: &str, rest: &[String]) -> bool {
    if rest.iter().any(|w| {
        let flag = w.split_once('=').map_or(w.as_str(), |(f, _)| f);
        LISTING_WRITE_FLAGS.contains(&flag)
            || (flag.starts_with('-')
                && !flag.starts_with("--")
                && flag[1..].chars().any(|c| {
                    matches!(c, 'd' | 'D' | 'm' | 'M' | 'c' | 'C' | 'f' | 'u' | 's' | 'e')
                        || (verb == "tag" && c == 'a')
                }))
    }) {
        return false;
    }
    let lists = rest.iter().any(|w| w == "-l" || w == "--list");
    let flags_only = rest.iter().all(|w| w.starts_with('-'));
    let read_word = rest
        .first()
        .is_some_and(|w| LISTING_READS.contains(&w.as_str()));
    lists || flags_only || read_word
}

fn config_reads(rest: &[String]) -> bool {
    if rest.iter().any(|w| {
        let flag = w.split_once('=').map_or(w.as_str(), |(f, _)| f);
        CONFIG_WRITES.contains(&flag)
    }) {
        return false;
    }
    let positional = rest.iter().filter(|w| !w.starts_with('-')).count();
    rest.iter().any(|w| CONFIG_READS.contains(&w.as_str())) || positional == 1
}

fn gh_write(args: &[String]) -> Option<String> {
    let mut words = Vec::new();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if matches!(arg.as_str(), "-R" | "--repo") {
            i += 2;
            continue;
        }
        if !arg.starts_with('-') || GH_READS.contains(&arg.as_str()) {
            words.push(arg.as_str());
        }
        i += 1;
        if words.len() == 2 {
            break;
        }
    }
    let first = *words.first()?;
    // `gh api` takes a path, not a subcommand, and is refused whatever it names.
    let second = words.get(1).copied().filter(|_| first != "api");
    let reads = GH_READS.contains(&first)
        || (first == "auth" && second == Some("status"))
        || second.is_some_and(|w| GH_SECOND_READS.contains(&w));
    (!reads).then(|| match second {
        Some(second) => format!("gh {first} {second}"),
        None => format!("gh {first}"),
    })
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

fn is_ps_encoded_flag(lower: &str) -> bool {
    matches!(lower, "-e" | "-ec" | "-enc" | "-encodedcommand")
        || (lower.len() >= 3 && "-encodedcommand".starts_with(lower))
}

fn decode_ps_encoded_command(encoded: &str) -> Option<String> {
    use base64::Engine as _;
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .ok()?;
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    String::from_utf16(&units).ok()
}

fn wrapper_script(program: &str, args: &[String]) -> Option<String> {
    if matches!(program, "powershell" | "pwsh") {
        for (i, w) in args.iter().enumerate() {
            let lower = w.to_ascii_lowercase();
            let attached = lower
                .split_once([':', '='])
                .and_then(|(flag, _)| is_ps_encoded_flag(flag).then(|| &w[flag.len() + 1..]));
            let encoded = attached.or_else(|| {
                is_ps_encoded_flag(&lower)
                    .then(|| args.get(i + 1).map(String::as_str))
                    .flatten()
            });
            if let Some(encoded) = encoded {
                if let Some(decoded) = decode_ps_encoded_command(encoded) {
                    return Some(decoded);
                }
            }
        }
    }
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

/// Calls read from the raw text with `\` as a folder separator, since the
/// word splitter treats `\` as an escape: a path into a `.git` folder, or a
/// git or gh program named by path (`C:\Program Files\Git\cmd\git.exe push`).
fn raw_scan(command: &str) -> Option<String> {
    let text = command.replace('\\', "/");
    let tokens: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')' | ','))
        .filter(|t| !t.is_empty())
        .collect();
    for (i, token) in tokens.iter().enumerate() {
        let lower = token.to_ascii_lowercase();
        if lower.split('/').any(|part| part == ".git") {
            return Some(".git".into());
        }
        if !lower.contains('/') {
            continue;
        }
        let leaf = lower.rsplit('/').next().unwrap_or(&lower);
        let stem = [".exe", ".cmd", ".bat"]
            .iter()
            .find_map(|ext| leaf.strip_suffix(ext))
            .unwrap_or(leaf);
        if !matches!(stem, "git" | "gh") {
            continue;
        }
        let args: Vec<String> = tokens[i + 1..]
            .iter()
            .take_while(|t| !matches!(**t, ";" | "|" | "&&" | "||" | "&"))
            .map(|t| t.to_string())
            .collect();
        if let Some(call) = writes_repo(stem, &args) {
            return Some(call);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(command: &str) -> bool {
        refusal(command).is_some()
    }

    fn call_of(command: &str) -> String {
        repo_write(command, 0).unwrap_or_default()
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
    fn mcp_and_user_tool_runtimes_are_not_refused() {
        for command in [
            "npx -y @modelcontextprotocol/server-filesystem /home/user/notes",
            "npx -y @playwright/mcp@latest",
            "uvx mcp-server-fetch",
            "uvx --from git+https://example.org/tool.git tool-mcp",
            "node /home/user/tools/my-mcp/server.js",
            "python -m mcp_server_time",
            "python3 /home/user/tools/weather_mcp.py",
            "node --test /home/user/tools/my-mcp/server.test.js",
            "python -m pytest /home/user/tools/my-mcp/tests",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn runtimes_editors_and_repo_reads_are_not_refused() {
        for command in [
            "python3 build.py",
            "python -m pip install requests",
            "pip install --user httpie",
            "node server.js",
            "npx -y @modelcontextprotocol/server-filesystem /home/user/notes",
            "uvx mcp-server-fetch",
            "docker run --rm -p 8080:80 nginx",
            "docker compose up -d",
            "cargo install ripgrep",
            "npm install -g pnpm",
            "code /home/user/notes",
            "nvim /home/user/.bashrc",
            "cat AGENTS.md",
            "cat Cargo.toml; echo done",
            "cd app && npm install",
            "git status",
            "git -C /home/user/src/app log --oneline -5",
            "git --no-pager diff HEAD~1",
            "git show HEAD:README.md",
            "git branch -a",
            "git branch --list 'fix/*'",
            "git tag -l",
            "git remote -v",
            "git remote get-url origin",
            "git stash list",
            "git stash show -p",
            "git reflog",
            "git config --get user.name",
            "git config user.name",
            "git clone https://github.com/example/tool.git",
            "git init /home/user/scratch",
            "git --version",
            "git",
            "gh pr list",
            "gh pr view 12",
            "gh -R example/tool issue list",
            "gh repo clone example/tool",
            "gh auth status",
            "gh --version",
            "/usr/bin/git status",
            "C:\\Program Files\\Git\\cmd\\git.exe status",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn repo_writes_are_refused_with_the_named_prefix() {
        for (command, call) in [
            ("git push", "git push"),
            ("git commit -am wip", "git commit"),
            ("git reset --hard HEAD~1", "git reset"),
            ("git -C /home/user/src/app pull", "git pull"),
            ("git -c user.name=x commit -m y", "git commit"),
            ("git --git-dir=/tmp/r/.cfg push", "git push"),
            ("git checkout main", "git checkout"),
            ("git merge feature", "git merge"),
            ("git rebase -i HEAD~3", "git rebase"),
            ("git add .", "git add"),
            ("git branch -D old", "git branch"),
            ("git branch new-feature", "git branch"),
            ("git tag v1.0", "git tag"),
            ("git remote add up https://example.org/x.git", "git remote"),
            ("git stash", "git stash"),
            ("git stash pop", "git stash"),
            ("git stash -u", "git stash"),
            ("git config user.name Someone", "git config"),
            ("git config --unset user.name", "git config"),
            ("git reflog expire --all", "git reflog"),
            ("git-commit -m x", "git commit"),
            ("gh pr merge 12", "gh pr merge"),
            ("gh pr create --fill", "gh pr create"),
            ("gh api repos/example/tool/issues -f title=x", "gh api"),
            ("gh auth login", "gh auth login"),
            ("gh repo delete example/tool", "gh repo delete"),
            ("lazygit", "lazygit"),
            ("C:\\Program Files\\Git\\cmd\\git.exe push", "git push"),
            (
                "\"C:\\Program Files\\Git\\cmd\\git.exe\" commit -m x",
                "git commit",
            ),
        ] {
            assert_eq!(call_of(command), call, "{command}");
            assert!(refused(command), "{command}");
        }

        assert_eq!(
            refusal("git push").unwrap(),
            "chat_code_tool_refused: `git push` would change a git repository, which Chat doesn't do. Nothing ran. Reading a repository works here (git status, log, diff, show, gh pr view); commits, pushes, resets and other repository changes belong to a Code session."
        );
    }

    #[test]
    fn touching_a_dot_git_folder_is_refused() {
        for command in [
            "rm -rf .git",
            "echo x > .git/HEAD",
            "type C:\\work\\repo\\.git\\HEAD",
            "cat /home/user/src/app/.git/config",
        ] {
            assert_eq!(call_of(command), ".git", "{command}");
        }
        assert_eq!(
            refusal("rm -rf .git").unwrap(),
            "chat_code_tool_refused: `.git` is a repository's own folder, which Chat doesn't touch. Nothing ran. Reading a repository works here (git status, log, diff, show, gh pr view); commits, pushes, resets and other repository changes belong to a Code session."
        );
        for command in [
            "cat ~/.gitconfig",
            "ls .github/workflows",
            "cat ~/.gitignore_global",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn a_repo_write_behind_a_launcher_or_substitution_is_refused() {
        for (command, call) in [
            ("echo $(git push)", "git push"),
            ("echo `git commit -m x`", "git commit"),
            ("echo \"now: $(git reset --hard)\"", "git reset"),
            ("cat <(git pull)", "git pull"),
            ("echo $(echo $(git push))", "git push"),
            ("ls | xargs git add", "git add"),
            ("xargs -n 1 -I {} git rm {}", "git rm"),
            ("find . -exec git add {} ;", "git add"),
            ("find . -type d -execdir git pull \\;", "git pull"),
            ("eval 'git push'", "git push"),
            ("eval \"cd x && git commit -m y\"", "git commit"),
            ("timeout -s KILL 5 git push", "git push"),
            ("timeout 5 git fetch", "git fetch"),
            ("sudo -u user git pull", "git pull"),
            ("sudo -E -- git push", "git push"),
            ("nice git gc", "git gc"),
            ("ionice -c 3 git repack -a", "git repack"),
            ("env -i git push", "git push"),
            ("nohup setsid git push", "git push"),
            ("(git push)", "git push"),
            (
                "if git diff --quiet; then git commit -am x; fi",
                "git commit",
            ),
            ("for d in a b; do git -C $d pull; done", "git pull"),
            ("Invoke-Expression 'git push'", "git push"),
            (
                "powershell -Command \"iex 'git commit -m x'\"",
                "git commit",
            ),
        ] {
            assert_eq!(call_of(command), call, "{command}");
        }
    }

    #[test]
    fn pc_and_read_commands_behind_a_launcher_or_substitution_are_not_refused() {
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
            "echo $(git rev-parse HEAD)",
            "for d in a b; do git -C $d status; done",
            "sudo -u user git log -1",
            "eval 'cargo build'",
            "(git status)",
            "(cd /tmp && git log -1)",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn a_shell_reached_through_flags_launchers_or_stdin_is_still_read() {
        for (command, call) in [
            ("bash -e -c 'git push'", "git push"),
            ("bash -ec 'git commit -m x'", "git commit"),
            ("bash -o pipefail -c 'git reset --hard'", "git reset"),
            ("sudo bash -c 'git pull'", "git pull"),
            ("sudo -u user sh -c \"git push\"", "git push"),
            ("env -S 'git push'", "git push"),
            ("env -S'git commit -m x'", "git commit"),
            ("env --split-string='git merge x'", "git merge"),
            ("echo \"$(echo ')' && git push)\"", "git push"),
            ("echo \"$(echo \\) && git push)\"", "git push"),
            ("ksh -c 'git push'", "git push"),
            ("fish -c 'git commit -m x'", "git commit"),
            ("fish --command='git push'", "git push"),
            ("echo 'git push' | bash", "git push"),
            ("echo 'git commit -m x' | sh -s", "git commit"),
            ("bash <<< 'git push'", "git push"),
        ] {
            assert_eq!(call_of(command), call, "{command}");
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
            "bash -c 'npm test'",
            "echo 'git status' | bash",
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
        assert!(chat_shell_refusal("monitor", r#"{"command":"git push"}"#).is_some());
        assert_eq!(
            chat_shell_refusal("run_terminal_command", r#"{"command":"winget list"}"#),
            None
        );
        assert_eq!(
            chat_shell_refusal("run_terminal_command", r#"{"command":"cargo test"}"#),
            None
        );
        assert_eq!(
            chat_shell_refusal("web_search", r#"{"command":"git push"}"#),
            None
        );
        assert_eq!(chat_shell_refusal("run_terminal_command", "not json"), None);
    }

    #[test]
    fn a_command_naming_a_path_inside_a_repo_is_not_refused() {
        for command in [
            "cd /home/user/my-app",
            "cat /home/user/my-app/src/lib.rs",
            "cd ~/my-app && ls",
            "ls $HOME/my-app/src",
            "cat ../my-app/src/lib.rs",
            "tar czf /tmp/a.tgz -C /home/user/my-app .",
        ] {
            assert_eq!(refusal(command), None, "{command}");
        }
    }

    #[test]
    fn a_git_write_aimed_at_a_repo_by_path_is_still_refused() {
        for (command, call) in [
            ("cd /home/user/my-app && git commit -am x", "git commit"),
            ("git -C ~/my-app push origin main", "git push"),
            ("cd ~/my-app; git reset --hard", "git reset"),
        ] {
            assert_eq!(call_of(command), call, "{command}");
        }
    }

    #[test]
    fn flag_forms_dangerous_config_and_encoded_powershell_are_refused() {
        use base64::Engine as _;
        let encoded_push = base64::engine::general_purpose::STANDARD.encode(
            "git push"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        for (command, call) in [
            ("git --git-dir=/tmp/r push", "git push"),
            ("git -C/tmp/r commit -m x", "git commit"),
            ("git -c core.fsmonitor=evil status", "git -c"),
            ("git -c=alias.st=!rm status", "git -c"),
            (
                "git -c credential.https://example.com.helper=!sh status",
                "git -c",
            ),
            ("git -c diff.foo.command=sh diff", "git -c"),
            ("git -c merge.foo.driver=sh status", "git -c"),
            ("git branch -fD main", "git branch"),
            ("git branch --set-upstream-to=origin/main", "git branch"),
            ("git tag -la", "git tag"),
            ("git tag -la v1", "git tag"),
            ("git config --unset=user.name", "git config"),
            (&format!("powershell -enc {encoded_push}"), "git push"),
            (&format!("pwsh -enc:{encoded_push}"), "git push"),
        ] {
            assert_eq!(call_of(command), call, "{command}");
        }
        for allowed in [
            "git -c color.ui=always status",
            "git branch -a",
            "git branch -vv",
        ] {
            assert_eq!(refusal(allowed), None, "{allowed}");
        }
    }
}
