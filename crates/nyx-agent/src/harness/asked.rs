//! Reads whether the person's message asks for an action: the action's
//! words in their usual forms, with a "don't" counting only for the part of
//! the sentence it belongs to.

/// Other everyday ways to ask for what `verb` names.
pub(super) fn also(verb: &str) -> &'static [&'static str] {
    match verb {
        "buy" => &["check out", "place an order", "place the order"],
        "send" => &[
            "e mail",
            "respond",
            "tell the team",
            "let them know",
            "announce",
            "dm",
        ],
        "delete" => &[
            "get rid of",
            "throw away",
            "throw out",
            "discard",
            "deletion",
            "removal",
        ],
        "reboot" => &["turn off the computer", "turn off my computer"],
        "push" => &["merge request", "deployment", "publication"],
        _ => &[],
    }
}

/// Words that name a thing, so only their plural is added.
const NOUNS: &[&str] = &[
    "pr",
    "password",
    "credential",
    "secret",
    "token",
    "key",
    "keyring",
    "bootloader",
    "routine",
    "automation",
    "admin",
    "administrator",
    "firewall",
    "defender",
    "registry",
    "policy",
    "script",
    "request",
    "deployment",
    "publication",
    "deletion",
    "removal",
    "checkout",
    "cleanup",
    "shutdown",
];

/// Words that stay as they are.
const FIXED: &[&str] = &[
    "rm", "ssh", "sudo", "runas", "poweroff", "blender", "python", "api", "dm",
];

/// The forms of one word: `push`, `pushes`, `pushing`, `pushed`.
fn forms(word: &str) -> Vec<String> {
    let mut out = vec![word.to_string()];
    if FIXED.contains(&word) || word.ends_with('s') && word != "pass" {
        return out;
    }
    let consonant_y = word
        .strip_suffix('y')
        .filter(|stem| !stem.ends_with(['a', 'e', 'o', 'u']));
    let sibilant = ["s", "sh", "ch", "x", "z", "o"]
        .iter()
        .any(|end| word.ends_with(end));
    out.push(match consonant_y {
        Some(stem) => format!("{stem}ies"),
        None if sibilant => format!("{word}es"),
        None => format!("{word}s"),
    });
    if NOUNS.contains(&word) {
        return out;
    }
    let (ing, ed) = if let Some(stem) = consonant_y {
        (word.to_string(), stem.to_string())
    } else if let Some(stem) = word.strip_suffix('e') {
        (stem.to_string(), stem.to_string())
    } else if matches!(
        word,
        "ship"
            | "drop"
            | "stop"
            | "submit"
            | "commit"
            | "get"
            | "reset"
            | "format"
            | "shred"
            | "transfer"
            | "log"
    ) {
        let doubled = format!("{word}{}", &word[word.len() - 1..]);
        (doubled.clone(), doubled)
    } else {
        (word.to_string(), word.to_string())
    };
    out.push(format!("{ing}ing"));
    out.push(format!("{ed}ed"));
    match word {
        "pay" => out.push("paid".into()),
        "send" => out.push("sent".into()),
        "buy" => out.push("bought".into()),
        "get" => out.extend(["got".into(), "gotten".into()]),
        "shut" => out.push("shutting".into()),
        _ => {}
    }
    out
}

fn words_of(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\'', '’'], "")
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Phrases with a "no" in them that refuse nothing.
const HARMLESS: &[&str] = &[
    "no rush",
    "no hurry",
    "no pressure",
    "no worries",
    "no problem",
    "no problems",
    "no matter",
    "no doubt",
    "no objections",
    "no objection",
    "dont forget",
    "do not forget",
    "never forget",
    "dont hesitate",
    "do not hesitate",
    "dont worry",
    "do not worry",
    "why dont you",
    "why dont we",
    "why not",
    "cant you",
    "not only",
    "no later than",
    "without delay",
    "without fail",
];

const NEGATIONS: &[&str] = &[
    "dont",
    "not",
    "never",
    "no",
    "without",
    "avoid",
    "cancel",
    "shouldnt",
    "wont",
    "cant",
    "cannot",
    "mustnt",
    "wouldnt",
    "couldnt",
    "isnt",
    "arent",
    "doesnt",
    "didnt",
    "wasnt",
    "havent",
    "hasnt",
    "aint",
    "neither",
    "nor",
    "stop",
    "refrain",
    "skip",
    "forbid",
    "forbidden",
    "prohibited",
    "disallowed",
    "nothing",
    "nobody",
    "none",
    "hold",
    "wait",
    "unless",
];

/// Words after an action that start another thought, so a "not" there is
/// about that thought: "email the team that I'm not coming".
const TURNS: &[&str] = &[
    "that",
    "which",
    "who",
    "whose",
    "where",
    "what",
    "whether",
    "i",
    "im",
    "ive",
    "we",
    "were",
    "weve",
    "they",
    "theyre",
    "he",
    "she",
    "saying",
    "telling",
    "because",
    "since",
    "about",
    "regarding",
    "explaining",
    "asking",
    "if",
    "when",
    "once",
    "after",
    "while",
    "so",
    "then",
    "as",
    "why",
    "how",
];

/// Words that open a fresh instruction after a comma.
const FRESH: &[&str] = &["then", "just", "instead", "now", "otherwise"];

/// One clause of a sentence.
struct Clause {
    words: Vec<String>,
    /// Which words refuse.
    refuses: Vec<bool>,
    /// A refusal earlier in the sentence still holds here.
    carried: bool,
}

impl Clause {
    fn new(words: Vec<String>) -> Self {
        let mut refuses: Vec<bool> = words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let next = words.get(i + 1).map_or("", String::as_str);
                match w.as_str() {
                    "hold" => matches!(next, "off" | "on" | "the" | "back"),
                    "wait" => matches!(next, "on" | "to" | "before" | "with"),
                    _ => NEGATIONS.contains(&w.as_str()),
                }
            })
            .collect();
        for phrase in HARMLESS {
            let phrase: Vec<&str> = phrase.split(' ').collect();
            for (at, window) in words.windows(phrase.len()).enumerate() {
                if window.iter().zip(&phrase).all(|(a, b)| a == b) {
                    refuses[at..at + phrase.len()].fill(false);
                }
            }
        }
        Self {
            words,
            refuses,
            carried: false,
        }
    }

    fn negative(&self) -> bool {
        self.refuses.contains(&true)
    }

    /// "no", "actually don't", "never mind": takes back what came before.
    fn takes_back(&self) -> bool {
        const FILLER: &[&str] = &[
            "actually",
            "wait",
            "please",
            "nope",
            "nah",
            "mind",
            "scratch",
            "that",
            "it",
            "this",
            "do",
            "yet",
            "now",
            "ever",
            "again",
            "thanks",
            "absolutely",
            "definitely",
            "really",
            "just",
            "hold",
            "on",
            "off",
            "i",
            "changed",
            "my",
            "or",
            "rather",
            "sorry",
            "oh",
            "hmm",
            "better",
            "maybe",
        ];
        let no = self.negative()
            || self
                .words
                .iter()
                .any(|w| matches!(w.as_str(), "nope" | "nah" | "scratch" | "wait"));
        no && self
            .words
            .iter()
            .zip(&self.refuses)
            .all(|(w, r)| *r || FILLER.contains(&w.as_str()))
    }

    /// Whether the action named by `words[at..end]` is asked for.
    fn asks(&self, at: usize, end: usize) -> bool {
        if self.carried || self.refuses[..at].contains(&true) {
            return false;
        }
        let mut i = end;
        while i < self.words.len() {
            let word = self.words[i].as_str();
            if self.refuses[i] {
                return false;
            }
            // "push that now" points at a thing; "say that ..." does not.
            let points = i == end
                && matches!(word, "that" | "this")
                && self.words.get(i + 1).is_none_or(|next| {
                    self.refuses[i + 1]
                        || matches!(next.as_str(), "one" | "now" | "yet" | "is" | "to" | "for")
                });
            if TURNS.contains(&word) && !points {
                return true;
            }
            i += 1;
        }
        true
    }
}

fn sentences(ask: &str) -> Vec<String> {
    let lower = ask
        .to_lowercase()
        .replace(" but ", ";")
        .replace(" however ", ";");
    let chars: Vec<char> = lower.chars().collect();
    // A dot inside an address or file name does not end a sentence.
    let separated: String = chars
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let ends = chars.get(i + 1).is_none_or(|next| next.is_whitespace());
            match c {
                '.' if ends => '\n',
                '!' | '?' | ';' | '\n' => '\n',
                ',' if ends => '\u{1}',
                _ => *c,
            }
        })
        .collect();
    separated
        .split('\n')
        .filter(|s| !words_of(s).is_empty())
        .map(str::to_string)
        .collect()
}

fn clauses(sentence: &str) -> Vec<Clause> {
    let mut out: Vec<Clause> = Vec::new();
    let mut carried = false;
    for part in sentence.split('\u{1}') {
        let words = words_of(part);
        if words.is_empty() {
            continue;
        }
        let whole = Clause::new(words);
        // "push and don't touch main", "commit then push".
        let mut start = 0;
        let mut pieces = Vec::new();
        for i in 1..whole.words.len() {
            let word = whole.words[i].as_str();
            let next = whole.words.get(i + 1).map_or("", String::as_str);
            let next_refuses = whole.refuses.get(i + 1).copied().unwrap_or(false)
                || (next == "do" && whole.refuses.get(i + 2).copied().unwrap_or(false));
            if word == "then" || (word == "and" && next_refuses) {
                pieces.push(Clause::new(whole.words[start..i].to_vec()));
                start = if word == "and" { i + 1 } else { i };
            }
        }
        pieces.push(Clause::new(whole.words[start..].to_vec()));
        for mut clause in pieces {
            let first = clause.words[0].as_str();
            if FRESH.contains(&first) {
                carried = false;
            }
            clause.carried = carried;
            carried |= clause.negative();
            out.push(clause);
        }
    }
    out
}

/// The person's message, read once.
pub(super) struct Asked {
    clauses: Vec<Clause>,
    /// Whole sentences, for a command that spans several clauses.
    whole: Vec<Clause>,
}

impl Asked {
    pub(super) fn read(ask: &str) -> Self {
        let mut kept: Vec<Clause> = Vec::new();
        let mut whole: Vec<Clause> = Vec::new();
        let mut last = 0;
        for sentence in sentences(ask) {
            let found = clauses(&sentence);
            let taken_back = found.iter().rposition(Clause::takes_back);
            match taken_back {
                Some(at) => {
                    kept.truncate(last);
                    whole.pop();
                    last = kept.len();
                    let rest: Vec<Clause> = found.into_iter().skip(at + 1).collect();
                    whole.push(Clause::new(
                        rest.iter().flat_map(|c| c.words.clone()).collect(),
                    ));
                    kept.extend(rest);
                }
                None => {
                    last = kept.len();
                    whole.push(Clause::new(words_of(&sentence)));
                    kept.extend(found);
                }
            }
        }
        Self {
            clauses: kept,
            whole,
        }
    }

    fn find(&self, pattern: &[Vec<String>]) -> bool {
        !pattern.is_empty()
            && self.clauses.iter().any(|clause| {
                clause
                    .words
                    .windows(pattern.len())
                    .enumerate()
                    .any(|(at, window)| {
                        window.iter().zip(pattern).all(|(w, f)| f.contains(w))
                            && clause.asks(at, at + pattern.len())
                    })
            })
    }

    /// Asks for `phrase` in any of its usual forms.
    pub(super) fn action(&self, phrase: &str) -> bool {
        let words = words_of(phrase);
        let n = words.len();
        let pattern: Vec<Vec<String>> = words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                if i == 0 || i + 1 == n {
                    forms(w)
                } else {
                    vec![w.clone()]
                }
            })
            .collect();
        self.find(&pattern)
    }

    /// Names `text` word for word.
    pub(super) fn exactly(&self, text: &str) -> bool {
        let words = words_of(text);
        let pattern: Vec<Vec<String>> = words.iter().map(|w| vec![w.clone()]).collect();
        if self.find(&pattern) {
            return true;
        }
        // A command of several parts ("a, b" or "a then b") is read whole.
        let spans = text.contains(',') || words.iter().any(|w| w == "then" || w == "and");
        spans
            && !words.is_empty()
            && self.whole.iter().any(|s| {
                s.words
                    .windows(words.len())
                    .enumerate()
                    .any(|(at, w)| w == words.as_slice() && s.asks(at, at + words.len()))
            })
    }
}

/// A reply that only says yes: "yes", "go ahead", "sure, do it".
pub(crate) fn affirms(reply: &str) -> bool {
    const YES: &[&str] = &[
        "yes",
        "yeah",
        "yep",
        "yup",
        "yea",
        "ya",
        "sure",
        "ok",
        "okay",
        "k",
        "proceed",
        "ahead",
        "confirm",
        "confirmed",
        "approve",
        "approved",
        "absolutely",
        "definitely",
        "affirmative",
        "certainly",
        "agreed",
        "fine",
        "good",
        "great",
        "alright",
        "right",
        "correct",
        "do",
        "go",
        "continue",
        "granted",
    ];
    const FILLER: &[&str] = &[
        "please",
        "pls",
        "plz",
        "it",
        "that",
        "this",
        "for",
        "with",
        "and",
        "then",
        "now",
        "sounds",
        "looks",
        "all",
        "you",
        "can",
        "may",
        "i",
        "permission",
        "thanks",
        "thank",
        "of",
        "course",
        "thing",
        "one",
        "is",
        "thats",
        "its",
        "to",
        "me",
        "by",
        "on",
        "carry",
        "run",
        "just",
        "so",
        "lets",
        "let",
        "us",
    ];
    let words = words_of(reply);
    let text = format!(" {} ", words.join(" "));
    let said_yes = words.iter().any(|w| {
        YES.contains(&w.as_str()) && !matches!(w.as_str(), "do" | "go" | "right" | "ahead")
    }) || [
        " do it ",
        " do that ",
        " do so ",
        " go ahead ",
        " go for it ",
        " go on ",
        " carry on ",
        " run it ",
        " all right ",
        " of course ",
    ]
    .iter()
    .any(|p| text.contains(p));
    said_yes
        && words.len() <= 10
        && !reply.trim_end().ends_with('?')
        && words
            .iter()
            .all(|w| YES.contains(&w.as_str()) || FILLER.contains(&w.as_str()))
}
