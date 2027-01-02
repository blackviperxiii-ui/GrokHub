//! Text in a command that is data: a quoted here-document `cat` writes to
//! a file, an inline script that starts no process, the output of `git
//! rev-parse`, and the command `git bisect run` runs.

use super::*;
use crate::harness::py_script::{self, Inert};

// ---- here-documents ----

/// Programs that may share a command with a here-document kept as data:
/// none runs a file or hands its text on.
const QUIET: &[&str] = &[
    "cd", "mkdir", "touch", "chmod", "cat", "ls", "echo", "wc", "head", "tail", "true", "pwd",
];

/// `command` without the bodies of the quoted here-documents `cat` writes
/// to files, when nothing else in it can run what they hold. `None` when
/// it has no such here-document or any part of it is outside that shape.
pub(in crate::harness) fn without_data_bodies(command: &str) -> Option<String> {
    if !command.contains("<<") || command.contains('\r') {
        return None;
    }
    let mut lines = command.split('\n');
    let mut kept = String::new();
    let mut any = false;
    while let Some(line) = lines.next() {
        let parts = simple_parts(line)?;
        let mut doc = None;
        for (at, part) in parts.iter().enumerate() {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if part.contains("<<") {
                if at + 1 != parts.len() {
                    return None;
                }
                doc = Some(data_doc(part)?);
            } else {
                let head = part.split_whitespace().next()?;
                if !QUIET.contains(&head) || part.contains(['<', '>', '=']) {
                    return None;
                }
            }
        }
        kept.push_str(line);
        kept.push('\n');
        if let Some((end, strip)) = doc {
            loop {
                let body = lines.next()?;
                let seen = if strip {
                    body.trim_start_matches('\t')
                } else {
                    body
                };
                if seen == end {
                    break;
                }
            }
            kept.push_str(&end);
            kept.push('\n');
            any = true;
        }
    }
    any.then_some(kept)
}

/// A line split at `;` and `&&`, when it holds nothing but plain words,
/// quotes closed on the line, and redirections.
fn simple_parts(line: &str) -> Option<Vec<&str>> {
    let b = line.as_bytes();
    let mut parts = Vec::new();
    let (mut start, mut i) = (0, 0);
    let mut quote = None;
    while i < b.len() {
        let ch = b[i];
        match (quote, ch) {
            (_, b'\\' | b'`' | b'$') => return None,
            (Some(q), _) if ch == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(ch),
            (None, b';') => {
                parts.push(&line[start..i]);
                start = i + 1;
            }
            (None, b'&') if b.get(i + 1) == Some(&b'&') => {
                parts.push(&line[start..i]);
                i += 1;
                start = i + 1;
            }
            (None, b'&' | b'|' | b'(' | b')' | b'{' | b'}' | b'#' | b'!' | b'*' | b'?' | b'[') => {
                return None
            }
            _ => {}
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    parts.push(&line[start..]);
    Some(parts)
}

/// `cat > file <<'END'` or `cat <<'END' > file`: the end line and `<<-`.
fn data_doc(part: &str) -> Option<(String, bool)> {
    let spaced = part
        .replace(">>", "\u{1}")
        .replace('>', " > ")
        .replace('\u{1}', " >> ")
        .replace("<<-", "\u{2}")
        .replace("<<", " << ")
        .replace('\u{2}', " <<- ");
    if part.contains(['\u{1}', '\u{2}']) {
        return None;
    }
    // A digit right before `>` names another descriptor.
    let b = part.as_bytes();
    if b.windows(2)
        .any(|w| w[1] == b'>' && w[0] != b'>' && !w[0].is_ascii_whitespace())
    {
        return None;
    }
    let w: Vec<&str> = spaced.split_whitespace().collect();
    let (target, op, end) = match w.as_slice() {
        ["cat", ">" | ">>", target, op @ ("<<" | "<<-"), end]
        | ["cat", op @ ("<<" | "<<-"), end, ">" | ">>", target] => (*target, *op, *end),
        _ => return None,
    };
    let end = ['\'', '"']
        .iter()
        .find_map(|q| end.strip_prefix(*q)?.strip_suffix(*q))?;
    let word = !end.is_empty() && end.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (word && plain_target(target)).then(|| (end.to_string(), op == "<<-"))
}

/// A file named in plain characters that nothing runs by itself.
fn plain_target(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    if lower.is_empty()
        || !lower
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./-+@".contains(c))
        || git_file(target, true)
    {
        return false;
    }
    const ROOTS: &[&str] = &[
        "/dev/",
        "/proc/",
        "/sys/",
        "/etc/",
        "/var/spool/",
        "/usr/",
        "/bin/",
        "/lib/",
    ];
    const PARTS: &[&str] = &[
        ".husky",
        ".githooks",
        "githooks",
        "git-hooks",
        ".git-hooks",
        ".ssh",
        ".config",
        "autostart",
        "systemd",
        "launchagents",
        "launchdaemons",
        "init.d",
        "cron.d",
        "cron.daily",
        "cron.hourly",
        "profile.d",
        "startup",
    ];
    const FILES: &[&str] = &[
        ".bashrc",
        ".bash_profile",
        ".bash_login",
        ".bash_logout",
        ".bash_aliases",
        ".profile",
        ".zshrc",
        ".zshenv",
        ".zprofile",
        ".zlogin",
        ".zlogout",
        ".kshrc",
        ".cshrc",
        ".tcshrc",
        ".envrc",
        ".xprofile",
        ".xinitrc",
        ".xsessionrc",
        ".inputrc",
        "crontab",
    ];
    !ROOTS.iter().any(|r| lower.starts_with(r))
        && !lower.starts_with("//")
        && !lower.split('/').any(|p| PARTS.contains(&p))
        && !FILES.contains(&leaf_of(&lower))
}

// ---- inline scripts ----

/// What the inline script `prog` is given can start, when the script is
/// written out in the command and starts no process of its own choosing.
pub(super) fn inline_script(prog: &str, cmd: &Cmd, args: &[Word]) -> Option<Inert> {
    let literal = |w: &Word| !w.text.contains(HIDDEN) && !w.glob && w.subs.is_empty();
    if cmd.pipe_in || !args.iter().all(literal) {
        return None;
    }
    let text: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
    let python = prog == "py"
        || prog
            .strip_prefix("python")
            .is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'));
    let fed = || match cmd.reads.as_slice() {
        [(w, true)] if literal(w) => Some(w.text.as_str()),
        _ => None,
    };
    let (script, extra): (&str, &[&str]) = match (prog, text.as_slice()) {
        (_, ["-c", script, extra @ ..]) if python && cmd.reads.is_empty() => (script, extra),
        (_, [] | ["-"]) if python => (fed()?, &[]),
        ("node" | "nodejs", ["-e" | "-p" | "--eval" | "--print", script, extra @ ..])
            if cmd.reads.is_empty() =>
        {
            (script, extra)
        }
        ("node" | "nodejs", [] | ["-"]) => (fed()?, &[]),
        ("perl" | "ruby", ["-e", script]) if cmd.reads.is_empty() => (script, &[]),
        _ => return None,
    };
    let mut found = match prog {
        _ if python => py_script::inert(script)?,
        "node" | "nodejs" => node_inert(script)?,
        "perl" => small_inert(script, PERL_WORDS)?,
        _ => small_inert(script, RUBY_WORDS)?,
    };
    for word in extra {
        found.rest.push('\n');
        found.rest.push_str(word);
    }
    Some(found)
}

/// The identifiers in `text`.
fn idents(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .filter(|w| !w.is_empty())
}

const NODE_MODULES: &[&str] = &[
    "fs",
    "fs/promises",
    "path",
    "os",
    "util",
    "crypto",
    "url",
    "zlib",
    "assert",
    "readline",
    "querystring",
    "string_decoder",
    "buffer",
    "events",
    "assert/strict",
    "timers/promises",
];

const NODE_ESCAPES: &[&str] = &[
    "import",
    "eval",
    "Function",
    "constructor",
    "__proto__",
    "prototype",
    "getPrototypeOf",
    "setPrototypeOf",
    "getOwnPropertyDescriptor",
    "getOwnPropertyDescriptors",
    "defineProperty",
    "global",
    "globalThis",
    "GLOBAL",
    "Reflect",
    "Proxy",
    "module",
    "exports",
    "binding",
    "_linkedBinding",
    "dlopen",
    "mainModule",
    "child_process",
    "WebAssembly",
    "Worker",
    "prepareStackTrace",
    "captureStackTrace",
    "runInThisContext",
    "runInNewContext",
    "arguments",
    "caller",
    "callee",
    "with",
    "execSync",
    "execFile",
    "execFileSync",
    "spawn",
    "spawnSync",
    "fork",
    "createRequire",
    "_load",
    "AsyncFunction",
    "GeneratorFunction",
    "ShadowRealm",
];

const NODE_PROCESS: &[&str] = &[
    "argv",
    "env",
    "stdout",
    "stderr",
    "stdin",
    "exit",
    "exitCode",
    "cwd",
    "platform",
    "version",
    "versions",
    "hrtime",
    "memoryUsage",
    "pid",
    "uptime",
    "arch",
];

/// A Node script that starts no process. Every identifier in it counts,
/// in strings too, so no quoting can hide one.
fn node_inert(script: &str) -> Option<Inert> {
    if script.contains("\\u") || script.contains("\\x") {
        return None;
    }
    let mut writes = false;
    let b = script.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let mut i = 0;
    while i < b.len() {
        if !word(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && word(b[i]) {
            i += 1;
        }
        let id = &script[start..i];
        let after = script[i..].trim_start();
        if NODE_ESCAPES.contains(&id) {
            return None;
        }
        match id {
            "require" => {
                let inner = after.strip_prefix('(')?.trim_start();
                let q = inner.chars().next().filter(|q| matches!(q, '\'' | '"'))?;
                let (module, tail) = inner[1..].split_once(q)?;
                let module = module.strip_prefix("node:").unwrap_or(module);
                if !NODE_MODULES.contains(&module) || !tail.trim_start().starts_with(')') {
                    return None;
                }
            }
            "process" => {
                let member = after.strip_prefix('.')?;
                let len = member.bytes().take_while(|c| word(*c)).count();
                if !NODE_PROCESS.contains(&&member[..len]) {
                    return None;
                }
            }
            _ => {}
        }
        writes |= id.starts_with("write")
            || id.starts_with("append")
            || id.starts_with("createWrite")
            || id.starts_with("open")
            || id.starts_with("copyFile")
            || id.starts_with("rename")
            || id.starts_with("cp")
            || id.starts_with("symlink")
            || id.starts_with("link");
    }
    Some(Inert {
        git: Vec::new(),
        writes,
        rest: script.to_string(),
    })
}

const PERL_WORDS: &[&str] = &[
    "print",
    "say",
    "printf",
    "sprintf",
    "join",
    "split",
    "map",
    "grep",
    "sort",
    "reverse",
    "length",
    "my",
    "our",
    "for",
    "foreach",
    "if",
    "else",
    "elsif",
    "unless",
    "while",
    "int",
    "abs",
    "sqrt",
    "uc",
    "lc",
    "ucfirst",
    "lcfirst",
    "substr",
    "index",
    "scalar",
    "keys",
    "values",
    "push",
    "pop",
    "shift",
    "return",
    "sub",
    "and",
    "or",
    "not",
    "x",
    "eq",
    "ne",
    "lt",
    "gt",
    "le",
    "ge",
    "cmp",
    "defined",
    "undef",
    "localtime",
    "time",
    "die",
    "warn",
];

const RUBY_WORDS: &[&str] = &[
    "puts",
    "print",
    "p",
    "pp",
    "map",
    "each",
    "each_with_index",
    "select",
    "reject",
    "sum",
    "reduce",
    "inject",
    "times",
    "upto",
    "downto",
    "to_a",
    "to_s",
    "to_i",
    "to_f",
    "join",
    "split",
    "length",
    "size",
    "count",
    "first",
    "last",
    "sort",
    "reverse",
    "uniq",
    "min",
    "max",
    "round",
    "floor",
    "ceil",
    "abs",
    "upcase",
    "downcase",
    "strip",
    "include",
    "keys",
    "values",
    "if",
    "else",
    "elsif",
    "end",
    "do",
    "unless",
    "while",
    "then",
    "and",
    "or",
    "not",
    "nil",
    "true",
    "false",
    "Math",
    "PI",
    "sqrt",
    "rand",
    "Time",
    "now",
    "Integer",
    "Float",
    "String",
    "Array",
    "Hash",
    "new",
    "format",
    "sprintf",
    "with_index",
    "zip",
];

/// A short Perl or Ruby script made of arithmetic, plain strings and a few
/// known words.
fn small_inert(script: &str, known: &[&str]) -> Option<Inert> {
    let c: Vec<char> = script.chars().collect();
    let mut code = String::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\'' | '"' => {
                i += 1;
                loop {
                    match *c.get(i)? {
                        q if q == ch => break,
                        '\\' if matches!(c.get(i + 1), Some('n' | 't')) => i += 1,
                        '\\' => return None,
                        // Interpolation that can run code.
                        '#' | '@' | '{' | '}' if ch == '"' => return None,
                        _ => {}
                    }
                    i += 1;
                }
                code.push_str(" 0 ");
            }
            '/' => {
                // Division between two numbers only.
                let before = code.trim_end().chars().next_back()?;
                let after = c[i + 1..].iter().find(|c| !c.is_whitespace())?;
                if !before.is_ascii_digit() || !after.is_ascii_digit() {
                    return None;
                }
                code.push(' ');
            }
            '%' => {
                let before = code.trim_end().chars().next_back()?;
                let after = c[i + 1..].iter().find(|c| !c.is_whitespace())?;
                if !before.is_ascii_digit() || !after.is_ascii_digit() {
                    return None;
                }
                code.push(' ');
            }
            _ if ch.is_ascii_alphanumeric() || " \t\n_.,;:+-*()[]{}=$<>!|&".contains(ch) => {
                code.push(ch)
            }
            _ => return None,
        }
        i += 1;
    }
    // `<<` opens a here-document, `&name` and `*name` reach code in Perl,
    // and `::` another package.
    if ["<<", ">>", "::", "->", "<>", "$$", "${", "$(", "$["]
        .iter()
        .any(|bad| code.contains(bad))
    {
        return None;
    }
    let perl = known == PERL_WORDS;
    if perl && (code.contains(['&', '<', '>']) || code.replace("||", "").contains('|')) {
        return None;
    }
    for id in idents(&code) {
        let bare = id.trim_start_matches('$');
        let number = bare.chars().all(|c| c.is_ascii_digit());
        let variable = if perl {
            id.starts_with('$') || bare == "_"
        } else {
            // A short name of the script's own: `x`, `acc`.
            bare.len() <= 3 && bare.chars().all(|c| c.is_ascii_lowercase())
        };
        if !(number || variable || known.contains(&bare)) {
            return None;
        }
    }
    Some(Inert {
        git: Vec::new(),
        writes: false,
        rest: script.to_string(),
    })
}

// ---- git ----

/// `$(git rev-parse …)` gives a hash, a ref's name or a path. rev-parse
/// prints back a word it doesn't know, so each word is a known flag or
/// shaped like a revision.
pub(super) fn rev_parse_output(sub: &str) -> bool {
    const FLAGS: &[&str] = &[
        "--short",
        "--verify",
        "--quiet",
        "-q",
        "--abbrev-ref",
        "--symbolic-full-name",
        "--show-toplevel",
        "--show-prefix",
        "--show-cdup",
        "--git-dir",
        "--absolute-git-dir",
        "--git-common-dir",
        "--is-inside-work-tree",
        "--is-inside-git-dir",
        "--is-bare-repository",
        "--is-shallow-repository",
        "--show-object-format",
    ];
    let words: Vec<&str> = sub.split_whitespace().collect();
    let ["git", "rev-parse", args @ ..] = words.as_slice() else {
        return false;
    };
    !args.is_empty()
        && args.iter().all(|a| {
            if a.starts_with('-') {
                FLAGS.contains(a)
                    || a.strip_prefix("--short=")
                        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            } else {
                a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_./~^@{}-".contains(c))
                    && !text_may_run_git(a, false)
                    && !a.to_ascii_lowercase().contains("git")
            }
        })
}

/// A word with an expansion after a fixed start that makes it a path
/// (`/var/x-$N`, `./$N`, `out/$N`): it can't become an option or a
/// transport such as `ext::`.
pub(super) fn path_with_expansion(arg: &str) -> bool {
    let Some((start, _)) = arg.split_once(HIDDEN) else {
        return false;
    };
    let fixed = start.starts_with('/')
        || start.starts_with("./")
        || start.starts_with("../")
        || start.starts_with("~/")
        || (start.contains('/')
            && start.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
    fixed
        && start
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./~-+".contains(c))
        && !arg.contains("::")
}

/// `git bisect run <command>` may push when `<command>` may. git runs the
/// words as they are, with no shell reading them again.
pub(super) fn bisect_may_push(
    run: &Run,
    args: &[String],
    sets: &[String],
    compiled_in: &dyn Fn(&str) -> bool,
) -> bool {
    let [first, command @ ..] = args else {
        return true;
    };
    let Some(head) = command.first() else {
        return true;
    };
    if first != "run"
        || head.is_empty()
        || head.starts_with('-')
        || !head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./-+".contains(c))
    {
        return true;
    }
    let prog = program_name(leaf_of(head));
    let rest: Vec<&str> = command[1..].iter().map(String::as_str).collect();
    // A shell with no script reads commands from stdin.
    if matches!(
        peel(&prog, &plain_words(&rest), false),
        Peel::Stdin | Peel::Eval
    ) {
        return true;
    }
    let line = command
        .iter()
        .map(|w| format!("'{}'", w.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ");
    let read = read_shell_as(&line, false);
    if read.hidden.is_some() || read.runs.is_empty() {
        return true;
    }
    let mut sets = sets.to_vec();
    sets.extend(read.sets);
    read.runs.into_iter().any(|mut inner| {
        let prog = program_name(leaf_of(&inner.words[0]));
        let rest: Vec<&str> = inner.words[1..].iter().map(String::as_str).collect();
        if matches!(peel(&prog, &plain_words(&rest), false), Peel::Stdin) {
            return true;
        }
        inner.env.extend(run.env.iter().cloned());
        may_push(&inner, &sets, compiled_in)
    })
}

fn plain_words(text: &[&str]) -> Vec<Word> {
    text.iter()
        .map(|t| Word {
            text: t.to_string(),
            ..Word::default()
        })
        .collect()
}

/// `git lfs` verbs that only report.
pub(super) fn lfs_reads(args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        Some("ls-files" | "status" | "env" | "version" | "--version") => true,
        // With a pattern it starts tracking it.
        Some("track") => args.len() == 1,
        _ => false,
    }
}

/// `git maintenance --help`, `git maintenance start --help`: usage only.
pub(super) fn maintenance_help(args: &[String]) -> bool {
    let help = |a: &String| a == "--help" || a == "-h";
    match args {
        [a] => help(a),
        [sub, a] => {
            help(a)
                && matches!(
                    sub.as_str(),
                    "run" | "start" | "stop" | "register" | "unregister"
                )
        }
        _ => false,
    }
}
