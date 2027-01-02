//! What a project chat's ask is for, beyond building: a review, an
//! investigation, a plan, docs, a commit, or research on the web. Also the
//! everyday ways people ask for a fix ("please correct it").

use nyx_core::talk::TalkStyle;

use super::{
    any_word, care_for, destructive, done_for, is_code_card_work, is_go_on, is_plan_day,
    last_real_ask, mood_of, only_goes_on, points_back, project_work, whole_phrase, words, Brief,
    BriefInput, Intent,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectAsk {
    Review,
    Investigate,
    Plan,
    Docs,
    Commit,
    /// Research outside the project.
    Web,
    Repair,
    /// A change the general rules read as research.
    Work,
}

impl ProjectAsk {
    /// The style that fits this ask. `None` keeps the policy row's.
    pub(crate) fn style(self) -> Option<TalkStyle> {
        Some(match self {
            Self::Review => TalkStyle::CodeReview,
            Self::Investigate => TalkStyle::CodeInvestigate,
            Self::Plan => TalkStyle::CodePlan,
            Self::Docs => TalkStyle::CodeDocs,
            Self::Commit => TalkStyle::CodeCommit,
            Self::Web => TalkStyle::CodeResearch,
            Self::Repair | Self::Work => return None,
        })
    }

    /// Whether the ask builds nothing, so no build or research checklist fits.
    pub(crate) fn builds_nothing(self) -> bool {
        matches!(
            self,
            Self::Review | Self::Investigate | Self::Plan | Self::Docs | Self::Commit
        )
    }

    /// `ruled`, the general rules' Brief, read for this kind of ask.
    pub(super) fn brief(self, input: &BriefInput<'_>, ruled: Option<Brief>) -> Brief {
        let t = input.text.trim().to_lowercase();
        let ws = words(&t);
        let was = ruled.as_ref().map(|b| b.intent);
        let working = was.filter(|i| matches!(i, Intent::Task | Intent::Repair));
        let (intent, domain) = match self {
            Self::Repair => (Intent::Repair, "code"),
            Self::Work => (working.unwrap_or(Intent::Task), "code"),
            Self::Web => (Intent::Research, "web"),
            Self::Docs | Self::Commit => (working.unwrap_or(Intent::Task), "code"),
            Self::Plan => (Intent::Task, "code"),
            // A task otherwise, so the turn keeps the tools work gets.
            Self::Review | Self::Investigate => (
                match was {
                    Some(i @ (Intent::Task | Intent::Repair | Intent::Question)) => i,
                    _ => Intent::Task,
                },
                "code",
            ),
        };
        let care = care_for(intent, false, destructive(&t, &ws), false);
        Brief {
            intent,
            care: ruled.as_ref().map_or(care, |b| care.max(b.care)),
            mood: mood_of(input.text, &ws).into(),
            done: if self.builds_nothing() {
                Vec::new()
            } else {
                done_for(intent, domain)
            },
            domain: domain.into(),
            by: "rules".into(),
            confidence: 100,
        }
    }
}

/// The kind of project ask `input` is, following a go-on line back to the
/// ask it carries on.
pub(crate) fn project_ask(input: &BriefInput<'_>) -> Option<ProjectAsk> {
    if !input.code_project || input.background {
        return None;
    }
    let t = input.text.trim().to_lowercase();
    if !input.recent.is_empty() {
        let ws = words(&t);
        let rest = strip_lead(&t);
        let rest_words = words(rest);
        if only_goes_on(&t, input) {
            // "go ahead" after a plan or a review starts the work.
            return of(last_real_ask(input)?, input)
                .filter(|k| !k.builds_nothing() || is_go_on(&t));
        }
        if points_back(&t, &ws, &rest_words, input) {
            let own = of(&t, input);
            if own.is_some() || orders_change(rest) {
                return own;
            }
            return of(input.recent.last()?, input);
        }
    }
    of(&t, input)
}

const LEADS: &[&str] = &[
    "please",
    "pls",
    "can you",
    "could you",
    "would you",
    "will you",
    "can we",
    "could we",
    "i want you to",
    "i need you to",
    "i'd like you to",
    "i would like you to",
    "help me",
    "let's",
    "lets",
    "now",
    "then",
    "and",
    "also",
    "just",
    "so",
    "hey",
    "ok",
    "okay",
    "go ahead and",
    "go and",
    "quickly",
    "first",
    "next",
    "finally",
    "try to",
];

fn strip_lead(mut t: &str) -> &str {
    loop {
        t = t.trim_start_matches(|c: char| !c.is_alphanumeric());
        let Some(rest) = LEADS.iter().find_map(|l| {
            t.strip_prefix(l)
                .filter(|r| r.starts_with(|c: char| !c.is_alphanumeric()))
        }) else {
            return t;
        };
        t = rest;
    }
}

/// The ask's clauses, without quoted text or code.
fn clauses(t: &str) -> Vec<String> {
    let mut plain = String::with_capacity(t.len());
    let mut quote: Option<char> = None;
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '`' => {
                quote = Some(c);
                plain.push_str(" x ");
            }
            None if c == '.' && chars.peek().is_some_and(|n| n.is_alphanumeric()) => {
                plain.push(c);
            }
            None if matches!(c, '.' | ';' | ',' | ':' | '!' | '?' | '\n') => plain.push('|'),
            None => plain.push(c),
        }
    }
    for join in [
        " and then ",
        " then ",
        " and ",
        " but ",
        " so that i ",
        " & ",
    ] {
        plain = plain.replace(join, "|");
    }
    plain
        .split('|')
        .map(|c| strip_lead(c).trim().to_string())
        .filter(|c| !c.is_empty())
        .collect()
}

const FIX_VERBS: &[&str] = &[
    "fix",
    "repair",
    "resolve",
    "solve",
    "rectify",
    "remedy",
    "mend",
    "unbreak",
    "debug",
    "troubleshoot",
    "hotfix",
    "address",
];

/// Verbs that ask for a fix only beside a described fault.
const WEAK_FIX_VERBS: &[&str] = &["sort", "deal"];

const FAULT_WORDS: &[&str] = &[
    "wrong",
    "wrongly",
    "incorrect",
    "incorrectly",
    "misbehaving",
    "misbehaves",
    "regression",
    "regressed",
    "panics",
    "panicking",
    "panicked",
    "segfault",
    "segfaults",
    "segfaulting",
    "deadlock",
    "deadlocks",
    "deadlocking",
    "glitch",
    "glitchy",
    "glitches",
    "flaky",
    "faulty",
    "buggy",
    "issue",
    "issues",
    "problem",
    "problems",
    "mistake",
    "typo",
    "unexpected",
    "unexpectedly",
    "unresponsive",
    "misaligned",
    "overflows",
    "overflowing",
    "miscalculates",
    "duplicated",
    "duplicates",
    "leaks",
    "leaking",
    "throws",
    "throwing",
    "exception",
    "exceptions",
    "fail",
    "failure",
    "failures",
    "bugs",
    "broken",
    "broke",
    "breaking",
    "breaks",
    "crash",
    "crashes",
    "crashing",
    "error",
    "errors",
    "fails",
    "failed",
    "failing",
    "bug",
    "hangs",
    "stuck",
];

const FAULT_PHRASES: &[&str] = &[
    "doesn't work",
    "does not work",
    "don't work",
    "do not work",
    "isn't working",
    "is not working",
    "aren't working",
    "not working",
    "stopped working",
    "no longer works",
    "no longer work",
    "doesn't compile",
    "does not compile",
    "won't compile",
    "won't build",
    "doesn't build",
    "does not build",
    "won't start",
    "doesn't load",
    "won't load",
    "doesn't show",
    "isn't showing",
    "doesn't save",
    "doesn't update",
    "doesn't return",
    "keeps returning",
    "always returns",
    "never returns",
    "returns nothing",
    "does nothing",
    "nothing happens",
    "instead of",
    "off by one",
    "out of bounds",
    "infinite loop",
    "race condition",
    "times out",
    "timing out",
    "is off",
    "are off",
    "acting up",
    "acting weird",
    "behaving oddly",
    "behaving strangely",
    "supposed to",
    "can't",
    "cannot",
    "won't",
    "doesn't",
    "isn't",
];

/// Faults plain enough that stating one asks for a fix.
const SURE_FAULTS: &[&str] = &[
    "is wrong",
    "are wrong",
    "returns the wrong",
    "returns wrong",
    "gives the wrong",
    "shows the wrong",
    "returns an incorrect",
    "is incorrect",
    "are incorrect",
    "does not work",
    "isn't working",
    "is not working",
    "no longer works",
    "doesn't compile",
    "does not compile",
    "doesn't build",
    "does not build",
    "panics",
    "is panicking",
    "segfaults",
    "off by one",
    "off-by-one",
    "infinite loop",
    "does nothing",
    "is misbehaving",
    "regressed",
];

const FIX_PHRASES: &[&str] = &[
    "sort it out",
    "sort this out",
    "sort that out",
    "sort out",
    "straighten out",
    "straighten it out",
    "iron out",
    "patch it",
    "patch this",
    "patch up",
    "get rid of the bug",
    "make it work",
    "get it working",
    "get this working",
    "make this work",
    "make it right",
    "make it correct",
    "working again",
    "work again",
];

const BUILD_VERBS: &[&str] = &[
    "implement",
    "support",
    "validate",
    "configure",
    "setup",
    "hide",
    "allow",
    "prevent",
    "split",
    "merge",
    "swap",
    "switch",
    "adjust",
    "tweak",
    "rework",
    "simplify",
    "expose",
    "increase",
    "reduce",
    "store",
    "save",
    "hook",
    "connect",
    "deploy",
    "insert",
    "append",
    "wrap",
    "inline",
    "drop",
    "speed",
    "turn",
    "add",
    "create",
    "build",
    "refactor",
    "rename",
    "remove",
    "delete",
    "replace",
    "migrate",
    "upgrade",
    "bump",
    "rewrite",
    "optimize",
    "optimise",
    "improve",
    "change",
    "update",
    "modify",
    "edit",
    "apply",
    "execute",
    "complete",
    "finish",
    "develop",
    "code",
    "wire",
    "integrate",
    "extract",
    "move",
    "convert",
    "extend",
    "introduce",
    "enable",
    "disable",
    "revert",
    "install",
    "write",
    "make",
    "set",
    "clean",
    "port",
    "ship",
    "land",
    "carry",
    "proceed",
    "solve",
    "address",
    "handle",
    "patch",
    "correct",
];

const NO_CHANGE: &[&str] = &[
    "do not change anything",
    "don't change anything",
    "dont change anything",
    "do not change any code",
    "don't change any code",
    "do not change code",
    "don't change code",
    "do not change the code",
    "don't change the code",
    "do not edit anything",
    "don't edit anything",
    "do not edit any",
    "don't edit any",
    "do not modify anything",
    "don't modify anything",
    "do not modify any",
    "don't modify any",
    "do not touch the code",
    "don't touch the code",
    "do not touch anything",
    "don't touch anything",
    "do not fix",
    "don't fix",
    "do not implement",
    "don't implement",
    "do not write any code",
    "don't write any code",
    "do not write code",
    "don't write code",
    "don't code anything",
    "without changing anything",
    "without changing any code",
    "without changing code",
    "without changing the code",
    "without editing anything",
    "without editing code",
    "without editing any",
    "without modifying anything",
    "without modifying any code",
    "without modifying code",
    "without implementing",
    "without fixing",
    "without writing code",
    "without writing any code",
    "no code changes",
    "no changes yet",
    "plan only",
    "only plan",
    "just plan",
    "just a plan",
    "only a plan",
];

const DOC_WORDS: &[&str] = &[
    "readme",
    "docs",
    "documentation",
    "docstring",
    "docstrings",
    "doc",
    "jsdoc",
    "rustdoc",
    "godoc",
    "javadoc",
    "changelog",
    "comment",
    "comments",
    "tutorial",
    "contributing",
];

const DOC_VERBS: &[&str] = &[
    "add",
    "update",
    "write",
    "edit",
    "improve",
    "create",
    "fix",
    "correct",
    "expand",
    "extend",
    "rewrite",
    "revise",
    "draft",
    "fill",
    "refresh",
    "clean",
    "proofread",
    "reword",
    "generate",
];

const LOOK_LEADS: &[&str] = &[
    "investigate",
    "explore",
    "analyze",
    "analyse",
    "examine",
    "inspect",
    "trace",
    "explain",
    "describe",
    "summarize",
    "summarise",
    "diagnose",
    "understand",
    "locate",
    "identify",
    "study",
    "survey",
    "outline",
    "map",
    "compare",
    "find",
    "figure",
    "determine",
    "check",
    "look",
    "dig",
    "walk",
    "show",
    "tell",
    "list",
    "search",
    "scan",
    "profile",
    "benchmark",
    "why",
    "where",
    "how",
    "what",
    "what's",
    "which",
    "who",
    "when",
    "is",
    "are",
    "does",
    "did",
];

/// Objects that place an ask inside the project.
const INSIDE: &[&str] = &[
    "codebase",
    "repo",
    "repository",
    "code",
    "function",
    "functions",
    "method",
    "methods",
    "module",
    "modules",
    "class",
    "classes",
    "file",
    "files",
    "branch",
    "branches",
    "commit",
    "commits",
    "diff",
    "implementation",
    "implementations",
    "callers",
    "usages",
    "usage",
    "handler",
    "handlers",
    "component",
    "components",
    "struct",
    "endpoint",
    "endpoints",
    "tests",
    "test",
    "build",
    "logs",
    "flow",
    "architecture",
    "parser",
    "bug",
    "bugs",
    "error",
    "errors",
    "crash",
    "issue",
    "failure",
    "regression",
    "leak",
    "here",
    "our",
    "my",
    "this",
];

const OUTSIDE: &[&str] = &[
    "online",
    "web",
    "internet",
    "google",
    "stackoverflow",
    "alternatives",
    "alternative",
    "competitors",
    "libraries",
    "frameworks",
    "best",
    "latest",
    "newest",
    "news",
    "pricing",
    "prices",
    "market",
    "industry",
    "popular",
    "recommended",
];

const SOURCE_EXTS: &[&str] = &[
    ".rs", ".py", ".js", ".ts", ".tsx", ".jsx", ".go", ".c", ".h", ".cpp", ".java", ".kt", ".rb",
    ".cs", ".swift", ".php", ".vue", ".svelte", ".toml", ".json", ".yaml", ".yml", ".sh",
];

fn names_source(t: &str) -> bool {
    t.contains("()")
        || t.split_whitespace().any(|w| {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric());
            SOURCE_EXTS
                .iter()
                .any(|e| w.len() > e.len() && w.ends_with(e))
        })
}

fn first(c: &str) -> &str {
    words(c).first().copied().unwrap_or_default()
}

fn starts(c: &str, leads: &[&str]) -> bool {
    leads.iter().any(|l| {
        c.strip_prefix(l)
            .is_some_and(|r| r.is_empty() || r.starts_with(|ch: char| !ch.is_alphanumeric()))
    })
}

fn negated(c: &str) -> bool {
    starts(
        c,
        &[
            "do not", "don't", "dont", "never", "without", "avoid", "no", "not", "leave", "keep",
        ],
    )
}

fn has_fault(t: &str, ws: &[&str]) -> bool {
    any_word(ws, FAULT_WORDS) || whole_phrase(t, FAULT_PHRASES)
}

/// The clause orders a fix.
fn orders_fix(c: &str, faulty: bool) -> bool {
    if negated(c) {
        return false;
    }
    let ws = words(c);
    let lead = ws.first().copied().unwrap_or_default();
    let next = ws.get(1).copied().unwrap_or_default();
    if whole_phrase(c, FIX_PHRASES) {
        return true;
    }
    match lead {
        "address" | "resolve" | "solve" => {
            return faulty
                || any_word(
                    &ws,
                    &[
                        "it",
                        "this",
                        "that",
                        "them",
                        "conflict",
                        "conflicts",
                        "warnings",
                        "feedback",
                        "comments",
                    ],
                )
                || lead == "solve" && !any_word(&ws, &["puzzle", "riddle"]);
        }
        "debug" => return !matches!(next, "mode" | "log" | "logs" | "logging" | "output"),
        "correct" => {
            return faulty
                || matches!(
                    next,
                    "it" | "this" | "that" | "them" | "these" | "those" | "the" | "my" | "our"
                );
        }
        "patch" => return faulty || matches!(next, "it" | "this" | "that" | "up"),
        "make" | "get" => {
            let tail = &ws[1..ws.len().min(10)];
            if matches!(next, "a" | "an") {
                return false;
            }
            if next == "sure" {
                return any_word(tail, &["pass", "passes"]);
            }
            let Some(at) = tail.iter().position(|w| {
                matches!(
                    *w,
                    "work" | "working" | "pass" | "passing" | "compile" | "compiling" | "green"
                )
            }) else {
                return faulty && matches!(next, "it" | "this" | "that" | "them");
            };
            let after = tail.get(at + 1).copied().unwrap_or_default();
            let before = if at > 0 { tail[at - 1] } else { "" };
            let ends = matches!(after, "" | "again" | "properly" | "correctly" | "now");
            return at > 0
                && !matches!(before, "a" | "an" | "the" | "new" | "to")
                && (ends || matches!(tail[at], "pass" | "passing" | "green"));
        }
        "stop" => {
            return ws.len() > 2
                && ws[1..]
                    .iter()
                    .any(|w| w.len() > 5 && w.ends_with("ing") && *w != "using");
        }
        _ => {}
    }
    if FIX_VERBS.contains(&lead) {
        return true;
    }
    faulty && WEAK_FIX_VERBS.contains(&lead)
}

fn plans(c: &str) -> bool {
    let ws = words(c);
    let lead = ws.first().copied().unwrap_or_default();
    let next = ws.get(1).copied().unwrap_or_default();
    match lead {
        "plan" => !matches!(next, "" | "mode" | "is" | "was" | "looks"),
        "brainstorm" | "propose" | "devise" => true,
        "suggest" | "recommend" | "sketch" | "outline" | "design" | "map" => {
            any_word(
                &ws,
                &[
                    "plan",
                    "approach",
                    "strategy",
                    "steps",
                    "way",
                    "architecture",
                    "out",
                    "how",
                    "solution",
                ],
            ) || lead == "sketch"
        }
        "make" | "create" | "write" | "draft" | "draw" | "come" | "give" | "prepare" | "build"
        | "put" | "produce" | "generate" | "lay" | "develop" | "need" | "i" => {
            ws.iter().skip(1).take(5).any(|w| {
                matches!(
                    *w,
                    "plan" | "roadmap" | "proposal" | "strategy" | "approach" | "rfc" | "blueprint"
                )
            }) && (lead != "i" || any_word(&ws, &["need", "want"]))
                && !any_word(
                    &ws,
                    &[
                        "pricing",
                        "subscription",
                        "billing",
                        "payment",
                        "meal",
                        "table",
                        "endpoint",
                        "model",
                        "component",
                        "page",
                    ],
                )
        }
        "how" => {
            matches!(next, "would" | "should")
                || whole_phrase(
                    c,
                    &["how do i", "how can i", "how do we", "how can we", "how to"],
                ) && any_word(
                    &ws,
                    &[
                        "add",
                        "implement",
                        "build",
                        "migrate",
                        "refactor",
                        "approach",
                        "structure",
                        "design",
                    ],
                )
        }
        _ => false,
    }
}

fn reviews(c: &str) -> bool {
    let ws = words(c);
    let lead = ws.first().copied().unwrap_or_default();
    let next = ws.get(1).copied().unwrap_or_default();
    match lead {
        "review" => !matches!(next, "" | "is" | "was" | "button" | "page" | "component"),
        "audit" | "critique" | "proofread" | "assess" | "evaluate" => true,
        "code" | "peer" => next == "review",
        "do" | "perform" | "run" | "give" | "start" | "have" | "get" | "i" => whole_phrase(
            c,
            &[
                "code review",
                "a review",
                "security review",
                "security audit",
                "review helper",
                "reviewer",
                "review my",
                "review this",
                "review the",
                "feedback on",
            ],
        ),
        "look" | "check" | "go" | "scan" | "inspect" | "examine" | "search" | "find" => {
            whole_phrase(
                c,
                &[
                    "for bugs",
                    "for issues",
                    "for problems",
                    "for errors",
                    "for mistakes",
                    "for vulnerabilities",
                    "for regressions",
                    "for security",
                    "any bugs",
                    "any issues",
                    "any problems",
                ],
            ) || (matches!(lead, "look" | "go" | "check")
                && any_word(&ws, &["diff", "pr", "changes", "patch"])
                && !any_word(&ws, &["if", "whether", "why"]))
        }
        "what's" | "what" => whole_phrase(c, &["do you think of", "do you think about"]),
        _ => false,
    }
}

fn commits(c: &str) -> bool {
    let ws = words(c);
    let (lead, next) = match ws.as_slice() {
        ["git", rest @ ..] => (
            rest.first().copied().unwrap_or(""),
            rest.get(1).copied().unwrap_or(""),
        ),
        _ => (
            ws.first().copied().unwrap_or(""),
            ws.get(1).copied().unwrap_or(""),
        ),
    };
    match lead {
        "commit" => !matches!(
            next,
            "is" | "was"
                | "hash"
                | "history"
                | "failed"
                | "fails"
                | "hook"
                | "hooks"
                | "message"
                | "messages"
        ),
        "amend" | "squash" | "rebase" | "stash" => true,
        "cherry" => next == "pick",
        "stage" => any_word(
            &ws,
            &[
                "changes",
                "files",
                "file",
                "all",
                "everything",
                "it",
                "this",
                "these",
            ],
        ),
        "push" => {
            ws.len() == 1
                || any_word(
                    &ws,
                    &[
                        "changes", "branch", "commit", "commits", "it", "this", "origin", "remote",
                        "upstream", "github",
                    ],
                )
        }
        "make" | "create" | "open" | "raise" | "submit" => {
            matches!(ws.get(2).copied(), Some("commit" | "pr")) && matches!(next, "a" | "the")
                || whole_phrase(c, &["pull request", "merge request"])
                    && ws.len() <= 12
                    && !any_word(&ws, &["template", "bot", "command", "button"])
        }
        _ => false,
    }
}

fn documents(c: &str) -> bool {
    let ws = words(c);
    let lead = ws.first().copied().unwrap_or_default();
    if lead == "document" {
        return ws.len() > 1;
    }
    if !DOC_VERBS.contains(&lead) {
        return false;
    }
    // The object comes before "to", "for", "about", "so".
    let object: Vec<&str> = ws[1..]
        .iter()
        .copied()
        .take_while(|w| {
            !matches!(
                *w,
                "to" | "for"
                    | "about"
                    | "so"
                    | "that"
                    | "with"
                    | "on"
                    | "in"
                    | "of"
                    | "describing"
                    | "explaining"
                    | "mentioning"
            )
        })
        .take(6)
        .collect();
    let builds = [
        "feature",
        "system",
        "section",
        "component",
        "endpoint",
        "api",
        "table",
        "model",
        "form",
        "button",
        "box",
        "field",
        "parser",
        "generator",
        "site",
        "server",
        "page",
        "support",
        "thread",
        "threads",
        "count",
        "route",
        "search",
        "ui",
        "service",
        "function",
        "command",
        "toggle",
        "setting",
        "tests",
        "test",
        "script",
        "plugin",
        "app",
    ];
    if any_word(&object, &builds) {
        return false;
    }
    let head = c.split(" to ").next().unwrap_or(c);
    any_word(&object, DOC_WORDS)
        || head
            .split_whitespace()
            .any(|w| w.ends_with(".md") || w.ends_with(".rst"))
        || whole_phrase(
            head,
            &[
                "release notes",
                "user guide",
                "setup guide",
                "migration guide",
                "getting started guide",
            ],
        )
}

fn runs_checks(c: &str) -> bool {
    let ws = words(c);
    matches!(first(c), "run" | "rerun" | "execute")
        && ws.iter().skip(1).take(4).any(|w| {
            matches!(
                *w,
                "test"
                    | "tests"
                    | "suite"
                    | "build"
                    | "lint"
                    | "linter"
                    | "checks"
                    | "check"
                    | "clippy"
                    | "benchmark"
                    | "benchmarks"
                    | "typecheck"
            )
        })
}

fn looks(c: &str) -> bool {
    let ws = words(c);
    let lead = ws.first().copied().unwrap_or_default();
    let next = ws.get(1).copied().unwrap_or_default();
    match lead {
        "map" => next == "out" || any_word(&ws, &["codebase", "dependencies", "flow"]),
        "check" => {
            !matches!(next, "out" | "in") || next == "out" && any_word(&ws, &["why", "how", "what"])
        }
        "tell" => !whole_phrase(
            c,
            &[
                "when done",
                "when it's done",
                "when you're done",
                "when finished",
            ],
        ),
        "write" => any_word(
            &ws,
            &["summary", "report", "explanation", "overview", "analysis"],
        ),
        "find" | "search" | "list" | "show" | "look" | "walk" | "dig" | "figure" => ws.len() > 1,
        "profile" | "benchmark" | "scan" | "trace" | "study" | "survey" => {
            matches!(
                next,
                "the" | "this" | "my" | "our" | "how" | "why" | "where"
            )
        }
        "take" | "have" => whole_phrase(c, &["a look", "a peek"]),
        "give" => whole_phrase(
            c,
            &["overview", "summary", "walkthrough", "tour", "rundown"],
        ),
        "do" => matches!(next, "we" | "you" | "i" | "these" | "those" | "the" | "any"),
        "i" => whole_phrase(
            c,
            &[
                "i want to know",
                "i want to understand",
                "i need to know",
                "i need to understand",
                "i wonder",
                "i'm trying to understand",
            ],
        ),
        _ => LOOK_LEADS.contains(&lead),
    }
}

fn web_research(c: &str, t: &str, ws: &[&str]) -> bool {
    let lead = first(c);
    if whole_phrase(
        t,
        &[
            "search the web",
            "search online",
            "look online",
            "on the web",
            "on the internet",
            "web search",
            "google it",
            "stack overflow",
            "best practices",
            "state of the art",
        ],
    ) || lead == "google"
    {
        return true;
    }
    let asks = matches!(
        lead,
        "research"
            | "compare"
            | "investigate"
            | "find"
            | "look"
            | "search"
            | "explore"
            | "survey"
            | "evaluate"
            | "what"
            | "what's"
            | "which"
    ) || whole_phrase(c, &["do some research", "do research", "some research"]);
    if !asks {
        return false;
    }
    let outside = any_word(ws, OUTSIDE);
    let inside = names_source(t)
        || any_word(ws, &["codebase", "repo", "repository", "our", "my"])
        || whole_phrase(
            t,
            &[
                "this code",
                "the code",
                "this function",
                "this module",
                "this file",
                "this branch",
            ],
        );
    if inside && !any_word(ws, &["online", "web", "internet"]) {
        return false;
    }
    if lead == "research" || whole_phrase(c, &["do some research", "do research"]) {
        return true;
    }
    outside || (lead == "compare" && !any_word(ws, INSIDE))
}

/// The clause orders a change to the code.
fn orders_change(c: &str) -> bool {
    if negated(c) {
        return false;
    }
    let ws = words(c);
    let lead = ws.first().copied().unwrap_or_default();
    let next = ws.get(1).copied().unwrap_or_default();
    match lead {
        "write" => !any_word(
            &ws,
            &[
                "summary",
                "report",
                "up",
                "down",
                "explanation",
                "overview",
                "list",
                "notes",
                "analysis",
                "review",
                "plan",
                "findings",
                "message",
            ],
        ),
        "make" => {
            !matches!(next, "sure" | "a" | "an" | "sense" | "note" | "notes")
                || matches!(next, "a" | "an")
                    && !any_word(
                        &ws,
                        &[
                            "list",
                            "summary",
                            "note",
                            "diagram",
                            "report",
                            "table",
                            "recommendation",
                        ],
                    )
        }
        "create" | "build" | "generate" => !any_word(
            &ws,
            &["summary", "report", "diagram", "overview", "list", "graph"],
        ),
        "run" => !runs_checks(c) && !matches!(next, "through" | "me" | "git" | "grep"),
        "set" => next != "aside",
        "code" => matches!(next, "it" | "this" | "up" | "the" | "a"),
        "finish" | "complete" | "end" => !any_word(
            &ws,
            &[
                "summary",
                "report",
                "recommendation",
                "overview",
                "explanation",
            ],
        ),
        "execute" => !runs_checks(c),
        "address" | "handle" | "patch" | "correct" | "solve" => true,
        "carry" => matches!(next, "out" | "it" | "on"),
        "land" => matches!(next, "it" | "this" | "the"),
        "apply" => !any_word(&ws, &["filter"]),
        "do" => matches!(next, "it" | "this" | "that" | "the"),
        "use" => !any_word(
            &ws,
            &[
                "helper",
                "helpers",
                "subagent",
                "subagents",
                "agent",
                "agents",
                "grep",
                "rg",
                "git",
                "bullets",
                "plain",
            ],
        ),
        "i" | "we" => {
            matches!(next, "need" | "want")
                && !any_word(
                    &ws,
                    &[
                        "know",
                        "understand",
                        "see",
                        "learn",
                        "summary",
                        "overview",
                        "explanation",
                        "review",
                        "plan",
                        "help",
                        "analysis",
                        "list",
                        "report",
                    ],
                )
        }
        "work" => matches!(next, "on" | "through"),
        "start" => !any_word(
            &ws,
            &[
                "helper",
                "helpers",
                "subagent",
                "subagents",
                "agent",
                "review",
                "reviewer",
            ],
        ),
        _ => BUILD_VERBS.contains(&lead) || FIX_VERBS.contains(&lead),
    }
}

fn of(text: &str, input: &BriefInput<'_>) -> Option<ProjectAsk> {
    let t = text.trim().to_lowercase().replace('\u{2019}', "'");
    // Long pasted asks say what they want up front.
    let t: String = t.chars().take(1200).collect();
    let t = t.as_str();
    let ws = words(t);
    if ws.is_empty()
        || !project_work(t, &ws, input)
        || is_plan_day(t)
        || is_code_card_work(t, &ws, input)
        || input.anchor.is_some()
    {
        return None;
    }
    let cs = clauses(t);
    let lead = cs.first()?.as_str();
    let faulty = has_fault(t, &ws);
    let hands_off = whole_phrase(t, NO_CHANGE);
    let fixes = !hands_off && cs.iter().any(|c| orders_fix(c, faulty));

    // "Fix the failing tests. ..." and "Fix the review blockers. ..."
    if orders_fix(lead, faulty) && !documents(lead) && !hands_off {
        return Some(ProjectAsk::Repair);
    }
    // "why is my build so slow?" asks for a fix.
    if any_word(&ws, super::SLOW_WORDS)
        && matches!(first(lead), "why" | "is" | "my" | "the")
        && !hands_off
    {
        return None;
    }

    let kind_of = |c: &str| -> Option<ProjectAsk> {
        if negated(c) {
            None
        } else if plans(c) {
            Some(ProjectAsk::Plan)
        } else if documents(c) {
            Some(ProjectAsk::Docs)
        } else if commits(c) {
            Some(ProjectAsk::Commit)
        } else if web_research(c, t, &ws) {
            Some(ProjectAsk::Web)
        } else if reviews(c) {
            Some(ProjectAsk::Review)
        } else if looks(c) {
            Some(ProjectAsk::Investigate)
        } else {
            None
        }
    };
    let kinds: Vec<Option<ProjectAsk>> = cs.iter().map(|c| kind_of(c)).collect();
    let changes = !hands_off
        && cs.iter().zip(&kinds).any(|(c, k)| {
            k.is_none()
                && (orders_change(c)
                    || matches!(first(c), "code" | "tests" | "implementation" | "the")
                        && any_word(
                            &words(c)[..words(c).len().min(2)],
                            &["code", "implementation", "tests"],
                        )
                        && kinds.contains(&Some(ProjectAsk::Docs)))
        });

    if fixes && !kinds.contains(&Some(ProjectAsk::Docs)) {
        // "Add a retry and make sure the tests pass" builds.
        let builds_first = kinds[0].is_none() && orders_change(lead) && !faulty;
        return (!builds_first).then_some(ProjectAsk::Repair);
    }
    if changes {
        let research =
            any_word(&ws, super::RESEARCH_WORDS) || super::any_phrase(t, super::RESEARCH_PHRASES);
        let ticket = whole_phrase(
            t,
            &[
                "complete the ticket",
                "complete the task",
                "implement the ticket",
                "implement the feature",
                "implement it",
                "implement the fix",
            ],
        );
        return ((research && kinds.iter().any(Option::is_some)) || ticket)
            .then_some(ProjectAsk::Work);
    }
    let has = |k: ProjectAsk| kinds.contains(&Some(k));
    for k in [
        ProjectAsk::Plan,
        ProjectAsk::Docs,
        ProjectAsk::Commit,
        ProjectAsk::Web,
        ProjectAsk::Review,
    ] {
        if has(k) {
            return Some(k);
        }
    }
    if has(ProjectAsk::Investigate) {
        // A question tacked onto a statement ("X should do Y. What ...")
        // is no investigation.
        let led = kinds[0].is_some()
            || cs.iter().zip(&kinds).any(|(c, k)| {
                k.is_some()
                    && (runs_checks(lead)
                        || !matches!(
                            first(c),
                            "what"
                                | "how"
                                | "is"
                                | "are"
                                | "when"
                                | "where"
                                | "which"
                                | "who"
                                | "tell"
                                | "show"
                        ))
            });
        return led.then_some(ProjectAsk::Investigate);
    }
    if cs.iter().any(|c| runs_checks(c)) {
        return Some(ProjectAsk::Investigate);
    }
    if hands_off {
        return Some(if any_word(&ws, &["plan", "approach", "design"]) {
            ProjectAsk::Plan
        } else {
            ProjectAsk::Investigate
        });
    }
    whole_phrase(t, SURE_FAULTS).then_some(ProjectAsk::Repair)
}

/// `ruled`, the general rules' Brief, read as the project ask it is.
pub(super) fn read(input: &BriefInput<'_>, ruled: Option<Brief>) -> Option<Brief> {
    let Some(kind) = project_ask(input) else {
        return ruled;
    };
    let keep = ruled.as_ref().is_some_and(|b| {
        b.intent == Intent::Image
            || (kind == ProjectAsk::Work && matches!(b.intent, Intent::Task | Intent::Repair))
            || (kind == ProjectAsk::Repair && b.intent == Intent::Repair && b.domain == "code")
    });
    if keep {
        ruled
    } else {
        Some(kind.brief(input, ruled))
    }
}

/// The style and whether to skip the playbook for a project turn that ends
/// on evidence. `row` is the policy row's style.
pub(crate) fn project_style(
    input: &BriefInput<'_>,
    brief: &Brief,
    row: Option<TalkStyle>,
) -> (Option<TalkStyle>, bool) {
    let kind = project_ask(input);
    if let Some(style) = kind.and_then(ProjectAsk::style) {
        return (Some(style), kind != Some(ProjectAsk::Web));
    }
    let style = match row {
        // These turns owe no findings card, so the style asks for none.
        Some(TalkStyle::Findings) if brief.domain == "code" => Some(TalkStyle::CodeFix),
        Some(TalkStyle::Summary) if brief.domain == "code" => Some(TalkStyle::CodeInvestigate),
        Some(TalkStyle::Summary) => Some(TalkStyle::CodeResearch),
        other => other,
    };
    (style, false)
}
