// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Hand-written command splitter.
//! Tree-sitter-bash is a C build this tree cannot prove on Windows MSVC, so anything
//! that is not a plain sequence of words (subshells, backticks, `$(...)`, heredocs,
//! and file redirects we cannot classify) prompts instead of auto-allowing.
//! Splits on `&&`, `||`, `;`, `|`, and newlines. Peels `timeout`, `nice`, `ionice`,
//! `chrt`, `stdbuf`, `env`, and leading `NAME=value` assignments.

use crate::perm::risk::{self, EnvRisk};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub command: String,
    pub words: Vec<String>,
    pub pipe_in: bool,
    pub readonly: bool,
    pub eligible: bool,
    pub dangerous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// `None` when the script is not a plain word sequence. Allow and read-only auto do not apply.
    pub segments: Option<Vec<Seg>>,
    /// Peeled commands we could still see, including an `env -S` payload.
    pub probes: Vec<String>,
    pub dangerous: bool,
}

struct RawSeg {
    words: Vec<String>,
    pipe_in: bool,
}

enum Strip {
    Inner {
        words: Vec<String>,
        env_risk: EnvRisk,
    },
    Opaque {
        payload: Option<String>,
    },
}

struct Peel {
    words: Vec<String>,
    eligible: bool,
    dangerous_env: bool,
    opaque: bool,
    payload: Option<String>,
}

pub fn analyze(script: &str) -> Facts {
    analyze_with(script, host_powershell())
}

#[cfg(test)]
thread_local! {
    /// The shell a test reads commands as, whatever box it runs on.
    pub(super) static TEST_POWERSHELL: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

fn host_powershell() -> bool {
    #[cfg(test)]
    if let Some(powershell) = TEST_POWERSHELL.get() {
        return powershell;
    }
    cfg!(windows)
}

/// `powershell` is the shell that will run the script. There a backslash is
/// a plain character (a path separator), not an escape.
pub fn analyze_with(script: &str, powershell: bool) -> Facts {
    analyze_depth(script, powershell, 0)
}

/// The words of `script` when it is one plain command run as written: one
/// segment, with no `NAME=value` before it and no wrapper (`env`, `nice`,
/// `timeout`, …) peeled off it. `None` otherwise.
pub fn bare_command(script: &str) -> Option<Vec<String>> {
    let [seg] = <[Seg; 1]>::try_from(analyze(script).segments?).ok()?;
    let [raw] = <[RawSeg; 1]>::try_from(split_words(script, cfg!(windows))?).ok()?;
    (raw.words == seg.words).then_some(seg.words)
}

/// `words` as one command that reads back as the same words, in sh and in
/// PowerShell: a word with anything but plain characters goes in single
/// quotes, and a `'` in it in double quotes (`'it'"'"'s'`). A remembered
/// grant is stored this way, so `git commit -m "a && b"` stays one command.
pub fn render(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(
                            c,
                            '-' | '_'
                                | '.'
                                | '/'
                                | ':'
                                | ','
                                | '+'
                                | '@'
                                | '%'
                                | '='
                                | '~'
                                | '*'
                                | '?'
                                | '['
                                | ']'
                                | '^'
                        )
                });
            if plain {
                word.clone()
            } else {
                let quoted: Vec<String> =
                    word.split('\'').map(|part| format!("'{part}'")).collect();
                quoted.join("\"'\"")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The words of `grant` when it is one plain command, as [`Seg::words`]
/// holds them; `None` otherwise.
pub fn grant_words(grant: &str) -> Option<Vec<String>> {
    let segs = analyze(grant).segments?;
    <[Seg; 1]>::try_from(segs).ok().map(|[seg]| seg.words)
}

fn analyze_depth(script: &str, powershell: bool, depth: usize) -> Facts {
    if depth > 4 {
        return Facts {
            segments: None,
            probes: Vec::new(),
            dangerous: true,
        };
    }
    let Some(raw) = split_words(script, powershell) else {
        return Facts {
            segments: None,
            probes: Vec::new(),
            dangerous: true,
        };
    };
    let mut segs = Vec::new();
    let mut probes = Vec::new();
    let mut dangerous = false;
    for raw_seg in raw {
        let (words, assign_risk) = strip_assignments(&raw_seg.words);
        if words.is_empty() {
            return Facts {
                segments: None,
                probes,
                dangerous: true,
            };
        }
        let peel = peel_wrappers(&words);
        if assign_risk == EnvRisk::Injection {
            dangerous = true;
        }
        dangerous |= peel.dangerous_env;
        if peel.opaque {
            if let Some(payload) = peel.payload {
                let inner = analyze_depth(&payload, powershell, depth + 1);
                probes.extend(inner.probes);
            }
            return Facts {
                segments: None,
                probes,
                dangerous: true,
            };
        }
        // The words peeled off before the command (assignments, wrappers
        // and the values they read) are never read as the command, so a
        // glob there can expand into the program that runs (`timeout *
        // git log` runs `timeout 0 sh zz git log`). Such a segment earns
        // no pass.
        let peeled_off = raw_seg.words.len().saturating_sub(peel.words.len());
        let globbed = raw_seg.words[..peeled_off]
            .iter()
            .any(|word| word.contains(risk::GLOB));
        let eligible = peel.eligible && assign_risk == EnvRisk::Safe && !globbed;
        let seg_danger = risk::is_dangerous(&peel.words)
            || peel.dangerous_env
            || assign_risk == EnvRisk::Injection;
        dangerous |= seg_danger;
        let command = peel.words.join(" ");
        if !command.is_empty() {
            probes.push(command.clone());
        }
        let readonly = eligible && !seg_danger && risk::is_readonly(&peel.words);
        segs.push(Seg {
            command,
            words: peel.words,
            pipe_in: raw_seg.pipe_in,
            readonly,
            eligible,
            dangerous: seg_danger,
        });
    }
    if segs.is_empty() {
        return Facts {
            segments: None,
            probes,
            dangerous: true,
        };
    }
    if pipeline_to_shell(&segs) {
        dangerous = true;
    }
    Facts {
        segments: Some(segs),
        probes,
        dangerous,
    }
}

fn pipeline_to_shell(segs: &[Seg]) -> bool {
    let mut group: Vec<&Seg> = Vec::new();
    let mut hit = false;
    for seg in segs {
        if !seg.pipe_in && !group.is_empty() {
            hit |= group_is_curl_sh(&group);
            group.clear();
        }
        group.push(seg);
    }
    hit || group_is_curl_sh(&group)
}

fn group_is_curl_sh(group: &[&Seg]) -> bool {
    group.len() >= 2
        && group.iter().any(|seg| risk::is_downloader(&seg.words))
        && group.iter().any(|seg| risk::is_shell_consumer(&seg.words))
}

fn strip_assignments(words: &[String]) -> (Vec<String>, EnvRisk) {
    let mut i = 0usize;
    let mut risk = EnvRisk::Safe;
    while let Some(name) = words.get(i).and_then(|word| assignment_name(word)) {
        risk = worse(risk, risk::env_key_risk(name));
        i += 1;
    }
    (words.get(i..).unwrap_or_default().to_vec(), risk)
}

fn worse(a: EnvRisk, b: EnvRisk) -> EnvRisk {
    match (a, b) {
        (EnvRisk::Injection, _) | (_, EnvRisk::Injection) => EnvRisk::Injection,
        (EnvRisk::Unvetted, _) | (_, EnvRisk::Unvetted) => EnvRisk::Unvetted,
        _ => EnvRisk::Safe,
    }
}

fn assignment_name(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let mut bytes = name.bytes();
    let first = bytes.next()?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    if name.len() > 128 {
        return None;
    }
    bytes
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        .then_some(name)
}

fn peel_wrappers(words: &[String]) -> Peel {
    let mut current = words.to_vec();
    let mut eligible = true;
    let mut dangerous_env = false;
    for _ in 0..8 {
        if wrapper_kind(&current).is_none() {
            return Peel {
                words: current,
                eligible,
                dangerous_env,
                opaque: false,
                payload: None,
            };
        }
        // A wrapper run from a path could be any program. Keep peeling so the
        // wrapped command is still judged, but it earns no pass.
        if !current.first().is_some_and(|tok| risk::trusted_head(tok)) {
            eligible = false;
        }
        match strip_one(&current) {
            Strip::Inner { words, env_risk } => {
                if env_risk == EnvRisk::Injection {
                    dangerous_env = true;
                }
                if env_risk != EnvRisk::Safe {
                    eligible = false;
                }
                current = words;
            }
            Strip::Opaque { payload } => {
                return Peel {
                    words: current,
                    eligible: false,
                    dangerous_env,
                    opaque: true,
                    payload,
                };
            }
        }
    }
    Peel {
        words: current,
        eligible: false,
        dangerous_env,
        opaque: true,
        payload: None,
    }
}

fn wrapper_kind(words: &[String]) -> Option<&'static str> {
    let base = risk::program_name(words.first()?);
    match base.as_str() {
        "timeout" => Some("timeout"),
        "nice" => Some("nice"),
        "ionice" => Some("ionice"),
        "chrt" => Some("chrt"),
        "stdbuf" => Some("stdbuf"),
        "env" => Some("env"),
        _ => None,
    }
}

fn strip_one(words: &[String]) -> Strip {
    let Some(kind) = wrapper_kind(words) else {
        return Strip::Opaque { payload: None };
    };
    let mut i = 1usize;
    match kind {
        "timeout" => {
            while words.get(i).is_some_and(|tok| tok.starts_with('-')) {
                if matches!(
                    words.get(i).map(String::as_str),
                    Some("-k" | "-s" | "--kill-after" | "--signal")
                ) {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            i += 1;
        }
        "nice" => {
            while words.get(i).is_some_and(|tok| tok.starts_with('-')) {
                if matches!(
                    words.get(i).map(String::as_str),
                    Some("-n" | "--adjustment")
                ) {
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
        "ionice" => {
            while words.get(i).is_some_and(|tok| tok.starts_with('-')) {
                if matches!(
                    words.get(i).map(String::as_str),
                    Some(
                        "-c" | "-n"
                            | "-p"
                            | "-P"
                            | "-u"
                            | "--class"
                            | "--classdata"
                            | "--pid"
                            | "--pgid"
                            | "--uid"
                    )
                ) {
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
        "chrt" => {
            while words.get(i).is_some_and(|tok| tok.starts_with('-')) {
                i += 1;
            }
            i += 1;
        }
        "stdbuf" => {
            while words.get(i).is_some_and(|tok| tok.starts_with('-')) {
                if matches!(words.get(i).map(String::as_str), Some("-i" | "-o" | "-e")) {
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
        "env" => return strip_env(words),
        _ => return Strip::Opaque { payload: None },
    }
    match words.get(i..) {
        Some(inner) if !inner.is_empty() => Strip::Inner {
            words: inner.to_vec(),
            env_risk: EnvRisk::Safe,
        },
        _ => Strip::Opaque { payload: None },
    }
}

/// `env`'s wrapped command. Changing the folder it runs in (`-C`), the
/// path its name is looked up on (`-P`) or the name it runs under (`-a`,
/// which git reads its command from) makes it a command the words don't
/// show, so the segment earns no pass, as with an unvetted variable.
fn strip_env(words: &[String]) -> Strip {
    let mut i = 1usize;
    let mut risk = EnvRisk::Safe;
    while let Some(tok) = words.get(i).map(String::as_str) {
        if tok == "--" {
            i += 1;
            break;
        }
        if tok == "-" {
            i += 1;
            continue;
        }
        if !tok.starts_with('-') {
            if let Some(name) = assignment_name(tok) {
                risk = worse(risk, risk::env_key_risk(name));
                i += 1;
                continue;
            }
            break;
        }
        if tok == "--split-string" {
            let payload = words.get(i + 1).cloned();
            return Strip::Opaque { payload };
        }
        if let Some(payload) = tok.strip_prefix("--split-string=") {
            let payload = if payload.is_empty() {
                None
            } else {
                Some(payload.to_string())
            };
            return Strip::Opaque { payload };
        }
        if tok == "-S" {
            let payload = words.get(i + 1).cloned();
            return Strip::Opaque { payload };
        }
        if let Some(payload) = tok.strip_prefix("-S") {
            if !payload.is_empty() && !payload.starts_with('-') {
                return Strip::Opaque {
                    payload: Some(payload.to_string()),
                };
            }
        }
        if tok.starts_with("--") {
            if matches!(
                tok,
                "--ignore-environment" | "--null" | "--debug" | "--version" | "--help"
            ) {
                i += 1;
                continue;
            }
            if tok == "--chdir" || tok == "--unset" || tok == "--path" || tok == "--argv0" {
                if words.get(i + 1).is_none() {
                    return Strip::Opaque { payload: None };
                }
                if tok != "--unset" {
                    risk = worse(risk, EnvRisk::Unvetted);
                }
                i += 2;
                continue;
            }
            if tok.starts_with("--chdir=")
                || tok.starts_with("--unset=")
                || tok.starts_with("--path=")
                || tok.starts_with("--argv0=")
            {
                if !tok.starts_with("--unset=") {
                    risk = worse(risk, EnvRisk::Unvetted);
                }
                i += 1;
                continue;
            }
            return Strip::Opaque { payload: None };
        }
        let body = tok.trim_start_matches('-');
        if body.is_empty() {
            return Strip::Opaque { payload: None };
        }
        let mut idx = 0usize;
        let chars: Vec<char> = body.chars().collect();
        let mut consumed = false;
        while idx < chars.len() {
            match chars[idx] {
                'i' | 'v' | '0' => idx += 1,
                'S' => {
                    let glued: String = chars.get(idx + 1..).unwrap_or(&[]).iter().collect();
                    let payload = if glued.is_empty() {
                        words.get(i + 1).cloned()
                    } else {
                        Some(glued)
                    };
                    return Strip::Opaque { payload };
                }
                'u' | 'C' | 'P' | 'a' => {
                    if chars[idx] != 'u' {
                        risk = worse(risk, EnvRisk::Unvetted);
                    }
                    let glued = idx + 1 < chars.len();
                    if glued {
                        i += 1;
                    } else if words.get(i + 1).is_none() {
                        return Strip::Opaque { payload: None };
                    } else {
                        i += 2;
                    }
                    consumed = true;
                    break;
                }
                _ => return Strip::Opaque { payload: None },
            }
        }
        if !consumed {
            i += 1;
        }
    }
    match words.get(i..) {
        Some(inner) if !inner.is_empty() => Strip::Inner {
            words: inner.to_vec(),
            env_risk: risk,
        },
        _ => Strip::Opaque { payload: None },
    }
}

fn split_words(script: &str, powershell: bool) -> Option<Vec<RawSeg>> {
    // PowerShell also opens and closes a string at a curly quote, so where a
    // string ends there cannot be told from the ASCII quotes alone.
    if powershell && script.contains(|c: char| ('\u{2018}'..='\u{201e}').contains(&c)) {
        return None;
    }
    let chars: Vec<char> = script.chars().collect();
    let mut i = 0usize;
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    // A quote or an escape wrote part of the word in `cur`. Such a word has
    // started even while `cur` is empty (`''`), and is never a descriptor.
    let mut quoted = false;
    let mut quote: Option<char> = None;
    let mut segs: Vec<RawSeg> = Vec::new();
    let mut pipe_in = false;

    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
                i += 1;
                continue;
            }
            if q == '"' && c == '\\' && !powershell {
                let next = *chars.get(i + 1)?;
                if next == '$' || next == '`' {
                    return None;
                }
                if matches!(next, '"' | '\\' | '\n') {
                    if next != '\n' {
                        cur.push(next);
                    }
                } else {
                    cur.push('\\');
                    cur.push(next);
                }
                i += 2;
                continue;
            }
            if q == '"' && (c == '$' || c == '`') {
                return None;
            }
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '\\' && !powershell {
            match chars.get(i + 1).copied() {
                Some('\n') => i += 2,
                Some(next) => {
                    cur.push(next);
                    quoted = true;
                    i += 2;
                }
                None => return None,
            }
            continue;
        }
        if c == '\'' || c == '"' {
            quote = Some(c);
            quoted = true;
            i += 1;
            continue;
        }
        if matches!(c, '`' | '$' | '(' | ')' | '{' | '}') {
            return None;
        }
        // `#` starts a comment only where a word would start. PowerShell
        // ends the comment at a return as well.
        if c == '#' && cur.is_empty() && !quoted {
            while i < chars.len() && chars[i] != '\n' && !(powershell && chars[i] == '\r') {
                i += 1;
            }
            continue;
        }
        if c == '\n' || c == ';' || (c == '\r' && powershell) {
            flush_word(&mut cur, &mut quoted, &mut words);
            end_seg(&mut segs, &mut words, pipe_in, true)?;
            pipe_in = false;
            i += 1;
            continue;
        }
        if c == '&' {
            if chars.get(i + 1) == Some(&'&') {
                flush_word(&mut cur, &mut quoted, &mut words);
                end_seg(&mut segs, &mut words, pipe_in, false)?;
                pipe_in = false;
                i += 2;
                continue;
            }
            if chars.get(i + 1) == Some(&'>') {
                let start = if chars.get(i + 2) == Some(&'>') {
                    i + 3
                } else {
                    i + 2
                };
                let (target, next) = read_word(&chars, start, powershell)?;
                if !safe_sink(&target) {
                    return None;
                }
                i = next;
                continue;
            }
            return None;
        }
        if c == '|' {
            if chars.get(i + 1) == Some(&'|') {
                flush_word(&mut cur, &mut quoted, &mut words);
                end_seg(&mut segs, &mut words, pipe_in, false)?;
                pipe_in = false;
                i += 2;
                continue;
            }
            if chars.get(i + 1) == Some(&'&') {
                return None;
            }
            flush_word(&mut cur, &mut quoted, &mut words);
            end_seg(&mut segs, &mut words, pipe_in, false)?;
            pipe_in = true;
            i += 1;
            continue;
        }
        if c == '>' || c == '<' {
            // A number is a descriptor only when every digit was written bare.
            let fd = !quoted && !cur.is_empty() && cur.chars().all(|c| c.is_ascii_digit());
            i = consume_redirect(&chars, i, &mut cur, fd, powershell)?;
            continue;
        }
        if c == ' ' || c == '\t' {
            flush_word(&mut cur, &mut quoted, &mut words);
            i += 1;
            continue;
        }
        // Bash reads any other blank (a return, a no-break space) as part of
        // the word, so a `#` after it is not a comment. Shells differ on
        // these, so they ask.
        if c.is_whitespace() {
            return None;
        }
        cur.push(c);
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    flush_word(&mut cur, &mut quoted, &mut words);
    if !words.is_empty() {
        segs.push(RawSeg { words, pipe_in });
    }
    if segs.is_empty() {
        None
    } else {
        Some(segs)
    }
}

fn flush_word(cur: &mut String, quoted: &mut bool, words: &mut Vec<String>) {
    if !cur.is_empty() || *quoted {
        words.push(std::mem::take(cur));
    }
    *quoted = false;
}

fn end_seg(
    segs: &mut Vec<RawSeg>,
    words: &mut Vec<String>,
    pipe_in: bool,
    soft: bool,
) -> Option<()> {
    if words.is_empty() {
        if segs.is_empty() && soft {
            return Some(());
        }
        return None;
    }
    segs.push(RawSeg {
        words: std::mem::take(words),
        pipe_in,
    });
    Some(())
}

fn consume_redirect(
    chars: &[char],
    i: usize,
    cur: &mut String,
    fd: bool,
    powershell: bool,
) -> Option<usize> {
    if chars.get(i) == Some(&'>') {
        let mut j = i + 1;
        if chars.get(j) == Some(&'>') {
            j += 1;
        }
        if chars.get(j) == Some(&'&') {
            let next = fd_copy_end(chars, j + 1, powershell)?;
            if fd || cur.is_empty() {
                cur.clear();
                return Some(next);
            }
            return None;
        }
        let (target, next) = read_word(chars, skip_ws(chars, j), powershell)?;
        if safe_sink(&target) && (fd || cur.is_empty()) {
            cur.clear();
            return Some(next);
        }
        return None;
    }
    let j = i + 1;
    if chars.get(j) == Some(&'<') {
        return None;
    }
    if chars.get(j) == Some(&'&') {
        let next = fd_copy_end(chars, j + 1, powershell)?;
        if fd || cur.is_empty() {
            cur.clear();
            return Some(next);
        }
        return None;
    }
    let (target, next) = read_word(chars, skip_ws(chars, j), powershell)?;
    if safe_sink(&target) && (fd || cur.is_empty()) {
        cur.clear();
        return Some(next);
    }
    None
}

/// After `>&` or `<&`: a descriptor number or `-` on its own copies or closes
/// a descriptor. A longer word (`2notes.txt`) is a file to write.
fn fd_copy_end(chars: &[char], j: usize, powershell: bool) -> Option<usize> {
    if !chars
        .get(j)
        .is_some_and(|c| c.is_ascii_digit() || *c == '-')
    {
        return None;
    }
    let (target, next) = read_word(chars, j, powershell)?;
    (target == "-" || target.bytes().all(|b| b.is_ascii_digit())).then_some(next)
}

fn read_word(chars: &[char], mut i: usize, powershell: bool) -> Option<(String, usize)> {
    i = skip_ws(chars, i);
    if i >= chars.len() {
        return None;
    }
    let mut out = String::new();
    let mut quote = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
                i += 1;
                continue;
            }
            if c == '$' || c == '`' {
                return None;
            }
            out.push(c);
            i += 1;
            continue;
        }
        if c == '\'' || c == '"' {
            quote = Some(c);
            i += 1;
            continue;
        }
        if c.is_whitespace() || matches!(c, '&' | '|' | ';' | '\n' | '<' | '>') {
            break;
        }
        if c == '\\' && !powershell {
            i += 1;
            out.push(*chars.get(i)?);
            i += 1;
            continue;
        }
        if matches!(c, '`' | '$' | '(' | ')') {
            return None;
        }
        out.push(c);
        i += 1;
    }
    if quote.is_some() || out.is_empty() {
        None
    } else {
        Some((out, i))
    }
}

fn skip_ws(chars: &[char], mut i: usize) -> usize {
    while chars.get(i).is_some_and(|c| matches!(c, ' ' | '\t')) {
        i += 1;
    }
    i
}

fn safe_sink(target: &str) -> bool {
    matches!(target, "/dev/null" | "/dev/stdout" | "/dev/stderr")
}

/// Every command `script` may run, read loosely, for deny rules only. A
/// variable, a redirect or a block never hides the commands after it.
pub(super) fn deny_probes(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    loose_probes(script, host_powershell(), 0, &mut out);
    out.sort();
    out.dedup();
    out
}

fn loose_probes(script: &str, powershell: bool, depth: usize, out: &mut Vec<String>) {
    if depth > 4 {
        return;
    }
    let mut scan = Loose {
        chars: script.chars().collect(),
        i: 0,
        powershell,
        unsure: false,
        found: Vec::new(),
    };
    scan.commands(None, 0);
    if scan.unsure {
        // Where a quote or a block ends is unclear, so read every piece.
        scan.found.extend(
            script
                .split(['\n', '\r', ';', '&', '|', '(', ')', '{', '}', '`'])
                .map(|piece| {
                    piece
                        .split_whitespace()
                        .map(|word| word.replace(['\'', '"'], ""))
                        .collect()
                }),
        );
    }
    for words in scan.found {
        loose_command(&words, powershell, depth, out);
    }
}

fn push_probe(out: &mut Vec<String>, words: &[String]) {
    let text = words.join(" ");
    if !text.is_empty() {
        out.push(text);
    }
}

fn loose_command(words: &[String], powershell: bool, depth: usize, out: &mut Vec<String>) {
    push_probe(out, words);
    let mut rest = words;
    while let Some(head) = rest.first() {
        let name = risk::program_name(head);
        let skip = if powershell && head.starts_with('$') {
            match rest.get(1).map(String::as_str) {
                Some("=" | "+=") => 2,
                _ if head.ends_with('=') => 1,
                _ => break,
            }
        } else if assignment_name(head).is_some() {
            1
        } else {
            match name.as_str() {
                "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "."
                | "nohup" | "builtin" | "setsid" | "time" => 1 + flags(&rest[1..], &[]),
                "exec" => 1 + flags(&rest[1..], &["-a"]),
                "command" if !matches!(rest.get(1).map(String::as_str), Some("-v" | "-V")) => {
                    1 + flags(&rest[1..], &[])
                }
                "sudo" | "doas" | "pkexec" => {
                    1 + flags(&rest[1..], &["-u", "-g", "-C", "-D", "-h", "-p", "-U"])
                }
                "xargs" => 1 + flags(&rest[1..], &["-I", "-n", "-P", "-L", "-d", "-E", "-s"]),
                "eval" | "iex" | "invoke-expression" => {
                    loose_probes(&rest[1..].join(" "), powershell, depth + 1, out);
                    return;
                }
                _ => match wrapper_kind(rest) {
                    Some(_) => match strip_one(rest) {
                        Strip::Inner { words: inner, .. } => rest.len() - inner.len(),
                        Strip::Opaque { payload } => {
                            if let Some(payload) = payload {
                                loose_probes(&payload, powershell, depth + 1, out);
                            }
                            return;
                        }
                    },
                    None => break,
                },
            }
        };
        rest = &rest[skip.min(rest.len())..];
        push_probe(out, rest);
    }
    let Some(head) = rest.first() else {
        return;
    };
    let name = risk::program_name(head);
    if name != *head {
        let mut named = rest.to_vec();
        named[0] = name.clone();
        push_probe(out, &named);
    }
    let after = |is_flag: &dyn Fn(&str) -> bool| {
        rest.iter()
            .skip(1)
            .position(|word| is_flag(word))
            .map(|at| &rest[at + 2..])
    };
    match name.as_str() {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => {
            let inner = after(&|w| w.starts_with('-') && !w.starts_with("--") && w.contains('c'));
            if let Some(script) = inner.and_then(<[String]>::first) {
                loose_probes(script, false, depth + 1, out);
            }
        }
        "pwsh" | "powershell" => {
            let inner = after(&|w| {
                let w = w.to_ascii_lowercase();
                w.len() > 1 && "-command".starts_with(&w)
            });
            if let Some(script) = inner {
                loose_probes(&script.join(" "), true, depth + 1, out);
            }
        }
        "cmd" => {
            let inner = after(&|w| w.eq_ignore_ascii_case("/c") || w.eq_ignore_ascii_case("/k"));
            if let Some(script) = inner {
                loose_probes(&script.join(" "), true, depth + 1, out);
            }
        }
        _ => {}
    }
}

/// How many leading words are flags, counting the value after each of `valued`.
fn flags(words: &[String], valued: &[&str]) -> usize {
    let mut n = 0;
    while let Some(word) = words.get(n).filter(|w| w.starts_with('-')) {
        n += if valued.contains(&word.as_str()) {
            2
        } else {
            1
        };
        if word == "--" {
            break;
        }
    }
    n
}

struct Loose {
    chars: Vec<char>,
    i: usize,
    powershell: bool,
    unsure: bool,
    found: Vec<Vec<String>>,
}

#[derive(Default)]
struct LooseCmd {
    words: Vec<String>,
    cur: String,
    started: bool,
    /// The word being read is a redirect's target.
    target: bool,
    /// The word being read names a heredoc's end.
    heredoc: bool,
}

impl LooseCmd {
    fn push(&mut self, c: char) {
        self.cur.push(c);
        self.started = true;
    }

    fn end_word(&mut self, heredocs: &mut Vec<String>) {
        if !std::mem::take(&mut self.started) {
            return;
        }
        let word = std::mem::take(&mut self.cur);
        if std::mem::take(&mut self.heredoc) {
            heredocs.push(word);
        } else if !std::mem::take(&mut self.target) {
            self.words.push(word);
        }
    }
}

impl Loose {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.i + ahead).copied()
    }

    fn escape(&self) -> char {
        if self.powershell {
            '`'
        } else {
            '\\'
        }
    }

    fn quote_of(&self, c: char) -> Option<char> {
        match c {
            '\'' | '"' => Some(c),
            '\u{2018}'..='\u{201b}' if self.powershell => Some('\''),
            '\u{201c}'..='\u{201e}' if self.powershell => Some('"'),
            _ => None,
        }
    }

    fn end(&mut self, cmd: &mut LooseCmd, heredocs: &mut Vec<String>) {
        cmd.end_word(heredocs);
        let done = std::mem::take(cmd);
        if !done.words.is_empty() {
            self.found.push(done.words);
        }
    }

    /// Reads commands up to `close`, or to the end.
    fn commands(&mut self, close: Option<char>, depth: usize) {
        if depth > 16 {
            self.unsure = true;
            return;
        }
        let mut cmd = LooseCmd::default();
        let mut heredocs = Vec::new();
        let mut open = 0usize;
        while let Some(c) = self.peek(0) {
            let next = self.peek(1);
            self.i += 1;
            if c == self.escape() {
                self.escaped(&mut cmd);
            } else if Some(c) == close && open == 0 {
                self.end(&mut cmd, &mut heredocs);
                return;
            } else if let Some(q) = self.quote_of(c) {
                cmd.started = true;
                self.quoted(q, &mut cmd, depth);
            } else if !self.substitution(c, &mut cmd, depth) {
                match c {
                    '$' if next == Some('{') => {
                        cmd.push('$');
                        while let Some(inner) = self.peek(0) {
                            self.i += 1;
                            cmd.push(inner);
                            if inner == '}' {
                                break;
                            }
                        }
                    }
                    '#' if !cmd.started => {
                        while self
                            .peek(0)
                            .is_some_and(|c| c != '\n' && !(self.powershell && c == '\r'))
                        {
                            self.i += 1;
                        }
                    }
                    '<' if self.powershell && next == Some('#') => {
                        while self.peek(0).is_some()
                            && !(self.peek(0) == Some('#') && self.peek(1) == Some('>'))
                        {
                            self.i += 1;
                        }
                        self.i += 2;
                    }
                    '&' if next == Some('>') && !self.powershell => {}
                    '<' | '>' => {
                        if cmd.cur.chars().all(|c| c.is_ascii_digit() || c == '*') {
                            cmd.cur.clear();
                            cmd.started = false;
                        }
                        cmd.end_word(&mut heredocs);
                        let mut run = 1;
                        while matches!(self.peek(0), Some('<' | '>' | '&' | '|')) {
                            self.i += 1;
                            run += 1;
                        }
                        if c == '<' && next == Some('<') && run == 2 && !self.powershell {
                            if self.peek(0) == Some('-') {
                                self.i += 1;
                            }
                            cmd.heredoc = true;
                        } else {
                            cmd.target = true;
                        }
                    }
                    '\n' | '\r' => {
                        self.end(&mut cmd, &mut heredocs);
                        for end in heredocs.drain(..) {
                            self.skip_heredoc(&end);
                        }
                    }
                    '(' => {
                        open += 1;
                        self.end(&mut cmd, &mut heredocs);
                    }
                    ')' => {
                        open = open.saturating_sub(1);
                        self.end(&mut cmd, &mut heredocs);
                    }
                    ';' | '&' | '|' | '{' | '}' => self.end(&mut cmd, &mut heredocs),
                    c if c.is_whitespace() => cmd.end_word(&mut heredocs),
                    c => cmd.push(c),
                }
            }
        }
        self.end(&mut cmd, &mut heredocs);
        self.unsure |= close.is_some();
    }

    fn escaped(&mut self, cmd: &mut LooseCmd) {
        match self.peek(0) {
            Some('\n') => self.i += 1,
            Some('\r') if self.peek(1) == Some('\n') => self.i += 2,
            Some(c) => {
                self.i += 1;
                cmd.push(c);
            }
            None => {}
        }
    }

    /// Reads a `$(…)`, `<(…)` or backtick command that `c` opens.
    fn substitution(&mut self, c: char, cmd: &mut LooseCmd, depth: usize) -> bool {
        let close = match c {
            '$' | '<' | '>' if self.peek(0) == Some('(') => ')',
            '@' if self.powershell && self.peek(0) == Some('(') => ')',
            '`' if !self.powershell => '`',
            _ => return false,
        };
        if close == ')' {
            self.i += 1;
        }
        self.commands(Some(close), depth + 1);
        cmd.cur.push_str("$()");
        cmd.started = true;
        true
    }

    fn quoted(&mut self, q: char, cmd: &mut LooseCmd, depth: usize) {
        while let Some(c) = self.peek(0) {
            self.i += 1;
            if self.quote_of(c) == Some(q) {
                return;
            }
            if q == '\'' {
                cmd.push(c);
            } else if c == self.escape() {
                match self.peek(0) {
                    Some('"' | '\\' | '$' | '`' | '\n') => self.escaped(cmd),
                    _ if self.powershell => self.escaped(cmd),
                    _ => cmd.push(c),
                }
            } else if !(matches!(c, '$' | '`') && self.substitution(c, cmd, depth)) {
                cmd.push(c);
            }
        }
        self.unsure = true;
    }

    /// Steps over a heredoc's body. One with no end line was likely no
    /// heredoc, so what follows is still read.
    fn skip_heredoc(&mut self, end: &str) {
        let mut at = self.i;
        while at < self.chars.len() {
            let len = self.chars[at..]
                .iter()
                .position(|c| *c == '\n')
                .unwrap_or(self.chars.len() - at);
            let line: String = self.chars[at..at + len].iter().collect();
            at += len + 1;
            if line.trim() == end {
                self.i = at.min(self.chars.len());
                return;
            }
        }
    }
}
