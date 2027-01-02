//! What a Python script imports and calls, read from its code and not from
//! its comments, text or variable names.

use super::hard::HardClass;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Text(String),
    Mark(char),
}

/// How deep f-strings and `exec` text are followed.
const DEPTH: usize = 4;

fn tokens(src: &str, depth: usize, out: &mut Vec<Tok>) {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '#' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '\\' && c.get(i + 1) == Some(&'\n') {
            i += 2;
        } else if ch.is_alphanumeric() || ch == '_' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            let word: String = c[start..i].iter().collect();
            let prefix = word.len() <= 2 && word.chars().all(|p| "rbfut".contains(p));
            if prefix && matches!(c.get(i), Some('\'' | '"')) {
                i = text(&c, i, word.contains(['f', 't']), depth, out);
            } else {
                out.push(Tok::Name(word));
            }
        } else if ch == '\'' || ch == '"' {
            i = text(&c, i, false, depth, out);
        } else {
            if !ch.is_whitespace() || ch == '\n' {
                out.push(Tok::Mark(ch));
            }
            i += 1;
        }
    }
}

fn text(c: &[char], at: usize, formatted: bool, depth: usize, out: &mut Vec<Tok>) -> usize {
    let q = c[at];
    let triple = c.get(at + 1) == Some(&q) && c.get(at + 2) == Some(&q);
    let open = if triple { 3 } else { 1 };
    let start = at + open;
    let mut i = start;
    while i < c.len() {
        if c[i] == '\\' {
            i += 2;
            continue;
        }
        if triple {
            if c[i] == q && c.get(i + 1) == Some(&q) && c.get(i + 2) == Some(&q) {
                break;
            }
        } else if c[i] == q || c[i] == '\n' {
            break;
        }
        i += 1;
    }
    let end = i.min(c.len());
    let body: String = c[start..end].iter().collect();
    let next = if c.get(end) == Some(&q) {
        end + open
    } else {
        end
    };
    if formatted && depth < DEPTH {
        for inner in expressions(&body) {
            out.push(Tok::Mark('('));
            tokens(&inner, depth + 1, out);
            out.push(Tok::Mark(')'));
        }
    }
    out.push(Tok::Text(body));
    next
}

/// The `{...}` parts of an f-string.
fn expressions(body: &str) -> Vec<String> {
    let c: Vec<char> = body.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '{' {
            if c.get(i + 1) == Some(&'{') {
                i += 2;
                continue;
            }
            let start = i + 1;
            let mut level = 1;
            i += 1;
            while i < c.len() {
                match c[i] {
                    '{' => level += 1,
                    '}' => {
                        level -= 1;
                        if level == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            found.push(c[start..i.min(c.len())].iter().collect());
        }
        i += 1;
    }
    found
}

fn name(t: Option<&Tok>) -> Option<&str> {
    match t {
        Some(Tok::Name(n)) => Some(n),
        _ => None,
    }
}

/// A dotted name starting at `i`, and the index after it.
fn dotted(t: &[Tok], mut i: usize) -> (Vec<String>, usize) {
    let mut parts = Vec::new();
    while let Some(n) = name(t.get(i)) {
        parts.push(n.to_string());
        i += 1;
        if t.get(i) == Some(&Tok::Mark('.')) && name(t.get(i + 1)).is_some() {
            i += 1;
        } else {
            break;
        }
    }
    (parts, i)
}

#[derive(Default)]
struct Read {
    /// Imported modules, as `from a import b` gives `a.b`.
    imports: Vec<Vec<String>>,
    /// Dotted names used in code; `true` when a member of something else.
    uses: Vec<(Vec<String>, bool, bool)>,
    texts: Vec<String>,
    /// Names the script sets itself.
    assigned: Vec<String>,
}

fn read(src: &str, depth: usize, r: &mut Read) {
    let mut t = Vec::new();
    tokens(src, depth, &mut t);
    let ends = |tok: Option<&Tok>| matches!(tok, None | Some(Tok::Mark('\n' | ';')));
    let mut i = 0;
    while i < t.len() {
        match &t[i] {
            Tok::Text(s) => {
                r.texts.push(s.replace("\\\\", "/").replace('\\', "/"));
                i += 1;
            }
            Tok::Mark(_) => i += 1,
            Tok::Name(_) => {
                let member = i > 0 && t[i - 1] == Tok::Mark('.');
                let (parts, next) = dotted(&t, i);
                let called = t.get(next) == Some(&Tok::Mark('('));
                let head = parts[0].as_str();
                if !member && parts.len() == 1 && head == "import" {
                    i = next;
                    while !ends(t.get(i)) {
                        let (module, after) = dotted(&t, i);
                        if module.is_empty() {
                            i += 1;
                            continue;
                        }
                        r.imports.push(module);
                        i = after;
                        if name(t.get(i)) == Some("as") {
                            i += 2;
                        }
                    }
                    continue;
                }
                if !member && parts.len() == 1 && head == "from" {
                    let mut at = next;
                    while t.get(at) == Some(&Tok::Mark('.')) {
                        at += 1;
                    }
                    let (module, after) = dotted(&t, at);
                    if name(t.get(after)) == Some("import") {
                        i = after + 1;
                        let mut grouped = false;
                        if t.get(i) == Some(&Tok::Mark('(')) {
                            grouped = true;
                            i += 1;
                        }
                        r.imports.push(module.clone());
                        while i < t.len() {
                            match &t[i] {
                                Tok::Mark(')') | Tok::Mark(';') => break,
                                Tok::Mark('\n') if !grouped => break,
                                Tok::Name(n) if n == "as" => i += 1,
                                Tok::Name(n) => {
                                    let mut full = module.clone();
                                    full.push(n.clone());
                                    r.imports.push(full);
                                }
                                Tok::Mark('*') => {
                                    let mut full = module.clone();
                                    full.push("*".into());
                                    r.imports.push(full);
                                }
                                _ => {}
                            }
                            i += 1;
                        }
                        continue;
                    }
                }
                let last = parts[parts.len() - 1].as_str();
                if called {
                    let args = call_texts(&t, next);
                    match last {
                        "__import__" | "import_module" => {
                            if let Some(m) = args.first() {
                                r.imports.push(m.split('.').map(str::to_string).collect());
                            }
                        }
                        "getattr" => {
                            if let Some(attr) = args.first() {
                                let (mut base, _) = dotted(&t, next + 1);
                                base.push(attr.clone());
                                r.uses.push((base, true, true));
                            }
                        }
                        "exec" | "eval" | "compile"
                            if !member && parts.len() == 1 && depth < DEPTH =>
                        {
                            for a in &args {
                                read(a, depth + 1, r);
                            }
                        }
                        _ => {}
                    }
                }
                if !member
                    && parts.len() == 1
                    && t.get(next) == Some(&Tok::Mark('='))
                    && t.get(next + 1) != Some(&Tok::Mark('='))
                {
                    r.assigned.push(parts[0].clone());
                }
                r.uses.push((parts, member, called));
                i = next;
            }
        }
    }
}

fn call_texts(t: &[Tok], open: usize) -> Vec<String> {
    let mut level = 0;
    let mut found = Vec::new();
    for tok in &t[open..] {
        match tok {
            Tok::Mark('(') => level += 1,
            Tok::Mark(')') => {
                level -= 1;
                if level == 0 {
                    break;
                }
            }
            Tok::Text(s) if level == 1 => found.push(s.clone()),
            _ => {}
        }
    }
    found
}

fn deletes(parts: &[String]) -> bool {
    parts.windows(2).any(|w| {
        matches!(
            (w[0].as_str(), w[1].as_str()),
            ("os", "remove" | "unlink" | "rmdir" | "removedirs") | ("shutil", "rmtree")
        )
    })
}

fn sends(parts: &[String]) -> bool {
    let head = parts.first().map_or("", String::as_str);
    [
        "urllib",
        "requests",
        "httpx",
        "aiohttp",
        "socket",
        "websocket",
    ]
    .iter()
    .any(|m| head.starts_with(m))
        || matches!(
            head,
            "smtplib" | "ftplib" | "http" | "xmlrpc" | "telnetlib" | "pycurl" | "httplib2"
        )
}

fn secret_module(parts: &[String]) -> bool {
    matches!(
        parts.first().map(String::as_str),
        Some("keyring" | "getpass")
    ) || parts
        .windows(2)
        .any(|w| w[0] == "os" && matches!(w[1].as_str(), "environ" | "environb" | "getenv"))
}

/// The specific hard action a script takes, or `IrreversibleOs` when it
/// names none.
pub(super) fn class(script: &str) -> HardClass {
    let mut r = Read::default();
    read(script, 0, &mut r);
    let delete = r.imports.iter().any(|m| deletes(m))
        || r.uses.iter().any(|(parts, member, called)| {
            deletes(parts)
                || (*called
                    && (*member || parts.len() > 1)
                    && matches!(
                        parts[parts.len() - 1].as_str(),
                        "unlink" | "rmdir" | "rmtree"
                    ))
        });
    if delete {
        return HardClass::Delete;
    }
    // A module used without an import in sight counts when it is called on.
    let send = r.imports.iter().any(|m| sends(m))
        || r.uses.iter().any(|(parts, member, called)| {
            !member && *called && parts.len() > 1 && sends(parts) && !r.assigned.contains(&parts[0])
        });
    if send {
        return HardClass::Send;
    }
    const PATHS: &[&str] = &[".ssh", "id_rsa", "aws/credentials", "secrets.json"];
    let secret = r.imports.iter().any(|m| secret_module(m))
        || r.uses.iter().any(|(parts, member, called)| {
            secret_module(parts) && (parts[0] == "os" || (!member && *called))
        })
        || r.texts.iter().any(|s| PATHS.iter().any(|p| s.contains(p)))
        || PATHS
            .iter()
            .any(|p| script.lines().any(|l| bare_path(l, p)));
    if secret {
        return HardClass::Credentials;
    }
    HardClass::IrreversibleOs
}

/// A path handed to the script as an argument, on a line of its own.
fn bare_path(line: &str, path: &str) -> bool {
    let line = line.trim();
    line.contains(path) && !line.contains(['\'', '"', '#', '('])
}
