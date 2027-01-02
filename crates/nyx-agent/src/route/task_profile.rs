//! One reading of a user turn for the local-first router: what kind of work
//! it is, how hard, what it needs and how it relates to the turn before.
//!
//! [`profile`] combines the readers the router already has ([`ask`],
//! [`action_intent`], [`light_start`], [`cost_aware`] and the turn brief)
//! with everyday phrasing those miss. It is pure and keeps no text. The
//! legacy readers are unchanged, so routes without a local model are too.
//!
//! A continuation or an acknowledgement carries the active task's profile. A
//! correction carries it too, unless its own words show the task was misread.

use std::time::Duration;

pub use nyx_core::local_facts::routing::{Domain, Level};

use super::action_intent::{self, ActionKind, Errand};
use super::ask::{self, AskContext, AskKind, AskRead, Stakes};
use super::{cost_aware, ladder, light_start, local_triage};
use crate::brain::{self, Brief, BriefInput, Care, Intent};

/// Stable id, as in the `domain:<id>` rule.
pub fn domain_id(d: Domain) -> &'static str {
    match d {
        Domain::Chat => "chat",
        Domain::Writing => "writing",
        Domain::Agentic => "agentic",
        Domain::Code => "code",
        Domain::Reasoning => "reasoning",
        Domain::LongContext => "long_context",
    }
}

pub fn parse_domain(s: &str) -> Option<Domain> {
    Domain::ALL.into_iter().find(|d| domain_id(*d) == s)
}

pub const LEVELS: [Level; 4] = [Level::Light, Level::Standard, Level::Heavy, Level::Extreme];

/// Stable id, as in the `level:<id>` rule.
pub fn level_id(l: Level) -> &'static str {
    match l {
        Level::Light => "light",
        Level::Standard => "standard",
        Level::Heavy => "heavy",
        Level::Extreme => "extreme",
    }
}

pub fn parse_level(s: &str) -> Option<Level> {
    LEVELS.into_iter().find(|l| level_id(*l) == s)
}

/// One level up, at most extreme.
pub fn harder(l: Level) -> Level {
    match l {
        Level::Light => Level::Standard,
        Level::Standard => Level::Heavy,
        Level::Heavy | Level::Extreme => Level::Extreme,
    }
}

/// How a turn relates to the task before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Relation {
    #[default]
    New,
    Continuation,
    Acknowledgement,
    Correction,
}

impl Relation {
    pub fn id(self) -> &'static str {
        match self {
            Relation::New => "new",
            Relation::Continuation => "continuation",
            Relation::Acknowledgement => "acknowledgement",
            Relation::Correction => "correction",
        }
    }
}

/// What a wrong answer could cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Risk {
    Money,
    Health,
    Legal,
    Security,
    Destructive,
}

impl Risk {
    pub fn id(self) -> &'static str {
        match self {
            Risk::Money => "money",
            Risk::Health => "health",
            Risk::Legal => "legal",
            Risk::Security => "security",
            Risk::Destructive => "destructive",
        }
    }
}

/// What the serving model must be able to do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Needs {
    pub tools: bool,
    pub vision: bool,
    /// Tokens the task would like at once, reply room and any earlier
    /// history it asks about included.
    pub min_context: u64,
    /// Tokens of that which compaction can't shrink: the message and its
    /// attachments.
    pub content: u64,
    pub structured: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaskProfile {
    pub domain: Domain,
    pub level: Level,
    pub needs: Needs,
    pub relation: Relation,
    pub risk: Option<Risk>,
    /// The person asked for the strongest model ("think hard").
    pub strongest: bool,
    /// 0 to 100: how sure the rules are of the domain.
    pub confidence: u8,
    /// A model placed what the rules weren't sure of.
    pub triaged: bool,
}

/// Under this confidence the rules weren't sure.
pub const SURE: u8 = 50;

impl TaskProfile {
    /// Small talk: never worth an online fallback.
    pub fn casual(&self) -> bool {
        self.domain == Domain::Chat && self.level == Level::Light && self.risk.is_none()
    }

    pub fn uncertain(&self) -> bool {
        self.confidence < SURE && self.relation == Relation::New && !self.triaged
    }

    /// Rule ids for the route record.
    pub fn rules(&self) -> Vec<String> {
        let mut out = vec![
            format!("domain:{}", domain_id(self.domain)),
            format!("level:{}", level_id(self.level)),
            format!("relation:{}", self.relation.id()),
        ];
        if let Some(r) = self.risk {
            out.push(format!("risk:{}", r.id()));
        }
        if self.strongest {
            out.push("profile:strongest".into());
        }
        if self.triaged {
            out.push("profile:triaged".into());
        }
        out
    }
}

/// Everything [`profile`] reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct Input<'a> {
    pub text: &'a str,
    /// The profile of the turn before in this chat.
    pub previous: Option<&'a TaskProfile>,
    /// Earlier user messages, oldest first.
    pub prior_user: &'a [String],
    /// The turn brief. `None` computes one from the words.
    pub brief: Option<&'a Brief>,
    /// Tokens of earlier history in the prompt.
    pub history_tokens: u64,
    /// Tokens of attached documents the turn has to read.
    pub doc_tokens: u64,
    pub images: u32,
    pub planned_tools: u32,
    pub structured: bool,
    /// The chat is bound to a code project.
    pub project: bool,
}

/// A pasted or attached text this long is a long-context task.
pub const LONG_TOKENS: u64 = 3_000;

/// The profile of one turn.
pub fn profile(input: &Input<'_>) -> TaskProfile {
    let own = ask::own_words(input.text).trim();
    let seen = excerpt(own);
    let t = Text::new(&seen);
    let pasted = crate::tokens::estimate_tokens(own);
    let fresh = read_fresh(input, &t, pasted);
    let Some(prev) = input.previous else {
        return fresh.profile;
    };
    let relation = relate(input, &t, &fresh, prev);
    let mut out = match relation {
        Relation::New => return fresh.profile,
        Relation::Continuation | Relation::Acknowledgement => TaskProfile {
            risk: prev.risk.or(fresh.profile.risk),
            strongest: prev.strongest || fresh.profile.strongest,
            needs: Needs {
                vision: input.images > 0,
                tools: prev.needs.tools || input.planned_tools > 0,
                structured: prev.needs.structured || input.structured,
                min_context: prev.needs.min_context,
                content: prev.needs.content,
            },
            ..*prev
        },
        Relation::Correction => {
            let now = fresh.profile;
            let misread = fresh.clear
                && now.domain != prev.domain
                && now.domain != Domain::Chat
                && (prev.domain == Domain::Chat || prev.confidence < SURE || t.count >= 12);
            let base = if misread { now } else { *prev };
            let floor = if base.domain == Domain::Chat {
                base.level
            } else {
                base.level.max(Level::Standard)
            };
            TaskProfile {
                level: if misread {
                    floor.max(prev.level)
                } else {
                    floor
                },
                needs: Needs {
                    vision: input.images > 0,
                    tools: base.needs.tools || input.planned_tools > 0,
                    structured: base.needs.structured || input.structured,
                    min_context: base.needs.min_context.max(prev.needs.min_context),
                    content: base.needs.content.max(prev.needs.content),
                },
                risk: now.risk.or(prev.risk),
                strongest: prev.strongest || now.strongest,
                ..base
            }
        }
    };
    out.relation = relation;
    out
}

/// [`profile`], with an unsure reading put to the warm local model for at
/// most [`local_triage::PROFILE_CAP`].
pub fn profile_live(input: &Input<'_>) -> TaskProfile {
    let p = profile(input);
    if !p.uncertain() || input.images > 0 {
        return p;
    }
    settle(p, local_triage::triage_profile(ask::own_words(input.text)))
}

/// [`profile_live`] with the model's answer coming from `model`.
pub fn profile_with<F>(input: &Input<'_>, cap: Duration, model: F) -> TaskProfile
where
    F: FnOnce(String) -> Result<String, String> + Send + 'static,
{
    let p = profile(input);
    if !p.uncertain() || input.images > 0 {
        return p;
    }
    let prompt = local_triage::profile_prompt(ask::own_words(input.text));
    settle(p, local_triage::run_profile(cap, move || model(prompt)))
}

/// The rules' profile with a model's answer applied. No answer changes nothing.
pub fn settle(p: TaskProfile, answer: Option<(Domain, Level)>) -> TaskProfile {
    let Some((domain, level)) = answer.filter(|_| p.uncertain()) else {
        return p;
    };
    let mut level = level.min(Level::Heavy);
    if p.risk.is_some() {
        level = level.max(p.level);
    }
    let mut needs = p.needs;
    needs.tools |= domain == Domain::Agentic;
    needs.min_context = needs.min_context.saturating_sub(room(p.level)) + room(level);
    TaskProfile {
        domain,
        level,
        needs,
        confidence: 60,
        triaged: true,
        ..p
    }
}

// ---------------------------------------------------------------- text

/// A long paste is judged by its opening and closing lines.
fn excerpt(text: &str) -> String {
    if text.len() <= 4_000 {
        return text.to_string();
    }
    let head: String = text.chars().take(2_000).collect();
    let tail: Vec<char> = text.chars().rev().take(800).collect();
    format!("{head}\n{}", tail.into_iter().rev().collect::<String>())
}

struct Text {
    raw: String,
    lower: String,
    /// Lowercase words joined by single spaces, padded at both ends.
    padded: String,
    words: Vec<String>,
    /// Index of the first word after polite openers.
    start: usize,
    count: usize,
}

impl Text {
    fn new(raw: &str) -> Self {
        let lower = raw.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'");
        let words: Vec<String> = lower
            .split(|c: char| !(c.is_alphanumeric() || c == '\''))
            .map(|w| w.trim_matches('\''))
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect();
        let refs: Vec<&str> = words.iter().map(String::as_str).collect();
        let start = words.len() - action_intent::request_words(&refs).len();
        Text {
            raw: raw.to_string(),
            padded: format!(" {} ", words.join(" ")),
            count: raw.split_whitespace().count(),
            lower,
            words,
            start,
        }
    }

    fn first(&self) -> &str {
        self.words.get(self.start).map_or("", String::as_str)
    }

    fn opens(&self, set: &str) -> bool {
        let f = self.first();
        set.split_whitespace().any(|w| w == f)
    }

    fn opens_with(&self, phrases: &[&str]) -> bool {
        let rest = self.words[self.start..].join(" ");
        phrases
            .iter()
            .any(|p| rest == *p || rest.strip_prefix(p).is_some_and(|r| r.starts_with(' ')))
    }

    /// Distinct words of `set` present. A trailing `*` matches a prefix.
    fn n(&self, set: &str) -> usize {
        set.split_whitespace()
            .filter(|cue| match cue.strip_suffix('*') {
                Some(pre) => self.words.iter().any(|w| w.starts_with(pre)),
                None => self.words.iter().any(|w| w == cue),
            })
            .count()
    }

    fn has(&self, set: &str) -> bool {
        set.split_whitespace()
            .any(|cue| match cue.strip_suffix('*') {
                Some(pre) => self.words.iter().any(|w| w.starts_with(pre)),
                None => self.words.iter().any(|w| w == cue),
            })
    }

    fn says(&self, phrases: &[&str]) -> usize {
        phrases
            .iter()
            .filter(|p| self.padded.contains(&format!(" {p} ")))
            .count()
    }

    fn said(&self, phrases: &[&str]) -> bool {
        self.says(phrases) > 0
    }

    fn bare(&self) -> &str {
        self.padded.trim()
    }

    fn question(&self) -> bool {
        self.raw.trim_end().ends_with('?')
            || self
                .opens("what what's whats who when where which why how is are do does did should")
    }

    fn numbers(&self) -> usize {
        self.raw
            .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':'))
            .filter(|w| w.chars().any(|c| c.is_ascii_digit()))
            .count()
    }

    /// The largest number written before a word starting with `unit`.
    fn amount(&self, unit: &str) -> u64 {
        let joined = self.lower.replace(',', "");
        let w: Vec<&str> = joined
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        w.windows(2)
            .filter(|p| p[1].starts_with(unit))
            .filter_map(|p| match p[0].strip_suffix('k') {
                Some(k) => k.parse::<u64>().ok().map(|n| n.saturating_mul(1_000)),
                None => p[0].parse().ok(),
            })
            .max()
            .unwrap_or(0)
    }

    fn clauses(&self) -> usize {
        self.lower.matches(',').count()
            + self.lower.matches(';').count()
            + self.padded.matches(" and ").count()
            + self.padded.matches(" then ").count()
    }
}

// ---------------------------------------------------------------- cues

const LANGS: &str = "python rust javascript typescript java kotlin swift golang ruby php perl \
    lua scala haskell elixir csharp sql html css jsx tsx bash zsh powershell regex regexp \
    react vue angular svelte django flask fastapi rails nodejs nextjs \
    tailwind jquery numpy pandas pytorch tensorflow tokio serde asyncio pytest jest vitest \
    mocha webpack vite eslint clippy cargo npm pnpm pip gradle maven cmake gcc";
const CODE_STRONG: &str = "code codebase coding refactor* debug* debugger compile compiler \
    compiles compiling regex api apis sdk cli dockerfile docker kubernetes kubectl git github \
    gitlab repo repository monorepo middleware endpoint endpoints backend frontend fullstack \
    microservice* segfault segfaults stacktrace traceback mutex mutexes semaphore \
    deadlock deadlocks concurrency async await recursion recursive memoization polymorphism \
    linter lint lru graphql oauth jwt crud orm webpack boolean integer enum struct structs \
    hashmap hashtable nullptr undefined nan chmod sudo grep awk sed curl json yaml toml \
    stdout stderr stdin localhost http https tcp websocket websockets lambda closures \
    generics monad algorithm algorithms leetcode unittest unittests hotfix changelog \
    parser lexer tokenizer transpiler bytecode jit malloc pointers";
const CODE_SOFT: &str = "function functions method methods class classes variable variables \
    array arrays string strings loop loops list dict dictionary object objects module \
    modules package packages library libraries crate crates import imports dependency \
    dependencies script scripts query queries schema database db table index cache caching \
    server service services worker workers thread threads queue stack heap tree graph node \
    nodes test tests testing bug bugs error errors exception crash crashes crashing build \
    deploy deployment commit commits branch merge pull request requests component components \
    hook hooks state props handler handlers route routes form button toggle page app \
    application website site program programs interface type types framework runtime \
    binary sort sorting implementation validation pagination \
    authentication auth logging logger config configuration pipeline workflow fixture \
    mock mocks integration unit leak leaks memory performance latency throughput";
const CODE_PHRASES: &[&str] = &[
    "unit test",
    "unit tests",
    "integration test",
    "integration tests",
    "test suite",
    "the tests",
    "write tests",
    "add tests",
    "add a test",
    "regression test",
    "pull request",
    "pull requests",
    "merge conflict",
    "stack trace",
    "memory leak",
    "race condition",
    "race conditions",
    "for loop",
    "while loop",
    "linked list",
    "binary search",
    "binary tree",
    "hash map",
    "data structure",
    "design pattern",
    "shell script",
    "command line",
    "env var",
    "env vars",
    "environment variable",
    "environment variables",
    "in go",
    "in c",
    "with go",
    "using go",
    "rest api",
    "web app",
    "mobile app",
    "dark mode",
    "settings page",
    "landing page",
    "login page",
    "sign up form",
    "signup form",
    "login form",
    "github actions",
    "ci cd",
    "ci pipeline",
    "type error",
    "null pointer",
    "off by one",
    "infinite loop",
    "garbage collector",
    "garbage collection",
    "thread safe",
    "thread safety",
    "lock free",
    "rate limiter",
    "rate limiting",
    "connection pool",
    "worker pool",
    "build fails",
    "build is failing",
    "won't compile",
    "doesn't compile",
    "source code",
    "my code",
    "this code",
    "the code",
    "our code",
    "node service",
    "node app",
    "node js",
    "visual studio",
    "vs code",
    "vscode",
    "an app",
    "a website",
    "a web scraper",
    "web scraper",
    "a bot",
    "discord bot",
    "chrome extension",
    "browser extension",
    "a plugin",
    "full stack",
    "logout button",
    "login button",
    "query optimizer",
];
const CODE_VERBS: &str = "implement refactor debug compile deploy port migrate optimize \
    optimise lint mock patch";
const BUILD_VERBS: &str = "write build create make add implement fix code develop generate \
    rewrite port convert update change remove rename";

const WRITE_VERBS: &str = "write draft compose rewrite reword rephrase paraphrase proofread \
    translate edit pen ghostwrite";
const WRITE_NOUNS: &str = "essay essays story stories poem poems poetry haiku limerick sonnet \
    letter letters email article articles blog post newsletter novel novella \
    screenplay speech toast eulogy obituary memoir biography bio resume cv \
    caption captions tagline slogan headline headlines lyrics verse stanza chapter \
    paragraph paragraphs blurb manifesto monologue dialogue editorial review \
    announcement invitation apology dedication foreword preface synopsis abstract \
    thesis dissertation proposal pitch copywriting copy tweet tweets message note \
    description summary outline agenda minutes statement vows ballad fable \
    backstory lore fanfic fanfiction";
const PROSE: &str = "essay essays poem poems poetry haiku limerick limericks sonnet \
    newsletter novella screenplay eulogy obituary memoir biography tagline slogan lyrics \
    stanza blurb monologue editorial foreword synopsis dissertation copywriting prose \
    proofread proofreading typos typo grammar punctuation spelling";
const WRITE_PHRASES: &[&str] = &[
    "cover letter",
    "blog post",
    "short story",
    "press release",
    "product description",
    "release notes",
    "alt text",
    "thank you note",
    "love letter",
    "bedtime story",
    "stage play",
    "a play about",
    "packing list",
    "grocery list",
    "shopping list for",
    "checklist for",
    "names for",
    "name ideas",
    "logo idea",
    "logo ideas",
    "make this",
    "sound more",
    "sounds more",
    "in other words",
    "tl dr",
    "tldr",
    "summarize the plot",
    "summarise the plot",
    "summary of the plot",
    "write up",
    "mission statement",
    "linkedin summary",
    "linkedin post",
    "social media post",
    "about me",
    "a text to",
    "quick text",
    "text message",
];
const SHORT_WRITING: &str = "haiku limerick message note caption tweet tweets slogan tagline \
    headline headlines translate translation typos typo grammar spelling punctuation reword \
    rephrase paraphrase shorter sentence sms subject \
    greeting congratulations birthday text";
const LONG_WRITING: &str = "essay novel novella chapter screenplay memoir thesis dissertation \
    manuscript monograph treatise";

const REASON_STRONG: &str = "prove proof proofs derive derivation theorem lemma calculate \
    compute solve equation equations integral derivative probability probabilities \
    combinatorics permutation* algebra calculus geometry trigonometry statistics \
    fallacy syllogism paradox logic evaluate analyze analyse \
    assess quantify estimate extrapolate";
const REASON_PHRASES: &[&str] = &[
    "pros and cons",
    "trade offs",
    "tradeoffs",
    "trade off",
    "help me decide",
    "help me choose",
    "help me plan",
    "which is better",
    "which one should",
    "is it worth",
    "worth it",
    "root cause",
    "root causes",
    "expected value",
    "expected number",
    "how many ways",
    "what are the odds",
    "what are the chances",
    "chances of",
    "odds of",
    "think hard",
    "think through",
    "think it through",
    "reason through",
    "weigh the",
    "make a plan",
    "plan for",
    "step by step plan",
    "study plan",
    "business plan",
    "meal plan",
    "workout plan",
    "training plan",
    "game plan",
    "per cent",
    "percent of",
    "square root",
    "if i have",
    "how much should",
    "how many should",
    "how long will it take",
    "break even",
    "cost benefit",
    "decision matrix",
    "steelman",
    "argue for",
    "argue that",
    "devil's advocate",
    "which is heavier",
    "which is bigger",
    "which is larger",
    "logic puzzle",
    "systems design",
    "system design",
    "design a",
    "design an",
    "design the",
    "architect a",
];
const HEAVY_REASON: &str = "prove proof derive derivation theorem analyze analyse evaluate \
    critique quantify formalize formally rigorous rigorously optimal optimality \
    scenarios modeling modelling simulate simulation implications undecidab* np \
    bayesian equilibrium asymptotic generalize generalise";
const EXTREME_REASON: &str = "undecidab* intractable globally multiregion \
    partitions cascading consensus byzantine formally";

const DOC_NOUNS: &str = "document documents doc docs article paper papers report reports \
    contract contracts agreement lease transcript transcripts manuscript filing filings \
    pdf logs log dump thread conversation chat book manual handbook thesis \
    attachment attachments file text passage chapter policy terms spec specification";
const WHOLE_CHAT: &[&str] = &[
    "everything we discussed",
    "everything we talked",
    "everything we've discussed",
    "everything we've talked",
    "all we discussed",
    "what we discussed",
    "we discussed above",
    "discussed earlier",
    "talked about earlier",
    "based on our conversation",
    "based on this conversation",
    "based on our chat",
    "based on everything",
    "what i said",
    "what i told you",
    "what i mentioned",
    "what you said earlier",
    "earlier in this",
    "earlier in our",
    "so far in this",
    "above conversation",
    "conversation so far",
    "chat so far",
    "from earlier",
];

const CHAT_EXPLAIN: &str = "explain explaining explanation why describe elaborate teach \
    overview";
const CHAT_EXPLAIN_PHRASES: &[&str] = &[
    "difference between",
    "differences between",
    "what caused",
    "what causes",
    "what led to",
    "walk me through",
    "tell me about the history",
    "history of",
    "tips for",
    "tips on",
    "tips to",
    "advice on",
    "advice for",
    "advice about",
    "some advice",
    "some tips",
    "how come",
    "what happens when",
    "what happens if",
    "in simple terms",
    "eli5",
    "the meaning of life",
    "help me understand",
];
const PLAY: &str = "joke jokes riddle riddles pun puns trivia";

const MONEY: &str = "invest investing investment investments stocks portfolio 401k ira roth \
    retirement pension mortgage refinance refinancing loan loans debt debts bankruptcy \
    savings annuity crypto bitcoin taxes irs inheritance brokerage dividend dividends \
    etf etfs bonds";
const MONEY_PHRASES: &[&str] = &[
    "index fund",
    "index funds",
    "mutual fund",
    "credit card",
    "pay off",
    "tax return",
    "my taxes",
    "file taxes",
    "tax deduction",
    "life insurance",
    "emergency fund",
    "down payment",
    "net worth",
];
const HEALTH: &str = "symptom symptoms diagnosis diagnose diagnosed medication medications \
    medicine meds dosage dose overdose prescription prescribe* antibiotic* antidepressant* \
    insulin ibuprofen tylenol acetaminophen aspirin headache migraine fever rash nausea \
    dizzy dizziness pregnant pregnancy miscarriage bleeding swollen swelling infection \
    infected lump tumor tumour cancer diabetes surgery concussion allergic anaphylaxis \
    seizure stroke suicidal depressed anxiety covid flu injury sprain fracture \
    vomiting diarrhea numbness";
const HEALTH_PHRASES: &[&str] = &[
    "chest pain",
    "sore throat",
    "blood pressure",
    "heart attack",
    "side effects",
    "side effect",
    "short of breath",
    "see a doctor",
    "go to the er",
    "is this normal",
    "mental health",
    "panic attack",
    "stiff neck",
    "back pain",
    "stomach pain",
];
const LEGAL: &str = "legal illegal legally lawsuit sue suing sued lawyer attorney custody \
    eviction evict evicted felony misdemeanor subpoena indictment plea divorce liable \
    liability immigration visa asylum";
const LEGAL_PHRASES: &[&str] = &[
    "my rights",
    "against the law",
    "small claims",
    "restraining order",
    "press charges",
    "power of attorney",
    "is it lawful",
];
const SECURITY: &str = "hacked hacker malware ransomware phishing spyware keylogger \
    breach breached vulnerability vulnerabilities exploit exploits firewall ssh \
    compromised ddos xss csrf";
const SECURITY_PHRASES: &[&str] = &[
    "sql injection",
    "open ports",
    "port forwarding",
    "expose my",
    "exposed to the internet",
    "two factor",
    "2fa",
    "stolen password",
    "leaked password",
    "is it safe to",
    "secure my",
    "harden my",
    "harden it",
];
const PERSONAL: &str = "i i'm i've im my me we our should safe";

const HEAVY_CODE: &str = "refactor* architect* rearchitect* migrate migration concurrency \
    concurrent deadlock deadlocks distributed scalable scalability consensus replication \
    sharding idempoten* transactional optimizer optimiser interpreter compiler \
    backpressure lockfree parallelism parallelize asynchronous asyncio \
    monorepo microservice* restructure overhaul";
const HEAVY_CODE_PHRASES: &[&str] = &[
    "memory leak",
    "race condition",
    "race conditions",
    "thread safe",
    "thread safety",
    "lock free",
    "wait free",
    "under load",
    "under heavy load",
    "across the",
    "across all",
    "across every",
    "from scratch",
    "end to end",
    "production ready",
    "production grade",
    "rate limiting",
    "full stack",
    "fullstack",
    "b tree",
    "red black",
    "garbage collector",
    "query planner",
    "query optimizer",
    "state machine",
    "event sourcing",
    "event sourced",
    "zero downtime",
    "without downtime",
    "circular dependency",
    "circular dependencies",
    "shared mutable",
    "custom allocator",
    "memory allocator",
    "type checker",
    "recursive descent",
    "rest api",
    "graphql api",
    "real time",
    "multiplayer",
    "entire codebase",
    "whole codebase",
    "whole repo",
];
const EXTREME_CODE: &str = "raft paxos consensus byzantine jit hypervisor \
    formally crdt crdts mvcc";
const EXTREME_CODE_PHRASES: &[&str] = &[
    "operating system",
    "garbage collector",
    "query optimizer",
    "query planner",
    "database engine",
    "storage engine",
    "optimizing compiler",
    "jit compiler",
    "a compiler",
    "zero downtime",
    "without downtime",
    "exactly once",
    "across every",
    "entire codebase",
    "whole codebase",
    "whole repo",
    "entire repo",
    "across the repo",
    "every crate",
    "all crates",
    "distributed database",
    "distributed key value",
    "distributed transaction",
    "distributed transactions",
    "physics engine",
    "game engine",
    "browser engine",
    "ray tracer",
    "path tracer",
];
const STEP_VERBS: &str = "find check compare gather collect build write list add put flag \
    verify explain propose defend argue fix update handle create summarize summarise \
    organize organise convert map identify reconcile report categorize categorise total \
    recommend document scan extract pull review rank draft send move rename sort \
    deduplicate research analyze analyse quantify reconstruct";

// ---------------------------------------------------------------- reading

struct Fresh {
    profile: TaskProfile,
    /// The words themselves name the domain.
    clear: bool,
    /// The words open a task of their own.
    standalone: bool,
}

fn room(level: Level) -> u64 {
    match level {
        Level::Light => 1_024,
        Level::Standard => 2_048,
        Level::Heavy => 4_096,
        Level::Extreme => 8_192,
    }
}

fn has_code_shape(raw: &str) -> bool {
    let l = raw.to_lowercase();
    [
        "c++", "node.js", "next.js", "vue.js", "->", "=>", "();", "!=", "==", "::", "</", "#!/",
    ]
    .iter()
    .any(|s| l.contains(s))
        || (raw.contains('{') && raw.contains('}'))
        || raw.split_whitespace().any(|w| {
            let w = w.trim_matches(|c: char| ",.;:?!()'\"`".contains(c));
            let snake = w.contains('_')
                && w.len() > 3
                && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && w.chars().any(|c| c.is_ascii_alphabetic());
            let camel = w.len() > 4
                && w.chars().all(|c| c.is_ascii_alphanumeric())
                && w.starts_with(|c: char| c.is_ascii_lowercase())
                && w.chars().skip(2).any(|c| c.is_ascii_uppercase())
                && !matches!(
                    w,
                    "iPhone"
                        | "iPad"
                        | "eBay"
                        | "macOS"
                        | "iOS"
                        | "iCloud"
                        | "tvOS"
                        | "iMessage"
                        | "iMac"
                        | "eSIM"
                        | "mRNA"
                );
            let exc = w.len() > 6
                && w.starts_with(|c: char| c.is_ascii_uppercase())
                && (w.ends_with("Error") || w.ends_with("Exception"));
            snake || camel || exc
        })
}

fn risk_of(t: &Text, read: &AskRead, domain: Domain) -> Option<Risk> {
    match read.stakes {
        Stakes::Destructive => return Some(Risk::Destructive),
        Stakes::Security => return Some(Risk::Security),
        Stakes::None => {}
    }
    let personal = t.has(PERSONAL);
    let topical = matches!(domain, Domain::Writing | Domain::Code);
    if t.has(SECURITY) || t.said(SECURITY_PHRASES) {
        let soft = t.said(&["is it safe to"]) && !t.has(SECURITY);
        if !soft && (personal || !topical) {
            return Some(Risk::Security);
        }
    }
    if topical {
        return None;
    }
    if (t.has(HEALTH) || t.said(HEALTH_PHRASES)) && personal {
        return Some(Risk::Health);
    }
    if (t.has(MONEY) || t.said(MONEY_PHRASES)) && personal {
        return Some(Risk::Money);
    }
    if t.has(LEGAL) || t.said(LEGAL_PHRASES) {
        return Some(Risk::Legal);
    }
    if t.said(&["is it safe to"]) {
        return Some(if t.has("eat drink mix take drive") {
            Risk::Health
        } else {
            Risk::Security
        });
    }
    None
}

fn wants_strongest(t: &Text) -> bool {
    if ladder::Steer::from_text(&t.lower) == ladder::Steer::Harder {
        return true;
    }
    t.n("best strongest smartest biggest capable powerful") > 0
        && t.has("model ai llm")
        && t.words.windows(3).any(|w| {
            matches!(w[0].as_str(), "use" | "using" | "with" | "on")
                && matches!(w[1].as_str(), "the" | "your" | "a")
                && matches!(
                    w[2].as_str(),
                    "best" | "strongest" | "smartest" | "biggest" | "most"
                )
        })
}

fn points_at_document(t: &Text) -> bool {
    t.words.iter().enumerate().any(|(i, w)| {
        matches!(
            w.as_str(),
            "this" | "these" | "attached" | "following" | "below" | "uploaded"
        ) && t.words[i + 1..]
            .iter()
            .take(4)
            .any(|n| DOC_NOUNS.split_whitespace().any(|d| d == n))
    }) || t.said(&[
        "the attached",
        "attached file",
        "i attached",
        "i've attached",
        "the following",
    ])
}

fn read_fresh(input: &Input<'_>, t: &Text, pasted: u64) -> Fresh {
    let prior: Vec<&str> = action_intent::prior_refs(input.prior_user);
    let text = t.raw.as_str();
    let picture = input.images > 0;
    let read = ask::read(
        text,
        &AskContext {
            ctx_tokens: pasted,
            needs_image: picture,
            planned_tools: input.planned_tools,
            prior_user: &prior,
            ..Default::default()
        },
    );
    let class = light_start::classify(&light_start::Turn {
        class: ask::CHAT_CLASS,
        text,
        ctx_tokens: pasted,
        coding: false,
        picture,
        prior_user: &prior,
    })
    .class;
    let computed;
    let brief = match input.brief {
        Some(b) => b,
        None => {
            computed = brain::classify(
                &BriefInput {
                    text,
                    recent: input.prior_user,
                    code_project: input.project,
                    ..Default::default()
                },
                None,
            );
            &computed
        }
    };
    let cost = cost_aware::classify(&cost_aware::Signals {
        text,
        ask: Some(&read),
        class: ask::CHAT_CLASS,
        ctx_tokens: pasted,
        images: input.images,
        planned_tools: input.planned_tools,
        tools: true,
        ..Default::default()
    });
    let cues = Cues::of(t, &read, class, brief, input);
    let (mut domain, mut confidence, clear) = cues.domain(t, input, pasted);
    let mut risk = risk_of(t, &read, domain);
    if risk.is_some() && domain == Domain::Chat && !cues.greeting {
        domain = Domain::Reasoning;
        confidence = confidence.max(60);
    }
    if domain == Domain::Chat && input.planned_tools > 0 {
        domain = Domain::Agentic;
        risk = risk_of(t, &read, domain);
    }
    let mut level = cues.level(t, domain, &read, input, pasted);
    if risk.is_some() || input.structured {
        level = level.max(Level::Standard);
    }
    if brief.care == Care::Critical && domain != Domain::Chat {
        level = level.max(Level::Standard);
    }
    let cost_loops = cost.classes.contains(&cost_aware::TaskClass::Agentic);
    let tools = domain == Domain::Agentic
        || input.planned_tools > 0
        || input.doc_tokens > 0
        || cost_loops
        || (domain == Domain::Code
            && (input.project || cues.works_in_repo(t))
            && level > Level::Light)
        || (domain == Domain::Code && input.project && t.opens(BUILD_VERBS));
    let structured = input.structured
        || t.said(&[
            "as json",
            "in json",
            "json only",
            "valid json",
            "return json",
            "output json",
            "as a json",
            "json format",
            "json schema",
        ]);
    let seen = pasted
        + input.doc_tokens
        + if cues.whole_chat {
            input.history_tokens
        } else {
            0
        };
    let standalone = clear && (t.count >= 6 || cues.imperative || cues.errand.is_some());
    Fresh {
        profile: TaskProfile {
            domain,
            level,
            needs: Needs {
                tools,
                vision: picture,
                min_context: seen + room(level),
                content: pasted + input.doc_tokens,
                structured,
            },
            relation: Relation::New,
            risk,
            strongest: wants_strongest(t),
            confidence,
            triaged: false,
        },
        clear,
        standalone,
    }
}

struct Cues {
    kind: AskKind,
    sure_kind: bool,
    brief: Option<(Intent, String)>,
    action: Option<ActionKind>,
    errand: Option<Errand>,
    structural: bool,
    code: i32,
    write: i32,
    agent: i32,
    reason: i32,
    whole_chat: bool,
    document: bool,
    greeting: bool,
    imperative: bool,
    decides: bool,
    math: bool,
}

impl Cues {
    fn of(
        t: &Text,
        read: &AskRead,
        class: light_start::TaskClass,
        brief: &Brief,
        input: &Input<'_>,
    ) -> Self {
        use light_start::TaskClass as C;
        let prior = action_intent::prior_refs(input.prior_user);
        let action = action_intent::classify(&t.raw, &prior).map(|a| a.kind);
        let errand = action_intent::errand(&t.raw);
        let structural =
            light_start::structural_coding_evidence(&t.raw, false) || has_code_shape(&t.raw);
        let whole_chat = ask::needs_whole_chat(&t.raw) || t.said(WHOLE_CHAT);
        let document = points_at_document(t);
        let greeting = read.kind == AskKind::Greeting;

        // Code.
        let langs = t.n(LANGS) as i32;
        let strong = t.n(CODE_STRONG) as i32 + t.says(CODE_PHRASES) as i32;
        let soft = t.n(CODE_SOFT) as i32;
        let mut code = langs.min(2) * 3 + strong.min(3) * 3 + soft.min(4);
        if structural {
            code += 6;
        }
        if t.opens(CODE_VERBS) {
            code += 3;
        }
        if t.opens(BUILD_VERBS) && soft > 0 {
            code += 1;
        }
        if matches!(read.kind, AskKind::CodeSmall | AskKind::CodeMulti) {
            code += 2;
        }
        if read.kind == AskKind::Debug && (strong + langs > 0 || soft >= 2) {
            code += 1;
        }
        if class == C::Coding && action.is_none() {
            code += 1;
        }
        if t.has("dress zip promo discount area postal morse") && t.has("code") && !structural {
            code -= 4;
        }

        // Writing.
        let writes = t.opens(WRITE_VERBS)
            || t.opens_with(&[
                "help me write",
                "i need to write",
                "i have to write",
                "i want to write",
                "help me draft",
            ]);
        let prose = t.n(PROSE) as i32;
        let nouns = t.n(WRITE_NOUNS) as i32;
        let phrases = t.says(WRITE_PHRASES) as i32;
        let mut write = prose.min(2) * 4 + phrases.min(2) * 4;
        if writes {
            write += 3 + nouns.min(2) * 2;
        } else if t.opens("create compose generate give suggest come brainstorm outline review critique summarize summarise help pen") && nouns > 0 {
            write += 2 + nouns.min(1) * 2;
        }
        if t.opens("summarize summarise") || t.said(&["give me a summary", "a summary of"]) {
            write += 4;
        }
        if read.kind == AskKind::Creative && !t.has(PLAY) {
            write += 2;
        }
        if class == C::Summarize {
            write += 2;
        }
        if t.said(&["make this", "make it"])
            && !t.has("shorter longer formal casual polite friendlier concise clearer")
        {
            write -= 4;
        }

        // Tool work.
        let mut agent = match errand {
            Some(Errand::Quick) => 6,
            Some(Errand::Chore) => 6,
            None => 0,
        };
        if action == Some(ActionKind::Agentic) {
            agent += 4;
        }
        if read.kind == AskKind::Research {
            agent += 4;
        }
        if input.planned_tools > 0 {
            agent += 3;
        }

        // Reasoning.
        let nums = t.numbers();
        let percent = t.raw.contains('%') || t.has("percent percentage");
        let equation = t.raw.contains('=') && nums > 0;
        let math = equation
            || (percent && nums > 0)
            || t.has("calculate compute solve equation integral derivative probability")
            || (nums >= 2
                && t.has("how what")
                && t.opens("if a an what how what's")
                && !t.has("timer alarm"))
            || (nums >= 1 && t.opens("if") && t.has("how"));
        let choice = t.has("or vs versus") || t.said(&["whether"]);
        let decides = (t.opens("should") && (choice || t.count > 8))
            || (t.said(&["should i", "should we", "do i", "is it better"]) && choice);
        let mut reason =
            (t.n(REASON_STRONG) as i32).min(2) * 4 + (t.says(REASON_PHRASES) as i32).min(2) * 4;
        if math {
            reason += 4;
        }
        if decides {
            reason += 5;
        }
        if t.opens("plan compare weigh")
            || t.said(&[
                "help me plan",
                "plan my",
                "plan a",
                "plan our",
                "plan for my",
            ])
        {
            reason += 5;
        }
        match read.kind {
            AskKind::Math => reason += 3,
            AskKind::Plan | AskKind::Design => reason += 3,
            _ => {}
        }
        if t.has("itinerary roadmap strategy") {
            reason += 3;
        }
        if picture_chart(t, input) {
            reason += 5;
        }
        if t.has(PLAY) || t.said(&["fun fact", "fun facts"]) {
            reason -= 6;
            write -= 6;
        }

        let brief_read = (brief.by != "default" && brief.confidence >= 50)
            .then(|| (brief.intent, brief.domain.clone()));
        match brief_read.as_ref().map(|(i, d)| (*i, d.as_str())) {
            Some((Intent::Task | Intent::Repair, "code")) if !input.project => code += 1,
            Some((
                Intent::Task | Intent::Repair,
                "system" | "files" | "desktop" | "web" | "app-update" | "pc-health",
            )) => agent += 3,
            Some((Intent::Image, _)) => agent += 5,
            Some((Intent::Creative, _)) if !t.has(PLAY) => write += 1,
            Some((Intent::Research, _)) => reason += 1,
            _ => {}
        }
        let imperative = t.opens(BUILD_VERBS)
            || t.opens(CODE_VERBS)
            || t.opens(WRITE_VERBS)
            || t.opens("plan compare prove derive solve calculate compute analyze analyse evaluate design explain summarize summarise research find check translate describe review");
        Cues {
            kind: read.kind,
            sure_kind: read.confidence >= 0.5,
            brief: brief_read,
            action,
            errand,
            structural,
            code,
            write,
            agent,
            reason,
            whole_chat,
            document,
            greeting,
            imperative,
            decides,
            math,
        }
    }

    fn domain(&self, t: &Text, input: &Input<'_>, pasted: u64) -> (Domain, u8, bool) {
        if t.words.is_empty() {
            let d = if input.project {
                Domain::Code
            } else {
                Domain::Chat
            };
            return (d, if input.images > 0 { 60 } else { 30 }, false);
        }
        let attached = input.doc_tokens + pasted;
        let long_doc = input.doc_tokens >= 1_000 || pasted >= LONG_TOKENS;
        if self.whole_chat && !self.structural {
            return (Domain::LongContext, 85, true);
        }
        if long_doc && !(self.structural && input.doc_tokens == 0 && attached < 12_000) {
            return (Domain::LongContext, 90, true);
        }
        if self.document
            && !self.structural
            && t.has("summarize summarise summary review analyze analyse extract pull critique read compare")
            && t.has("document contract agreement lease transcript manuscript paper report article logs pdf filings attachment")
            && !t.opens("write draft compose")
        {
            return (Domain::LongContext, 70, true);
        }
        if self.greeting && self.code < 3 && self.agent == 0 {
            return (Domain::Chat, 95, true);
        }

        let (mut code, mut write, mut agent, mut reason) =
            (self.code, self.write, self.agent, self.reason);
        // Weighing a choice about code is reasoning; so is designing a system.
        if !self.structural
            && (self.decides
                || t.opens("design architect analyze analyse evaluate prove compare")
                || t.opens_with(&["think hard", "think deeply", "help me decide"]))
        {
            if reason >= 4 {
                reason += code.max(0) / 2 + 2;
            }
            if t.opens("design")
                && t.has("logo poster tattoo flyer invitation cover card room garden")
            {
                write += 6;
            }
        }
        // Prose about a technical subject is still prose.
        if !self.structural
            && (t.has(PROSE)
                || t.said(&[
                    "cover letter",
                    "blog post",
                    "release notes",
                    "press release",
                    "short story",
                    "linkedin summary",
                ]))
        {
            write += 4;
        }
        // A script that touches files is code.
        if code >= 5
            && (t.has("script program function query regex") || self.structural || t.n(LANGS) > 0)
        {
            agent -= 4;
        }
        if self.errand.is_some()
            && !self.structural
            && t.n(LANGS) == 0
            && !t.has("script code function")
        {
            agent += 2;
        }
        if t.opens("research") || (self.errand.is_some() && t.opens("plan")) {
            agent += 4;
        }
        if input.project && code > 0 {
            code += 3;
        }
        let mut ranked = [
            (code, Domain::Code),
            (agent, Domain::Agentic),
            (write, Domain::Writing),
            (reason, Domain::Reasoning),
        ];
        ranked.sort_by_key(|r| std::cmp::Reverse(r.0));
        let (best, domain) = ranked[0];
        let margin = best - ranked[1].0.max(0);
        if best >= 4 {
            let conf = (45 + margin * 10 + (best - 4) * 3).clamp(0, 98) as u8;
            return (domain, conf, best >= 5);
        }
        if input.project && !self.small_talk(t) {
            return (Domain::Code, 60, false);
        }
        let known = matches!(self.kind, AskKind::Greeting | AskKind::QuickFact)
            || self.small_talk(t)
            || self.explains(t)
            || (self.kind == AskKind::Chat && self.sure_kind && t.count <= 14 && !self.vague(t));
        let conf = if self.vague(t) || (best >= 2 && !known) {
            35
        } else if known {
            75
        } else if t.count > 14
            || self.action.is_some()
            || matches!(self.brief, Some((Intent::Task | Intent::Repair, _)))
        {
            40
        } else {
            60
        };
        (Domain::Chat, conf, false)
    }

    fn vague(&self, t: &Text) -> bool {
        t.said(&[
            "sort out",
            "figure out",
            "deal with",
            "take care of",
            "look into",
            "the thing",
            "that thing",
            "handle this",
            "handle the",
            "fix this",
            "fix it",
            "set up",
            "work on",
            "help me with",
            "what about",
            "how about",
        ]) || t.opens("fix handle sort finish do run set get check")
    }

    fn small_talk(&self, t: &Text) -> bool {
        self.greeting
            || t.has(PLAY)
            || t.said(&[
                "how are you",
                "how's it going",
                "how is it going",
                "how's your",
                "how was your",
                "what's up",
                "good morning",
                "good night",
                "good evening",
                "that's all",
                "that's a wrap",
                "for today",
                "taking a break",
                "taking a quick break",
                "talk tomorrow",
                "talk later",
                "see you",
                "fun fact",
                "fun facts",
                "i'm bored",
                "your favorite",
                "your favourite",
                "your take",
                "what do you think",
                "how do you say",
                "long day",
                "rough day",
                "tell me something",
            ])
            || t.opens("lol lmao haha ugh bye goodbye anyway")
    }

    fn explains(&self, t: &Text) -> bool {
        let how = t.words.windows(2).any(|w| {
            w[0] == "how"
                && matches!(
                    w[1].as_str(),
                    "do" | "does"
                        | "did"
                        | "can"
                        | "could"
                        | "would"
                        | "is"
                        | "are"
                        | "was"
                        | "were"
                        | "to"
                )
        }) && !t.said(&[
            "how do you say",
            "how do i say",
            "how are you",
            "how is it going",
            "how was your",
            "how are things",
            "how is your",
            "how do you feel",
        ]);
        how || t.has(CHAT_EXPLAIN) || t.said(CHAT_EXPLAIN_PHRASES)
    }

    fn works_in_repo(&self, t: &Text) -> bool {
        let asks_how = t.opens_with(&[
            "how do i",
            "how do you",
            "how can i",
            "how to",
            "what is",
            "what's",
            "what does",
            "why does",
            "why is",
            "why am i",
            "explain",
        ]);
        !asks_how
            && (t.opens("fix add refactor debug update implement migrate port rename remove patch")
                || t.said(&[
                    "fix it",
                    "fix the",
                    "debug it",
                    "take a look",
                    "help me debug",
                ]))
            && (self.structural
                || t.has("repo repository codebase module modules tests service across"))
    }

    fn level(
        &self,
        t: &Text,
        domain: Domain,
        read: &AskRead,
        input: &Input<'_>,
        pasted: u64,
    ) -> Level {
        let n = t.count;
        let clauses = t.clauses();
        let steps = t.n(STEP_VERBS);
        let deep = t.has("comprehensive thorough thoroughly exhaustive detailed rigorous indepth")
            || t.said(&["in depth", "deep dive", "step by step"]);
        match domain {
            Domain::Chat => {
                if self.greeting || t.has(PLAY) {
                    Level::Light
                } else if n > 120 || (deep && n > 12) {
                    if n > 40 && deep {
                        Level::Heavy
                    } else {
                        Level::Standard
                    }
                } else if n <= 14
                    && t.opens_with(&[
                        "how long", "how much", "how many", "how far", "how tall", "how old",
                    ])
                {
                    Level::Light
                } else if self.explains(t) || n > 30 || (self.kind == AskKind::Explain && n > 8) {
                    Level::Standard
                } else {
                    Level::Light
                }
            }
            Domain::Writing => {
                let words = t.amount("word");
                let pages = t.amount("page");
                let whole = t.has("complete entire whole full")
                    && t.has("novel novella play screenplay book musical opera memoir textbook");
                if words >= 8_000
                    || pages >= 25
                    || (whole
                        && (t.has("acts") || t.has("novel book screenplay musical opera textbook")))
                {
                    return Level::Extreme;
                }
                if words >= 1_000 || pages >= 4 {
                    return Level::Heavy;
                }
                let long = t.has(LONG_WRITING);
                let big = t.has("proposal grant whitepaper")
                    || t.said(&[
                        "business plan",
                        "white paper",
                        "research paper",
                        "case study",
                    ]);
                if (long && (n >= 10 || clauses >= 1))
                    || (big && (n >= 10 || deep))
                    || (deep && n >= 10)
                    || (n >= 18 && clauses >= 3)
                {
                    return Level::Heavy;
                }
                let listy = t.said(&[
                    "packing list",
                    "grocery list",
                    "checklist for",
                    "names for",
                    "name ideas",
                    "shopping list for",
                ]);
                let polish = t
                    .opens("rewrite reword rephrase paraphrase proofread translate shorten")
                    || t.said(&["make this", "make it", "fix the", "correct the"]);
                let short = t.has(SHORT_WRITING)
                    && !t.has("story essay report letter article speech proposal newsletter cover");
                if n <= 30
                    && words < 300
                    && (listy || polish || short || (words > 0 && words <= 100))
                {
                    Level::Light
                } else {
                    Level::Standard
                }
            }
            Domain::Agentic => {
                let bulk = t.has("entire whole everything all every");
                let scale = t.amount("file") >= 5_000
                    || t.amount("photo") >= 5_000
                    || t.amount("gb") >= 500
                    || t.has("tb")
                    || t.words.iter().any(|w| w.ends_with("tb") && w.len() > 2);
                if (scale && steps >= 3)
                    || (steps >= 5 && bulk && n >= 18)
                    || (t.opens("migrate reorganize reorganise overhaul") && bulk && steps >= 3)
                {
                    return Level::Extreme;
                }
                let research = t.opens("research") || t.said(&["do research", "research the"]);
                if (research && (n >= 8 || steps >= 2))
                    || t.opens("audit reconcile")
                    || t.has("reconcile audit")
                    || (steps >= 3 && n >= 11)
                    || (steps >= 2 && bulk && clauses >= 2 && n >= 11)
                    || (n >= 16 && clauses >= 2)
                    || (deep && n >= 10)
                    || (self.kind == AskKind::Research && ask::is_deep_research(&t.raw))
                {
                    return Level::Heavy;
                }
                match self.errand {
                    Some(Errand::Quick) if input.images == 0 => Level::Light,
                    Some(Errand::Quick) => Level::Standard,
                    Some(Errand::Chore) => Level::Standard,
                    None if n <= 9 && steps <= 1 && clauses == 0 && !t.has("compare") => {
                        Level::Light
                    }
                    None => Level::Standard,
                }
            }
            Domain::Code => {
                let heavy = t.n(HEAVY_CODE) + t.says(HEAVY_CODE_PHRASES);
                let extreme = t.n(EXTREME_CODE) + t.says(EXTREME_CODE_PHRASES);
                let builds =
                    t.opens("implement build write create develop design rewrite port code");
                let asks = t.opens_with(&[
                    "how do i",
                    "how do you",
                    "how can i",
                    "how to",
                    "how would i",
                    "what is",
                    "what's",
                    "whats",
                    "what does",
                    "what are",
                    "what's the",
                    "is there",
                    "when should i use",
                    "when to use",
                    "explain",
                    "show me how",
                    "which",
                ]);
                if asks && n <= 22 {
                    let trouble = t.has(
                        "error fail fails failing crash crashes bug leak slow broken exception",
                    ) || t.said(&["stack trace"])
                        || (self.structural && t.lower.contains("error"));
                    return if trouble || heavy > 0 || extreme > 0 {
                        Level::Standard
                    } else {
                        Level::Light
                    };
                }
                if (extreme >= 1 && (heavy + extreme >= 2 || clauses >= 2) && (builds || heavy > 0))
                    || (heavy >= 3 && n >= 16)
                    || (extreme >= 1
                        && builds
                        && t.said(&[
                            "garbage collector",
                            "query optimizer",
                            "operating system",
                            "database engine",
                            "storage engine",
                        ]))
                {
                    return Level::Extreme;
                }
                if (heavy >= 1 && (n >= 7 || heavy >= 2))
                    || (builds
                        && clauses >= 2
                        && n >= 11
                        && !t.has("script function snippet query regex"))
                    || (self.kind == AskKind::CodeMulti && (read.d >= 0.6 || clauses >= 2))
                    || (n >= 40 && clauses >= 3)
                    || (deep && n >= 14)
                {
                    return Level::Heavy;
                }
                let tiny = t.has("function snippet regex query oneliner expression command")
                    || t.said(&["one liner", "hello world"]);
                let simple_edit = t.opens("rename bump convert format") && n <= 10 && clauses == 0;
                if (tiny && n <= 14 && clauses == 0 && !t.has("tests test script parse parses parsing class api async recursive algorithm"))
                    || simple_edit
                {
                    Level::Light
                } else {
                    Level::Standard
                }
            }
            Domain::Reasoning => {
                let heavy = t.n(HEAVY_REASON)
                    + t.says(&[
                        "root cause",
                        "root causes",
                        "expected number",
                        "expected value",
                        "game theory",
                        "nash equilibrium",
                    ]);
                let extreme = t.n(EXTREME_REASON)
                    + t.says(&[
                        "multi region",
                        "across regions",
                        "p vs np",
                        "p np",
                        "million requests",
                        "millions of",
                        "million transactions",
                        "globally distributed",
                        "fault tolerant",
                    ]);
                let design = t.opens("design architect") || self.kind == AskKind::Design;
                if (extreme >= 1 && (heavy >= 1 || design || n >= 12))
                    || (heavy >= 3 && n >= 16)
                    || (t.said(&["root cause", "root causes"]) && n >= 13 && clauses >= 1)
                {
                    return Level::Extreme;
                }
                let technical = self.code >= 3 || t.has("architecture infrastructure distributed scale scales shard database system");
                if (heavy >= 1
                    && !(t.opens("analyze analyse evaluate assess")
                        && n < 7
                        && heavy == 1
                        && !technical))
                    || (design && n >= 10 && (technical || clauses >= 1))
                    || (self.decides && technical && n >= 12)
                    || ((t.has("tradeoffs") || t.said(&["trade offs"])) && n >= 10)
                    || (deep && n >= 10)
                    || n >= 45
                    || (t.opens("is") && t.said(&["is it safe"]) && clauses >= 1 && n >= 12)
                    || (read.effort >= ask::HIGH && self.kind == AskKind::Math && n >= 10)
                {
                    return Level::Heavy;
                }
                let arithmetic = self.math
                    && n <= 18
                    && clauses <= 1
                    && !t.raw.contains('=')
                    && !t.has(
                        "interest compound* probability solve equation invest* mortgage loan apr",
                    )
                    && t.numbers() <= 3
                    && !t.said(&["more than", "less than", "twice", "in total"]);
                if arithmetic
                    || (t.said(&["which is heavier", "which is bigger", "which is larger"])
                        && n <= 14)
                {
                    Level::Light
                } else {
                    Level::Standard
                }
            }
            Domain::LongContext => {
                let size = (pasted + input.doc_tokens).max(if self.whole_chat {
                    input.history_tokens
                } else {
                    0
                });
                let every = t.has("every all each entire whole full");
                let hard = t.n("review analyze analyse critique audit reconstruct identify flag contradict* inconsistencies reconcile evaluate assess implications methodology");
                let brief = t.has("brief short quick tldr tl paragraph")
                    || t.said(&["one paragraph", "a few sentences", "tl dr"]);
                if size >= 60_000
                    || (every
                        && hard >= 1
                        && t.opens("compare")
                        && n >= 14
                        && (size >= 16_000 || size == 0)
                        && t.has("all"))
                {
                    Level::Extreme
                } else if (hard >= 1 && (every || clauses >= 1 || hard >= 2 || size >= 20_000))
                    || (size >= 30_000 && !brief)
                {
                    Level::Heavy
                } else if (brief && size <= 12_000)
                    || (self.whole_chat
                        && t.question()
                        && n <= 12
                        && size <= 16_000
                        && !t.has("summarize"))
                {
                    Level::Light
                } else {
                    Level::Standard
                }
            }
        }
    }
}

fn picture_chart(t: &Text, input: &Input<'_>) -> bool {
    input.images > 0 && t.has("chart graph plot trend diagram diagrams equation")
}

// ---------------------------------------------------------------- relation

const ACK_WORDS: &str = "ok okay k kk thanks thank thx ty tysm you u cool nice great awesome \
    perfect got it understood noted agreed agree yes yep yeah yup sure fine alright right \
    lol lmao haha hahaha ha heh wow ooh oh ah aha hmm interesting neat lovely beautiful \
    excellent brilliant amazing wonderful impressive fascinating helpful useful sweet \
    cheers appreciate appreciated much so very really a lot that that's thats this is \
    was works worked working now fixed done did does helps helped good looks sounds \
    makes sense love like i fair enough true exactly indeed better solid progress work \
    job all super fantastic cute tasty fun smart clever nailed spot on for the help \
    again man dude mate bro there will do gotcha roger ack bet word huh whoa whoah \
    yay definitely absolutely totally glad happy to know close sending";

const CORRECTIONS: &[&str] = &[
    "that's wrong",
    "thats wrong",
    "that is wrong",
    "this is wrong",
    "it's wrong",
    "you're wrong",
    "you are wrong",
    "is wrong",
    "was wrong",
    "that's incorrect",
    "that is incorrect",
    "this is incorrect",
    "incorrect",
    "that's not right",
    "that isn't right",
    "not quite",
    "not what i",
    "i meant",
    "i mean",
    "what i meant",
    "you misunderstood",
    "misunderstood",
    "you misread",
    "try again",
    "try that again",
    "didn't work",
    "did not work",
    "doesn't work",
    "does not work",
    "didn't help",
    "did not help",
    "doesn't help",
    "still broken",
    "still doesn't",
    "still does not",
    "still not working",
    "still fails",
    "still failing",
    "still getting",
    "still the same",
    "same error",
    "same problem",
    "same issue",
    "you missed",
    "you forgot",
    "you ignored",
    "that ignores",
    "this ignores",
    "that misses",
    "check your",
    "that can't be right",
    "can't be right",
    "doesn't look right",
    "that broke",
    "you broke",
    "makes no sense",
    "doesn't make sense",
    "think again",
    "think it through again",
    "redo",
    "regenerate",
    "that's off",
    "you're missing",
];

const FOLLOW_OPENERS: &[&str] = &[
    "and",
    "also",
    "now",
    "then",
    "but",
    "plus",
    "what about",
    "how about",
    "what if",
    "and if",
    "same",
    "same for",
    "same with",
    "instead",
    "actually",
    "another",
    "one more",
    "more",
    "again",
    "next",
    "continue",
    "keep going",
    "go on",
    "go ahead",
    "do it",
    "do that",
    "do the same",
    "proceed",
    "carry on",
    "or",
    "so",
    "wait",
    "hmm",
    "ok but",
    "okay but",
    "yes but",
    "ok now",
    "okay now",
    "great now",
    "thanks now",
    "cool now",
    "in that case",
    "what else",
    "anything else",
    "why not",
    "how so",
    "such as",
    "for example",
    "like what",
    "tell me more",
    "go deeper",
    "elaborate",
    "expand on",
    "can you elaborate",
    "show me",
    "here's",
    "here is",
    "here are",
];

const POINTERS: &str = "it its it's that that's those them they their this these one ones \
    former latter above same instead too else again either both";
const EDIT_FOLLOW: &str = "make add use change shorten lengthen expand extend simplify \
    remove drop rename move tweak adjust update include mention keep replace swap \
    apply try rerun redo run sort group filter limit skip cover handle support \
    tighten strengthen trim cut polish turn put show list give explain clarify \
    increase decrease reduce raise lower double split merge extract inline \
    refactor test check fix patch start finish leave";

fn is_ack(t: &Text) -> bool {
    if t.words.is_empty() || t.words.len() > 6 || t.raw.contains('?') {
        return false;
    }
    let known = |w: &String| ACK_WORDS.split_whitespace().any(|a| a == w);
    let core = t.has("ok okay k kk thanks thank thx ty tysm cool nice great awesome perfect got understood noted agreed agree yes yep yeah yup sure fine alright lol lmao haha hahaha ha heh wow ooh ah aha interesting neat lovely beautiful excellent brilliant amazing wonderful impressive fascinating helpful useful sweet cheers appreciate appreciated works worked fixed helps helped good sense love fair exactly indeed better solid progress fantastic cute tasty fun nailed gotcha roger bet yay definitely absolutely totally")
        || t.said(&["that did it", "will do", "i like that", "i like it", "makes sense", "sounds good", "good to know", "spot on", "close enough", "sending it now"]);
    (core && t.words.iter().all(known)) || (t.words.len() <= 4 && t.bare().ends_with(" it is"))
}

fn is_correction(t: &Text) -> bool {
    if t.count > 60 {
        return false;
    }
    let b = t.bare();
    if t.said(&[
        "no thanks",
        "no thank you",
        "no worries",
        "no problem",
        "no way",
        "no idea",
    ]) {
        return false;
    }
    b == "no"
        || b == "nope"
        || b == "wrong"
        || ["nope ", "nah ", "wrong ", "incorrect "]
            .iter()
            .any(|p| b.starts_with(p))
        || (b.starts_with("no ")
            && (t.lower.starts_with("no,")
                || t.lower.starts_with("no.")
                || t.said(&["that's", "thats", "it's", "not", "i"])))
        || ask::asks_redo(&t.raw)
        || t.said(CORRECTIONS)
        || (t.opens_with(&["that", "this", "it", "your answer", "the answer"])
            && t.has("duplicates ignores misses wrong broke fails crashes incorrect")
            && !t.question())
}

fn relate(input: &Input<'_>, t: &Text, fresh: &Fresh, prev: &TaskProfile) -> Relation {
    if input.doc_tokens >= 1_000 || t.words.is_empty() {
        return Relation::New;
    }
    if is_ack(t) {
        return Relation::Acknowledgement;
    }
    if is_correction(t) {
        return Relation::Correction;
    }
    let b = t.bare();
    let n = t.count;
    let now = &fresh.profile;
    if brain::is_follow_up(&t.raw) || brain::is_go_on(&t.raw) {
        return Relation::Continuation;
    }
    if t.opens_with(&[
        "anyway",
        "anyways",
        "by the way",
        "btw",
        "new question",
        "different question",
        "unrelated",
        "random question",
        "changing the subject",
        "change of subject",
        "moving on",
        "on another note",
        "separately",
        "next question",
        "quick question",
    ]) || ["anyway", "unrelated", "different topic", "new topic"]
        .iter()
        .any(|p| b.starts_with(p))
    {
        return Relation::New;
    }
    if input.images > 0 && (fresh.standalone || n >= 4) {
        return Relation::New;
    }
    let leads = FOLLOW_OPENERS
        .iter()
        .any(|p| b == *p || b.strip_prefix(p).is_some_and(|r| r.starts_with(' ')));
    let strong_lead = [
        "and ",
        "also ",
        "now ",
        "then ",
        "but ",
        "what about ",
        "how about ",
        "what if ",
        "same ",
        "instead",
        "plus ",
    ]
    .iter()
    .any(|p| b.starts_with(p));
    let other = fresh.clear && now.domain != prev.domain;
    let closed = prev.relation == Relation::Acknowledgement;
    if strong_lead
        && n <= 25
        && !(other && n > 12 && now.level >= Level::Heavy)
        && !(closed && b.starts_with("what about "))
    {
        return Relation::Continuation;
    }
    if b.starts_with("why ")
        && n <= 6
        && !closed
        && !t.opens_with(&["why is the", "why do", "why are"])
    {
        return Relation::Continuation;
    }
    if leads && n <= 16 && !(other && fresh.standalone && n > 6) && !(closed && n > 5) {
        return Relation::Continuation;
    }
    if n > 24 {
        return Relation::New;
    }
    // "this sentence: ..." and "the ... in src/main.rs" bring their own subject.
    let own_subject = (t.raw.contains(": ") && t.has("this these"))
        || (t.said(&["in this conversation", "in this chat"]));
    // "a regex that matches" uses "that" to join a clause.
    let relative = t.words.windows(2).any(|w| {
        w[1] == "that"
            && !matches!(
                w[0].as_str(),
                "do" | "make"
                    | "is"
                    | "was"
                    | "does"
                    | "did"
                    | "about"
                    | "of"
                    | "for"
                    | "with"
                    | "to"
                    | "in"
                    | "on"
                    | "and"
                    | "fix"
                    | "change"
                    | "use"
                    | "try"
                    | "explain"
                    | "like"
                    | "after"
                    | "before"
                    | "from"
                    | "at"
                    | "into"
                    | "can"
                    | "will"
                    | "would"
                    | "should"
                    | "if"
                    | "why"
                    | "how"
                    | "what's"
                    | "undo"
                    | "keep"
                    | "remove"
                    | "run"
                    | "apply"
                    | "add"
                    | "mean"
                    | "say"
                    | "said"
                    | "think"
                    | "know"
                    | "see"
                    | "need"
                    | "want"
                    | "get"
                    | "call"
                    | "put"
                    | "show"
                    | "check"
                    | "test"
                    | "than"
                    | "or"
                    | "but"
                    | "so"
                    | "when"
                    | "all"
                    | "just"
                    | "only"
                    | "also"
                    | "now"
                    | "then"
                    | "by"
                    | "as"
                    | "over"
                    | "under"
                    | "without"
                    | "isn't"
                    | "doesn't"
                    | "didn't"
                    | "wasn't"
                    | "could"
                    | "has"
                    | "have"
                    | "had"
                    | "are"
                    | "were"
                    | "am"
                    | "i"
                    | "you"
                    | "we"
                    | "they"
                    | "it"
                    | "not"
                    | "really"
                    | "exactly"
                    | "instead"
            )
    });
    let points = (t.has(POINTERS) && !(relative && t.n(POINTERS) == 1))
        && !own_subject
        && !t.said(&[
            "what time is it",
            "is it going",
            "how's it going",
            "is it raining",
            "that's all",
            "that's a wrap",
            "is it true",
            "is it legal",
            "is it safe",
            "is it normal",
            "is it possible",
            "what could it be",
            "what might it be",
        ]);
    let shares = !closed && shares_topic(t, input.prior_user);
    let greeting = t.opens("hi hello hey bye goodbye")
        || t.said(&[
            "good morning",
            "good night",
            "good evening",
            "how are you",
            "how's it going",
            "that's all",
            "that's a wrap",
            "talk tomorrow",
            "talk later",
            "see you",
            "for today",
        ]);
    if greeting && !shares {
        return Relation::New;
    }
    let new_risk = now.risk.is_some() && now.risk != prev.risk && n >= 6 && !points;
    if own_subject || new_risk || (closed && n >= 4 && !(points && n <= 8)) {
        return Relation::New;
    }
    let located = n >= 8
        && t.raw.split_whitespace().any(|w| {
            let w = w.trim_end_matches(['.', ',', '?']);
            (w.contains('/') && w.contains('.'))
                || [
                    ".py", ".rs", ".go", ".js", ".ts", ".tsx", ".java", ".rb", ".cpp",
                ]
                .iter()
                .any(|e| w.ends_with(e))
        });
    if located && !points && !shares && (other || closed || t.opens("write create implement")) {
        return Relation::New;
    }
    let work = prev.domain != Domain::Chat;
    // A full ask of its own: a verb and a new object.
    let indefinite = t
        .words
        .get(t.start + 1)
        .is_some_and(|w| matches!(w.as_str(), "a" | "an" | "some" | "me" | "us" | "my" | "our"));
    let new_object = t.opens("write create build draft compose implement design develop generate plan prove derive refactor research") && (indefinite || n >= 8);
    if new_object && other && t.opens("prove derive") && !shares {
        return Relation::New;
    }
    let picks_from = t.said(&[
        "the riskiest",
        "the first",
        "the last",
        "the second",
        "the top",
        "the worst",
        "the best of",
    ]) && t.opens("draft write list summarize expand")
        && !indefinite;
    if picks_from && work {
        return Relation::Continuation;
    }
    if new_object && !points && !(shares && !indefinite) {
        return Relation::New;
    }
    if other && fresh.standalone && !(points && n <= 8) && !(shares && n <= 12 && !indefinite) {
        return Relation::New;
    }
    if work {
        if !points && !shares && t.opens("explain describe") && n >= 4 {
            return Relation::New;
        }
        if points && n <= 16 {
            return Relation::Continuation;
        }
        if shares && n <= 16 {
            return Relation::Continuation;
        }
        if fresh.standalone && n >= 7 && (t.opens("write explain prove solve calculate compare plan debug implement refactor research translate summarize find search add") || indefinite) {
            return Relation::New;
        }
        if t.opens(EDIT_FOLLOW) && n <= 12 && !(fresh.clear && indefinite && n >= 7) {
            return Relation::Continuation;
        }
        if !fresh.clear && n <= 14 {
            // A self-contained question about something else starts over.
            let asks_new = t.question()
                && (t.opens_with(&[
                    "what should i",
                    "what's a",
                    "what is a",
                    "why is the",
                    "why do",
                    "what's your",
                    "what is the",
                    "what's the",
                    "who",
                    "how many",
                    "how do you",
                    "how tall",
                    "how far",
                    "tell me",
                    "is a",
                    "is an",
                    "do you",
                ]) || t.said(&["what do you think about"]));
            let chatty = t.opens("tell recommend suggest")
                || t.has(PLAY)
                || t.said(&[
                    "fun fact",
                    "fun facts",
                    "long day",
                    "i'm bored",
                    "taking a break",
                    "taking a quick break",
                ]);
            if chatty
                || (asks_new
                    && !t.opens_with(&[
                        "what should i check",
                        "what should i do",
                        "what should i try",
                    ]))
            {
                return Relation::New;
            }
            return Relation::Continuation;
        }
        if !t.question() && n <= 14 && !fresh.standalone {
            return Relation::Continuation;
        }
        return if now.domain == prev.domain && !t.question() && n <= 10 && !indefinite {
            Relation::Continuation
        } else {
            Relation::New
        };
    }
    // After chat.
    if fresh.clear
        || t.has(PLAY)
        || t.opens("tell recommend suggest explain describe give")
        || t.said(&["fun fact", "fun facts"])
    {
        return if points && n <= 8 && !fresh.clear && !t.has(PLAY) {
            Relation::Continuation
        } else {
            Relation::New
        };
    }
    if points || shares {
        return Relation::Continuation;
    }
    if !t.question() && n <= 16 && !(n > 8 && t.opens_with(&["i had", "i have", "i just"])) {
        return Relation::Continuation;
    }
    if n <= 5
        && t.opens("really why how which what")
        && !t.opens_with(&["why is the", "why do", "why are"])
        && !t.opens_with(&["what's", "what is", "how many", "how tall"])
    {
        return Relation::Continuation;
    }
    Relation::New
}

const COMMON: &str = "that this with from have what when where which would could should \
    about there their them they then than into your just like make some more want need \
    know think does doing done been were will please help write give tell show also \
    only very much many over under after before again because really thing things \
    something good best better time today work works using used take look find check \
    explain going want what's that's it's here";

/// Whether the turn repeats a telling word of the last few asks.
fn shares_topic(t: &Text, prior: &[String]) -> bool {
    let telling = |w: &str| w.len() >= 4 && !COMMON.split_whitespace().any(|c| c == w);
    let stem = |w: &str| w.trim_end_matches('s').chars().take(6).collect::<String>();
    let mine: Vec<String> = t
        .words
        .iter()
        .filter(|w| telling(w))
        .map(|w| stem(w))
        .collect();
    if mine.is_empty() {
        return false;
    }
    prior.iter().rev().take(3).any(|p| {
        let p = Text::new(&excerpt(ask::own_words(p)));
        p.words
            .iter()
            .any(|w| telling(w) && mine.contains(&stem(w)))
    })
}

#[cfg(test)]
#[path = "task_profile_tests.rs"]
mod tests;
