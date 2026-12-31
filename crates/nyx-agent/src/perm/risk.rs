// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Read-only commands auto-run. Dangerous commands always prompt.
//! Ambient git config is not scanned; exec-risk flags still fail closed.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvRisk {
    Safe,
    Unvetted,
    Injection,
}

const SAFE_ENV_KEYS: &[&str] = &[
    "CARGO_TERM_COLOR",
    "CARGO_TERM_PROGRESS_WHEN",
    "RUST_LOG",
    "RUST_LOG_STYLE",
    "RUST_BACKTRACE",
    "RUST_TEST_THREADS",
    "RUST_MIN_STACK",
    "NO_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "FORCE_COLOR",
    "COLORTERM",
];

const INJECTION_ENV_KEYS: &[&str] = &[
    "LD_PRELOAD",
    "LD_AUDIT",
    "BASH_ENV",
    "ENV",
    "IFS",
    "PATH",
    "GIT_EXTERNAL_DIFF",
    "GIT_PROXY_COMMAND",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "GIT_EXEC_PATH",
    "GIT_TEMPLATE_DIR",
    "PROMPT_COMMAND",
    // Interpreter start-up hooks: each runs code the command never named.
    "NODE_OPTIONS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "PYTHONHOME",
    "PERL5OPT",
    "PERL5LIB",
    "RUBYOPT",
    "RUBYLIB",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
];

const INJECTION_ENV_PREFIXES: &[&str] = &["LD_", "DYLD_", "GIT_CONFIG"];

const SAFE_GIT: &[&str] = &[
    "status",
    "branch",
    "log",
    "diff",
    "ls-files",
    "show",
    "rev-parse",
    "blame",
    "grep",
    "describe",
    "merge-base",
    "check-ignore",
    "check-attr",
    "cat-file",
    "ls-tree",
    "show-ref",
    "for-each-ref",
    "rev-list",
    "name-rev",
    "count-objects",
    "shortlog",
    "version",
    "help",
];

const GIT_UNSAFE_OPTIONS: &[&str] = &[
    "--filters",
    "--textconv",
    "--output",
    "--ext-diff",
    "--open-files-in-pager",
];

const READONLY_HEADS: &[&str] = &[
    "ls", "dir", "cat", "pwd", "whoami", "uptime", "ps", "head", "tail", "wc", "tr", "cut", "grep",
    "query",
];

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish"];
const DOWNLOADERS: &[&str] = &["curl", "wget", "fetch"];

pub fn env_key_risk(key: &str) -> EnvRisk {
    if SAFE_ENV_KEYS.contains(&key) {
        EnvRisk::Safe
    } else if INJECTION_ENV_KEYS.contains(&key)
        || INJECTION_ENV_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
    {
        EnvRisk::Injection
    } else {
        EnvRisk::Unvetted
    }
}

pub fn program_name(token: &str) -> String {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// A head that runs a system tool, not a file someone left in the workspace:
/// a bare name found on PATH, or a path straight inside a system bin folder
/// (anywhere under Program Files on Windows). `./gh`, `tools/cat` or
/// `/tmp/x/ls` could be anything, so their name earns no read-only pass.
/// Off Windows `c:/windows/system32/cat` is a folder in the workspace.
pub fn trusted_head(token: &str) -> bool {
    if !token.contains(['/', '\\']) {
        return true;
    }
    let path = token.replace('\\', "/").to_ascii_lowercase();
    if path.split('/').any(|part| matches!(part, "." | "..")) {
        return false;
    }
    const BIN: &[&str] = &[
        "/bin/",
        "/sbin/",
        "/usr/bin/",
        "/usr/sbin/",
        "/usr/local/bin/",
        "/opt/homebrew/bin/",
    ];
    const WINDOWS_BIN: &str = "c:/windows/system32/";
    const WINDOWS_TREES: &[&str] = &["c:/program files/", "c:/program files (x86)/"];
    let inside = |dir: &str| {
        path.strip_prefix(dir)
            .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
    };
    BIN.iter().any(|dir| inside(dir))
        || (cfg!(windows)
            && (inside(WINDOWS_BIN) || WINDOWS_TREES.iter().any(|dir| path.starts_with(dir))))
}

pub fn is_dangerous(words: &[String]) -> bool {
    dangerous_at(words, 0)
}

fn dangerous_at(words: &[String], depth: usize) -> bool {
    let Some(head_tok) = words.first() else {
        return false;
    };
    let head = program_name(head_tok);
    let head = head.strip_suffix(".com").unwrap_or(&head).to_string();
    if crate::harness::destructive_head(&head) {
        return true;
    }
    // `reg add HKLM\...` and similar registry writes.
    if head == "reg"
        && words.get(1).is_some_and(|verb| {
            matches!(
                verb.to_ascii_lowercase().as_str(),
                "add" | "delete" | "import" | "restore" | "copy" | "load" | "unload"
            )
        })
    {
        return true;
    }
    if matches!(head.as_str(), "powershell" | "pwsh" | "cmd") {
        return depth > 4 || nested_windows_dangerous(&head, &words[1..], depth + 1);
    }
    if matches!(
        head.as_str(),
        "rm" | "chmod"
            | "chown"
            | "chgrp"
            | "chattr"
            | "pkill"
            | "kill"
            | "killall"
            | "sudo"
            | "doas"
            | "su"
            | "dd"
    ) || head == "mkfs"
        || head.starts_with("mkfs.")
    {
        return true;
    }
    if SHELLS.contains(&head.as_str()) && words.iter().skip(1).any(|word| shell_dash_c(word)) {
        return true;
    }
    if head == "git"
        && (git_has_exec_risk(words) || git_has_push(words) || git_unsafe_query_option(words))
    {
        return true;
    }
    if head == "sort" && sort_compress(words) {
        return true;
    }
    if head == "rg" && rg_pre(words) {
        return true;
    }
    false
}

/// A command run through `powershell`, `pwsh` or `cmd /c`, judged by the
/// head of each inner statement.
fn nested_windows_dangerous(shell: &str, args: &[String], depth: usize) -> bool {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let flag = arg.to_ascii_lowercase();
        if shell == "cmd" {
            if flag.starts_with('/') {
                i += 1;
                continue;
            }
            break;
        }
        if !(flag.starts_with(['-', '/']) && flag.len() > 1) {
            break;
        }
        let flag = format!("-{}", &flag[1..]);
        if flag == "-ec" || "-encodedcommand".starts_with(&flag) {
            // The encoded script can't be read here.
            return true;
        }
        i += if matches!(
            flag.as_str(),
            "-executionpolicy"
                | "-ep"
                | "-ex"
                | "-exec"
                | "-windowstyle"
                | "-w"
                | "-workingdirectory"
                | "-wd"
                | "-configurationname"
                | "-inputformat"
                | "-if"
                | "-outputformat"
                | "-of"
                | "-psconsolefile"
                | "-settingsfile"
                | "-version"
                | "-v"
        ) {
            2
        } else {
            1
        };
    }
    let Some(rest) = args.get(i..) else {
        return false;
    };
    rest.join(" ")
        .split([';', '|', '&', '\n', '\r', '{', '}', '(', ')'])
        .any(|part| {
            let mut inner: Vec<String> = part
                .split_whitespace()
                .map(|w| w.trim_matches(['"', '\'']).to_string())
                .filter(|w| !w.is_empty())
                .collect();
            // `$x = Remove-Item a.txt`
            if inner.len() >= 2 && inner[0].starts_with('$') && inner[1] == "=" {
                inner.drain(..2);
            }
            dangerous_at(&inner, depth)
        })
}

pub fn is_readonly(words: &[String]) -> bool {
    let Some(head_tok) = words.first() else {
        return false;
    };
    if is_dangerous(words) || !trusted_head(head_tok) {
        return false;
    }
    let head = program_name(head_tok);
    if READONLY_HEADS.contains(&head.as_str()) {
        return true;
    }
    // PowerShell Get-* cmdlets only read (Get-Process, Get-ChildItem, …).
    if head.starts_with("get-") {
        return true;
    }
    if head == "sort" {
        return !sort_compress(words) && !sort_writes(words) && !glob_may_add_option(words);
    }
    if head == "uniq" {
        return !uniq_writes(words);
    }
    if head == "date" {
        return !date_sets(words) && !glob_may_add_option(words);
    }
    if head == "hostname" {
        return !hostname_sets(words);
    }
    if head == "rg" {
        return !rg_pre(words) && !glob_may_add_option(words);
    }
    if head_tok == "git" {
        return git_readonly(words);
    }
    if head == "kubectl" {
        return kubectl_reads(words) && !glob_may_add_option(words);
    }
    false
}

pub fn is_downloader(words: &[String]) -> bool {
    words
        .first()
        .is_some_and(|head| DOWNLOADERS.contains(&program_name(head).as_str()))
}

pub fn is_shell_consumer(words: &[String]) -> bool {
    let Some(head) = words.first() else {
        return false;
    };
    if SHELLS.contains(&program_name(head).as_str()) {
        return true;
    }
    words
        .get(1)
        .is_some_and(|next| SHELLS.contains(&program_name(next).as_str()))
        && matches!(program_name(head).as_str(), "sudo" | "doas" | "su")
}

fn shell_dash_c(word: &str) -> bool {
    if word == "--command" || word.starts_with("--command=") {
        return true;
    }
    let Some(rest) = word.strip_prefix('-') else {
        return false;
    };
    if rest.starts_with('-') {
        return false;
    }
    rest.contains('c')
}

fn git_has_push(words: &[String]) -> bool {
    words.iter().skip(1).any(|word| word == "push")
}

pub(crate) fn git_words_are_read_only_query(words: &[String]) -> bool {
    git_readonly(words)
}

pub(crate) fn git_words_have_unsafe_query_option(words: &[String]) -> bool {
    words.first().map(String::as_str) == Some("git") && git_unsafe_query_option(words)
}

fn git_readonly(words: &[String]) -> bool {
    if words.first().map(String::as_str) != Some("git") {
        return false;
    }
    if git_has_exec_risk(words) || git_unsafe_query_option(words) || glob_may_add_option(words) {
        return false;
    }
    if words.len() == 2 && matches!(words[1].as_str(), "--version" | "-v" | "--help" | "-h") {
        return true;
    }
    let Some(idx) = git_verb_index(words) else {
        return false;
    };
    let Some(verb) = words.get(idx) else {
        return false;
    };
    if verb == "branch" {
        return git_branch_lists(&words[idx + 1..]);
    }
    SAFE_GIT.contains(&verb.as_str())
}

/// `git branch` only lists: no name to create, and no flag that deletes,
/// moves, copies, forces or edits a branch. A flag this doesn't know asks.
fn git_branch_lists(args: &[String]) -> bool {
    const LIST_FLAGS: &[&str] = &[
        "-a",
        "-r",
        "-v",
        "-vv",
        "-l",
        "-i",
        "--all",
        "--remotes",
        "--verbose",
        "--list",
        "--show-current",
        "--ignore-case",
        "--no-color",
        "--color",
        "--no-column",
        "--column",
        "--no-abbrev",
        // Its length comes only as `--abbrev=N`, never as the next word.
        "--abbrev",
    ];
    const VALUE_FLAGS: &[&str] = &[
        "--contains",
        "--no-contains",
        "--merged",
        "--no-merged",
        "--points-at",
        "--sort",
        "--format",
        "--color",
        "--column",
        "--abbrev",
    ];
    // `-av`, `-vv`, `-al`: several one-letter listing flags in one word.
    let cluster = |arg: &str| {
        arg.len() > 2
            && !arg.starts_with("--")
            && arg
                .strip_prefix('-')
                .is_some_and(|letters| letters.bytes().all(|b| b"arvli".contains(&b)))
    };
    // List mode counts only when git reads the word as a flag, not as the
    // value of the flag before it.
    let mut lists = false;
    let mut named = false;
    let mut i = 0usize;
    while let Some(arg) = args.get(i).map(String::as_str) {
        i += 1;
        if let Some((flag, _)) = arg.split_once('=') {
            if !VALUE_FLAGS.contains(&flag) {
                return false;
            }
        } else if LIST_FLAGS.contains(&arg) {
            lists |= matches!(arg, "--list" | "-l");
        } else if cluster(arg) {
            lists |= arg.contains('l');
        } else if VALUE_FLAGS.contains(&arg) {
            // The commit, key or format this flag reads.
            i += 1;
        } else if arg.starts_with('-') {
            return false;
        } else {
            named = true;
        }
    }
    // A bare name is a pattern in list mode; without it, a branch to create.
    lists || !named
}

/// `kubectl get`, `logs` or `describe` with only flags that pick or shape
/// what is shown. One that names a config, server, identity or output file
/// asks, and so does a flag this doesn't know.
fn kubectl_reads(words: &[String]) -> bool {
    const FLAGS: &[&str] = &[
        "-A",
        "--all-namespaces",
        "--show-labels",
        "--no-headers",
        "-w",
        "--watch",
        "--timestamps",
        "-p",
        "--previous",
        "--all-containers",
        "--follow",
    ];
    const VALUE_FLAGS: &[&str] = &[
        "-n",
        "--namespace",
        "-o",
        "--output",
        "-l",
        "--selector",
        "--field-selector",
        "-L",
        "--label-columns",
        "--sort-by",
        "-c",
        "--container",
        "--tail",
        "--since",
        "--since-time",
        "--request-timeout",
    ];
    let Some(verb @ ("get" | "logs" | "describe")) = words.get(1).map(String::as_str) else {
        return false;
    };
    let mut i = 2usize;
    while let Some(arg) = words.get(i).map(String::as_str) {
        i += 1;
        if !arg.starts_with('-') {
            continue;
        }
        // `-owide`, `-nkube-system`: the rest of the word is the value.
        let mut letters = arg.chars().skip(1);
        if matches!(letters.next(), Some('n' | 'o' | 'l' | 'L' | 'c')) && letters.next().is_some() {
            continue;
        }
        if let Some((flag, _)) = arg.split_once('=') {
            if !FLAGS.contains(&flag) && !VALUE_FLAGS.contains(&flag) {
                return false;
            }
        } else if VALUE_FLAGS.contains(&arg) {
            // The namespace, format or count this flag reads.
            i += 1;
        } else if !FLAGS.contains(&arg) && !(verb == "logs" && arg == "-f") {
            return false;
        }
    }
    true
}

fn git_unsafe_query_option(words: &[String]) -> bool {
    if words.iter().skip(1).any(|word| {
        let flag = word.split('=').next().unwrap_or(word);
        flag.len() > 2 && GIT_UNSAFE_OPTIONS.iter().any(|full| full.starts_with(flag))
    }) {
        return true;
    }
    // `git grep -O<program>`, also inside a cluster such as `-nO<program>`.
    matches!(git_verb_index(words), Some(idx) if words.get(idx).map(String::as_str) == Some("grep"))
        && words
            .iter()
            .skip(1)
            .any(|word| word.starts_with('-') && !word.starts_with("--") && word.contains('O'))
}

/// The characters that make a word a glob.
pub(crate) const GLOB: &[char] = &['*', '?', '['];

/// The shell fills a glob with file names after this check has read the
/// words, and a clone can carry a file named `-O<program>`, which `git grep`
/// then reads as its pager, or `--pre=<program>`, `--output=<file>` and so
/// on. True when a word before the `--` that ends the options could expand
/// into such an option: one a glob leads (`*`, `?x`, `[a-]*`), or an option
/// whose name holds one (`--o*`, `-n*`). `src/*`, `./*`, `a*` and the value
/// in `--glob=*.rs` only expand to words that start as typed. A `--` right
/// after an option may be that option's value (`git grep -e --`, `git log
/// --author --`), so it ends the options only after a word that can't take
/// one: a word that isn't an option, or one [`leaves_next_word`] knows.
/// The splitter drops quotes, so a quoted glob counts too.
pub(crate) fn glob_may_add_option(words: &[String]) -> bool {
    let may_expand = |word: &str| {
        let name = match word.strip_prefix("--") {
            Some(long) => long.split('=').next().unwrap_or(long),
            None => word.strip_prefix('-').unwrap_or(""),
        };
        word.starts_with(GLOB) || name.contains(GLOB)
    };
    for (i, word) in words.iter().enumerate().skip(1) {
        let prev = words[i - 1].as_str();
        if word == "--" && (!prev.starts_with('-') || leaves_next_word(words, i - 1)) {
            return false;
        }
        if may_expand(word) {
            return true;
        }
    }
    false
}

/// Options that never read the next word as their value: long names
/// without the `--`, one-letter flags (a cluster of them counts too), and
/// whether `-<digits>` is a count.
struct NoValue {
    long: &'static [&'static str],
    short: &'static str,
    count: bool,
}

const GIT_LOG_NO_VALUE: NoValue = NoValue {
    long: &[
        "abbrev",
        "abbrev-commit",
        "all",
        "all-match",
        "author-date-order",
        "basic-regexp",
        "binary",
        "boundary",
        "branches",
        "cached",
        "cc",
        "check",
        "cherry-mark",
        "cherry-pick",
        "children",
        "color",
        "color-words",
        "compact-summary",
        "date-order",
        "decorate",
        "exit-code",
        "extended-regexp",
        "find-copies",
        "find-renames",
        "first-parent",
        "fixed-strings",
        "follow",
        "full-history",
        "full-index",
        "function-context",
        "graph",
        "histogram",
        "ignore-all-space",
        "ignore-blank-lines",
        "ignore-space-at-eol",
        "ignore-space-change",
        "invert-grep",
        "left-right",
        "merges",
        "minimal",
        "name-only",
        "name-status",
        "no-color",
        "no-decorate",
        "no-ext-diff",
        "no-index",
        "no-merges",
        "no-patch",
        "no-prefix",
        "no-renames",
        "no-textconv",
        "numstat",
        "oneline",
        "parents",
        "patch",
        "patience",
        "perl-regexp",
        "pretty",
        "quiet",
        "raw",
        "regexp-ignore-case",
        "relative",
        "remotes",
        "reverse",
        "shortstat",
        "simplify-merges",
        "source",
        "staged",
        "stat",
        "summary",
        "tags",
        "text",
        "topo-order",
        "use-mailmap",
        "walk-reflogs",
        "word-diff",
    ],
    // Not `-n`, `-L`, `-S`, `-G`, `-O`, `-U`, `-I` or `-l`, which read one.
    short: "abBcCDEFgimMpPrRstuwWz",
    count: true,
};

const GIT_GREP_NO_VALUE: NoValue = NoValue {
    long: &[
        "all-match",
        "and",
        "basic-regexp",
        "break",
        "cached",
        "color",
        "column",
        "count",
        "exclude-standard",
        "extended-regexp",
        "files-with-matches",
        "files-without-match",
        "fixed-strings",
        "full-name",
        "function-context",
        "heading",
        "ignore-case",
        "invert-match",
        "line-number",
        "name-only",
        "no-color",
        "no-exclude-standard",
        "no-index",
        "not",
        "null",
        "only-matching",
        "or",
        "perl-regexp",
        "quiet",
        "recurse-submodules",
        "show-function",
        "text",
        "untracked",
        "word-regexp",
    ],
    // Not `-e`, `-f`, `-A`, `-B`, `-C`, `-m` or `-O`.
    short: "acEFGhHiIlLnopPqrvwWz",
    count: true,
};

const GIT_LS_FILES_NO_VALUE: NoValue = NoValue {
    long: &[
        "abbrev",
        "cached",
        "debug",
        "deduplicate",
        "deleted",
        "directory",
        "eol",
        "error-unmatch",
        "exclude-standard",
        "full-name",
        "ignored",
        "killed",
        "modified",
        "no-empty-directory",
        "others",
        "recurse-submodules",
        "resolve-undo",
        "sparse",
        "stage",
        "unmerged",
    ],
    // Not `-x` or `-X`.
    short: "cdfikmostuvz",
    count: false,
};

const GIT_STATUS_NO_VALUE: NoValue = NoValue {
    long: &[
        "ahead-behind",
        "branch",
        "column",
        "find-renames",
        "ignore-submodules",
        "ignored",
        "long",
        "no-ahead-behind",
        "no-column",
        "no-renames",
        "null",
        "porcelain",
        "renames",
        "short",
        "show-stash",
        "untracked-files",
        "verbose",
    ],
    short: "bsuvz",
    count: false,
};

const SORT_NO_VALUE: NoValue = NoValue {
    long: &[
        "check",
        "debug",
        "dictionary-order",
        "general-numeric-sort",
        "human-numeric-sort",
        "ignore-case",
        "ignore-leading-blanks",
        "ignore-nonprinting",
        "merge",
        "month-sort",
        "numeric-sort",
        "random-sort",
        "reverse",
        "stable",
        "unique",
        "version-sort",
        "zero-terminated",
    ],
    // Not `-k`, `-t`, `-o`, `-S` or `-T`.
    short: "bcCdfghimMnrRsuVz",
    count: false,
};

const RG_NO_VALUE: NoValue = NoValue {
    long: &[
        "byte-offset",
        "case-sensitive",
        "column",
        "count",
        "count-matches",
        "files",
        "files-with-matches",
        "files-without-match",
        "fixed-strings",
        "follow",
        "heading",
        "hidden",
        "ignore-case",
        "invert-match",
        "json",
        "line-number",
        "line-regexp",
        "multiline",
        "no-filename",
        "no-heading",
        "no-ignore",
        "no-line-number",
        "null",
        "only-matching",
        "pcre2",
        "quiet",
        "smart-case",
        "stats",
        "text",
        "trim",
        "unrestricted",
        "vimgrep",
        "with-filename",
        "word-regexp",
    ],
    // Not `-e`, `-f`, `-g`, `-t`, `-T`, `-A`, `-B`, `-C`, `-m`, `-M`, `-j`,
    // `-E`, `-r` or `-d`.
    short: "acFHiIlLnNopPqsSuUvwxz",
    count: false,
};

/// Whether the option at `at` leaves the next word alone: a `--name=value`,
/// or an option the command's [`NoValue`] table lists (`git log --oneline`,
/// `git diff --stat`, `git log -p`, `git log -5`). Any other option may
/// read it (`git grep -e`, `git log --author`, `sort -k`), and so may a
/// long name the parser expands from a prefix (`git grep --max-d`). For
/// git the table is the verb's, and only after the verb.
fn leaves_next_word(words: &[String], at: usize) -> bool {
    let Some(word) = words.get(at).map(String::as_str) else {
        return false;
    };
    if word.starts_with("--") && word.contains('=') {
        return true;
    }
    let Some(head) = words.first() else {
        return false;
    };
    let table = match program_name(head).as_str() {
        "git" => match git_verb_index(words) {
            Some(verb) if verb < at => match words[verb].as_str() {
                "log" | "show" | "diff" => &GIT_LOG_NO_VALUE,
                "grep" => &GIT_GREP_NO_VALUE,
                "ls-files" => &GIT_LS_FILES_NO_VALUE,
                "status" => &GIT_STATUS_NO_VALUE,
                _ => return false,
            },
            _ => return false,
        },
        "sort" => &SORT_NO_VALUE,
        "rg" => &RG_NO_VALUE,
        _ => return false,
    };
    if let Some(name) = word.strip_prefix("--") {
        return table.long.contains(&name);
    }
    let letters = word.strip_prefix('-').unwrap_or("");
    !letters.is_empty()
        && (letters.chars().all(|c| table.short.contains(c))
            || (table.count && letters.bytes().all(|b| b.is_ascii_digit())))
}

fn git_verb_index(words: &[String]) -> Option<usize> {
    let mut i = 1usize;
    loop {
        let tok = words.get(i).map(String::as_str)?;
        if tok == "-" || tok == "--" {
            return None;
        }
        if !tok.starts_with('-') {
            return Some(i);
        }
        // Any folder but `.` may hold a repository of its own (a bare one
        // is plain files a clone can carry), whose config names programs a
        // read runs: a text conversion, a signature check, an fsmonitor.
        if tok == "-C" {
            if words.get(i + 1).map(String::as_str) != Some(".") {
                return None;
            }
            i += 2;
            continue;
        }
        if tok.starts_with("-C") && !tok.starts_with("--") && tok.len() > 2 {
            if tok != "-C." {
                return None;
            }
            i += 1;
            continue;
        }
        if tok == "--no-pager" || tok == "-P" {
            i += 1;
            continue;
        }
        return None;
    }
}

fn long_prefix(flag: &str, full: &str, min_len: usize) -> bool {
    flag.starts_with("--")
        && flag.len() >= min_len
        && full.starts_with(flag)
        && flag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn git_has_exec_risk(words: &[String]) -> bool {
    let mut i = 1usize;
    while i < words.len() {
        let Some(tok) = words.get(i).map(String::as_str) else {
            break;
        };
        if tok == "--" || !tok.starts_with('-') || tok == "-" {
            return false;
        }
        if tok == "-c"
            || (tok.starts_with("-c") && tok.len() > 2 && !tok.starts_with("--"))
            || tok == "--config-env"
            || tok.starts_with("--config-env=")
            || long_prefix(
                tok.split_once('=').map(|(f, _)| f).unwrap_or(tok),
                "--config-env",
                4,
            )
            || tok == "--git-dir"
            || tok.starts_with("--git-dir=")
            || tok == "--work-tree"
            || tok.starts_with("--work-tree=")
            || long_prefix(
                tok.split_once('=').map(|(f, _)| f).unwrap_or(tok),
                "--git-dir",
                4,
            )
            || long_prefix(
                tok.split_once('=').map(|(f, _)| f).unwrap_or(tok),
                "--work-tree",
                4,
            )
        {
            return true;
        }
        if tok.starts_with("-C") && !tok.starts_with("--") && tok.len() > 2 {
            i += 1;
            continue;
        }
        if !tok.contains('=') && git_option_takes_value(tok) && words.get(i + 1).is_some() {
            i += 1;
        }
        i += 1;
    }
    false
}

fn git_option_takes_value(tok: &str) -> bool {
    matches!(
        tok,
        "-C" | "-c"
            | "--git-dir"
            | "--work-tree"
            | "--namespace"
            | "--super-prefix"
            | "--exec-path"
            | "--list-cmds"
            | "--attr-source"
            | "--config-env"
    ) || long_prefix(tok, "--config-env", 4)
        || long_prefix(tok, "--git-dir", 4)
        || long_prefix(tok, "--work-tree", 4)
        || long_prefix(tok, "--namespace", 7)
        || long_prefix(tok, "--super-prefix", 8)
        || long_prefix(tok, "--exec-path", 7)
        || long_prefix(tok, "--list-cmds", 7)
        || long_prefix(tok, "--attr-source", 8)
}

fn sort_compress(words: &[String]) -> bool {
    for word in words.iter().skip(1) {
        if word == "--" {
            break;
        }
        if word == "--compress-program" || word.starts_with("--compress-program=") {
            return true;
        }
        let flag = word
            .split_once('=')
            .map(|(f, _)| f)
            .unwrap_or(word.as_str());
        if long_prefix(flag, "--compress-program", 4) {
            return true;
        }
    }
    false
}

/// `sort -o FILE` (also `-uo FILE`, `--output=FILE`) writes FILE.
fn sort_writes(words: &[String]) -> bool {
    // Windows `sort.exe /O FILE` (any start of `/OUTPUT`). It has no `--`.
    if words.iter().skip(1).any(|word| {
        let lower = word.to_ascii_lowercase();
        lower.len() >= 2 && "/output".starts_with(&lower)
    }) {
        return true;
    }
    for word in words.iter().skip(1) {
        if word == "--" {
            break;
        }
        let flag = word
            .split_once('=')
            .map(|(f, _)| f)
            .unwrap_or(word.as_str());
        if long_prefix(flag, "--output", 3) {
            return true;
        }
        if word.starts_with('-') && !word.starts_with("--") && word.contains('o') {
            return true;
        }
    }
    false
}

/// `uniq IN OUT` writes OUT: a second file name means it is not a read,
/// and any glob can expand to two.
fn uniq_writes(words: &[String]) -> bool {
    if words.iter().skip(1).any(|word| word.contains(GLOB)) {
        return true;
    }
    let mut files = 0usize;
    let mut i = 1usize;
    let mut only_files = false;
    while let Some(word) = words.get(i).map(String::as_str) {
        i += 1;
        if only_files || !word.starts_with('-') || word == "-" {
            files += 1;
        } else if word == "--" {
            only_files = true;
        } else if matches!(word, "-f" | "-s" | "-w")
            || long_prefix(word, "--skip-fields", 8)
            || long_prefix(word, "--skip-chars", 8)
            || long_prefix(word, "--check-chars", 4)
        {
            // The count this flag reads.
            i += 1;
        }
    }
    files > 1
}

/// `date -s`, `--set` or a bare time (`date 010112002030`) sets the clock.
fn date_sets(words: &[String]) -> bool {
    let mut i = 1usize;
    while let Some(word) = words.get(i).map(String::as_str) {
        i += 1;
        if word.starts_with('+') {
            continue;
        }
        if !word.starts_with('-') {
            return true;
        }
        if matches!(word, "--date" | "--file" | "--reference") {
            // The time or file this flag reads.
            i += 1;
        } else if word.starts_with("--") {
            let flag = word.split_once('=').map(|(f, _)| f).unwrap_or(word);
            if long_prefix(flag, "--set", 3) {
                return true;
            }
        } else {
            for (at, letter) in word.bytes().enumerate().skip(1) {
                match letter {
                    b's' => return true,
                    // The rest of the word, or the next one, is its value.
                    b'd' | b'f' | b'r' => {
                        if at + 1 == word.len() {
                            i += 1;
                        }
                        break;
                    }
                    b'I' => break,
                    _ => {}
                }
            }
        }
    }
    false
}

/// `hostname NAME`, `-F FILE` and `-b` set the name. The rest only print it.
fn hostname_sets(words: &[String]) -> bool {
    const PRINTS: &[&str] = &[
        "--alias",
        "--all-fqdns",
        "--all-ip-addresses",
        "--domain",
        "--fqdn",
        "--long",
        "--ip-address",
        "--short",
        "--yp",
        "--nis",
    ];
    words.iter().skip(1).any(|word| {
        if word.starts_with("--") {
            return !PRINTS.contains(&word.as_str());
        }
        !word.strip_prefix('-').is_some_and(|letters| {
            !letters.is_empty() && letters.bytes().all(|b| b"aAdfiIsy".contains(&b))
        })
    })
}

fn rg_pre(words: &[String]) -> bool {
    words.iter().skip(1).any(|word| {
        word == "--pre"
            || word.starts_with("--pre=")
            || word == "--hostname-bin"
            || word.starts_with("--hostname-bin=")
            || word == "--pre-glob"
            || word.starts_with("--pre-glob=")
    })
}

#[cfg(test)]
mod powershell_risk_tests {
    use super::*;

    fn words(command: &str) -> Vec<String> {
        command.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn powershell_destructive_cmdlets_are_dangerous_and_never_read_only() {
        for command in [
            "Remove-Item C:\\work\\a.txt -Recurse",
            "REMOVE-ITEM a.txt",
            "Microsoft.PowerShell.Management\\Remove-Item a.txt",
            "Set-Content a.txt hello",
            "Add-Content a.txt hello",
            "Clear-Content a.txt",
            "Stop-Process -Name notepad",
            "Move-Item a.txt b.txt",
            "Out-File a.txt",
            "Set-ItemProperty HKCU:\\Software\\x a 1",
            "Format-Volume -DriveLetter D",
            "Stop-Computer",
            "del a.txt",
            "ri a.txt",
        ] {
            let w = words(command);
            assert!(is_dangerous(&w), "{command}");
            assert!(!is_readonly(&w), "{command}");
            let facts = crate::perm::split::analyze_with(command, true);
            assert!(facts.dangerous, "{command}: {facts:?}");
        }
        for inner in [
            "Get-ChildItem; Remove-Item a.txt",
            "Get-Process | Stop-Process",
            "$x = Set-Content a.txt hello",
        ] {
            let w = vec![
                "pwsh".into(),
                "-NoProfile".into(),
                "-Command".into(),
                inner.into(),
            ];
            assert!(is_dangerous(&w), "{inner}");
        }
        let cmd = vec!["cmd.exe".into(), "/c".into(), "del".into(), "a.txt".into()];
        assert!(is_dangerous(&cmd));
    }

    #[test]
    fn powershell_reads_and_mentions_of_writers_stay_read_only() {
        for command in [
            "Get-ChildItem",
            "Get-Content Remove-Item",
            "Get-Process",
            "ls",
        ] {
            let w = words(command);
            assert!(!is_dangerous(&w), "{command}");
            assert!(is_readonly(&w), "{command}");
        }
        let w = vec![
            "powershell".into(),
            "-Command".into(),
            "Get-ChildItem".into(),
        ];
        assert!(!is_dangerous(&w));
    }
}
