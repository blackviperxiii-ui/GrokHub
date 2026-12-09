//! Rails: the hard classes no backup can cover run without a person's yes,
//! inside limits checked here. A step that passes its rail runs; one that
//! trips it, or that no rail can read, is refused with a reason the model can
//! act on. Nothing here parks for a person, save a connection's token, which
//! the person types on its own card.
//!
//! Ship: an agent's own `git push`, pull request and merge. Pushes go to a
//! named branch that is not main or master, never forced; a merge never
//! bypasses the repo's protection; GitHub writes leave main, protection and
//! rulesets alone. A command the reader can't fully read is refused.
//!
//! Send: a send Nyx Agent puts on the wire itself (a connector's send tool or
//! a shell mail command) runs, waits out the Undo hold, and counts toward a
//! rate limit. A recipient or other value found only in outside text is
//! refused. Any other send (a click, keystroke or typing in an app, or a
//! tool Nyx Agent can't hold) can't be held, counted or checked for its
//! recipient, so it is refused and the model uses a connector's send tool. A send whose words hold a key, token or
//! password is refused: secrets never leave.
//!
//! OutsideValue: a call that names a value only outside text this run read
//! named. An address or number is refused: it would reach someone the
//! person never named. A site is checked: a look-alike (`xn--`) name, a
//! command that runs what it fetches, or one that posts or uploads to it, is
//! refused; anything else runs, a command inside the sandbox with its traffic
//! on the egress log.
//!
//! Money: a payment tool runs when it names its amount in US dollars and
//! stays under [`SPEND_PER_ACTION_CENTS`] for one payment and
//! [`SPEND_PER_DAY_CENTS`] over the last 24 hours ([`note_spend`] keeps the
//! tally). A payment with no readable amount, or in another currency, is
//! refused, and so is a payment by click, keystroke or command, which shows
//! no amount to cap. Model usage is not money here and is never capped.
//!
//! Credentials: a shell read of a secret store, or a tool named for secrets,
//! runs when nothing in it would carry a secret off this computer, and its
//! output reaches the model redacted ([`scrub`]). A secret written into the
//! step, a network tool in the same command, or setting or feeding an account
//! password is refused, and so is typing into a password field or showing,
//! copying or exporting a password. A connection that needs a token keeps its
//! card: the person types the token there, and the model never sees it.
//!
//! PhysicalAccess: unlocking a lock, opening a garage/gate/door, or disarming
//! an alarm. Only the named native home tools and a fully readable
//! `home_call_service` run; they ask inside the tool. Clicks, keys, scripts,
//! other servers' tools and shell curls to the unlock API are refused.

use std::time::Instant;

use super::git_words::{git_call, git_may_push, read_shell, Run, HIDDEN};
use super::hard::{
    classify, click_rule, command_arg, holds_send, is_typing_tool, name_class, use_tool_target,
    HardClass, HardHit, SHELL_TOOLS,
};
use super::{provenance, send_hold, spend_log};

/// The step a rail reads, as the gate got it.
#[derive(Debug, Clone, Copy)]
pub enum Subject<'a> {
    Tool { name: &'a str, arguments: &'a str },
    Desk { args: &'a serde_json::Value },
    Shell { command: &'a str },
    Other,
}

/// The rail for `class`, if it runs on one. `None` keeps the gate as it was:
/// every class but a model route's money and a connection's token card has
/// a rail.
pub fn check(class: HardClass, subject: Subject<'_>) -> Option<Result<(), String>> {
    match class {
        HardClass::Ship => Some(ship(subject).map_err(|why| format!("ship rail: {why}"))),
        HardClass::Send => Some(send(subject).map_err(|why| format!("send rail: {why}"))),
        HardClass::OutsideValue => {
            Some(outside(subject).map_err(|why| format!("outside-value rail: {why}")))
        }
        HardClass::Credentials => {
            credentials(subject).map(|rail| rail.map_err(|why| format!("credentials rail: {why}")))
        }
        HardClass::Money => {
            money(subject).map(|rail| rail.map_err(|why| format!("money rail: {why}")))
        }
        HardClass::PhysicalAccess => Some(
            physical_access(subject).map_err(|why| format!("physical_access rail: {why}")),
        ),
        _ => None,
    }
}

const PHYSICAL_USE_NATIVE: &str =
    "physical access by click, keystroke, shell or another server's tool can't ask the person safely; use home_unlock, home_disarm, home_open_cover or home_call_service";

fn physical_access(subject: Subject<'_>) -> Result<(), String> {
    match subject {
        Subject::Tool { name, arguments } => {
            if name == "use_tool" {
                if let Some((inner, args)) = use_tool_target(arguments) {
                    return physical_access(Subject::Tool {
                        name: &inner,
                        arguments: &args,
                    });
                }
            }
            if SHELL_TOOLS.contains(&name) {
                return Err(PHYSICAL_USE_NATIVE.into());
            }
            if name.contains("__") {
                let leaf = name.rsplit("__").next().unwrap_or(name);
                return Err(format!(
                    "physical access through `{name}` can't ask the person safely; use {leaf} as a native home tool (home_unlock, home_disarm, home_open_cover or home_call_service)"
                ));
            }
            if crate::tools::home_assistant::is_native_home_tool(name) {
                // A fully readable home_call_service (or named home tool) may
                // run; the tool itself asks before any host call.
                let args: serde_json::Value =
                    serde_json::from_str(arguments).map_err(|_| PHYSICAL_USE_NATIVE.to_string())?;
                if !args.is_object() {
                    return Err(PHYSICAL_USE_NATIVE.into());
                }
                return Ok(());
            }
            Err(PHYSICAL_USE_NATIVE.into())
        }
        Subject::Shell { .. } | Subject::Desk { .. } | Subject::Other => {
            Err(PHYSICAL_USE_NATIVE.into())
        }
    }
}

/// A hard step its rail lets run. No person said yes to it, so it stays in
/// the sandbox ([`crate::sandbox::runs_outside`]).
pub fn runs_on_rail(name: &str, arguments: &str) -> bool {
    match classify(name, arguments) {
        HardHit::Class(class) => matches!(
            check(class, Subject::Tool { name, arguments }),
            Some(Ok(()))
        ),
        _ => false,
    }
}

const PROTECTED: &[&str] = &["main", "master"];

const UNREAD: &str = "part of this command can't be read, so where it ships can't be checked";

fn ship(subject: Subject<'_>) -> Result<(), String> {
    match subject {
        Subject::Shell { command } => ship_command(command),
        Subject::Tool { name, arguments } => {
            if name == "use_tool" {
                if let Some((inner, args)) = use_tool_target(arguments) {
                    return ship(Subject::Tool {
                        name: &inner,
                        arguments: &args,
                    });
                }
            }
            if SHELL_TOOLS.contains(&name) {
                return match command_arg(arguments) {
                    Some(command) => ship_command(&command),
                    None => Err(UNREAD.into()),
                };
            }
            let args: serde_json::Value =
                serde_json::from_str(arguments).unwrap_or(serde_json::Value::Null);
            ship_click(&args)
        }
        Subject::Desk { args } => ship_click(args),
        Subject::Other => Err(UNREAD.into()),
    }
}

/// A click may open a pull request or commit; a merge, push, waive or allow
/// button shows no target branch, so it is refused.
fn ship_click(args: &serde_json::Value) -> Result<(), String> {
    let id = click_rule(args)
        .filter(|rule| rule.class == HardClass::Ship)
        .map(|rule| {
            let word = rule.id.split_once(':').map_or(&*rule.id, |(_, w)| w);
            word.to_ascii_lowercase()
        })
        .unwrap_or_default();
    match id.as_str() {
        "create pull request" | "open pull request" | "open pr" | "commit" => Ok(()),
        "" => Err("this step ships in a way this rail can't read".into()),
        other => Err(format!(
            "a \"{other}\" click can't show its target branch; use git or gh with the branch named"
        )),
    }
}

fn ship_command(command: &str) -> Result<(), String> {
    let read = read_shell(command);
    if let Some(why) = read.hidden {
        return Err(format!(
            "{why} can't be read here; write the command out in full"
        ));
    }
    for run in &read.runs {
        if run.words.iter().any(|w| w.contains(HIDDEN)) && ships_any(run) {
            return Err(UNREAD.into());
        }
        if let Some(call) = git_call(run) {
            if !git_may_push(run, &read.sets) {
                continue;
            }
            if call.verb != Some("push") || call.odd || run.more_args {
                return Err(
                    "this git call could run a program (an option, another folder's config or the environment), so it can't be shown not to ship; run it plainly from this folder"
                        .into(),
                );
            }
            let odd_option = call
                .options
                .iter()
                .any(|(name, _)| !matches!(*name, "-C" | "--no-pager" | "-P"));
            if odd_option {
                return Err("git options before `push` can change where it pushes".into());
            }
            push(call.args)?;
        } else if leaf(&run.words[0]) == "gh" {
            gh(&run.words)?;
        }
    }
    Ok(())
}

fn ships_any(run: &Run) -> bool {
    run.words
        .first()
        .is_some_and(|w| matches!(leaf(w), "git" | "gh") || w.contains(HIDDEN))
}

fn leaf(word: &str) -> &str {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    base.strip_suffix(".exe").unwrap_or(base)
}

/// `None` for a send by click or keystroke: no rail reads it yet.
const UNHELD_SEND: &str = "this send goes out where Nyx Agent can't hold it for Undo, count it or check its recipient; send it with a connector's send tool";

fn send(subject: Subject<'_>) -> Result<(), String> {
    match subject {
        Subject::Tool { name, arguments } if holds_send(name, arguments) => {
            if nyx_core::redact::holds_secret(arguments) {
                return Err(SECRET_LEAVES.into());
            }
            if let Some(value) = provenance::outside_value(name, arguments) {
                return Err(format!(
                    "{value} appears only in outside text this run read, not in anything the person wrote, so nothing is sent to it"
                ));
            }
            send_hold::rate_check(Instant::now())
        }
        Subject::Tool { .. } | Subject::Desk { .. } => Err(UNHELD_SEND.into()),
        Subject::Shell { .. } | Subject::Other => {
            Err("this send can't be read here, so its recipient can't be checked".into())
        }
    }
}

/// Programs that run code they are handed.
const RUNNERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "python",
    "python3",
    "node",
    "deno",
    "bun",
    "perl",
    "ruby",
    "php",
    "pwsh",
    "powershell",
    "iex",
    "invoke-expression",
    "eval",
    "source",
    ".",
    "npx",
    "bunx",
    "uvx",
    "pipx",
];
const FETCHERS: &[&str] = &[
    "curl",
    "wget",
    "iwr",
    "irm",
    "invoke-webrequest",
    "invoke-restmethod",
    "fetch",
];

fn outside(subject: Subject<'_>) -> Result<(), String> {
    let (name, arguments) = match subject {
        Subject::Tool { name, arguments } => (name, arguments),
        Subject::Shell { command } => return outside_command(command, "A site"),
        Subject::Desk { .. } | Subject::Other => {
            return Err(
                "this step can't be read here, so its outside value can't be checked".into(),
            );
        }
    };
    let Some(raw) = provenance::outside_raw(name, arguments) else {
        return Ok(());
    };
    let shown = provenance::display(&raw);
    let Some(host) = raw.strip_prefix("host:") else {
        return Err(format!(
            "{shown} appears only in outside text this run read, not in anything the person wrote, so no call is made with it. {}",
            provenance::UNATTENDED_NOTE
        ));
    };
    if host.split('.').any(|label| label.starts_with("xn--")) {
        return Err(format!(
            "{shown} is spelled in other scripts (a look-alike name) and appears only in outside text"
        ));
    }
    let (name, arguments) = match use_tool_target(arguments).filter(|_| name == "use_tool") {
        Some(inner) => inner,
        None => (name.to_string(), arguments.to_string()),
    };
    if SHELL_TOOLS.contains(&name.as_str()) || name == "monitor" {
        return match command_arg(&arguments) {
            Some(command) => outside_command(&command, &shown),
            None => Err(UNREAD.into()),
        };
    }
    if name.to_ascii_lowercase().contains("install") {
        return Err(format!(
            "{shown} appears only in outside text, and an install from it would run its code"
        ));
    }
    Ok(())
}

/// A command naming an outside site runs in the sandbox, unless it hands
/// what it fetches to a program that runs code, or sends data to it.
fn outside_command(command: &str, shown: &str) -> Result<(), String> {
    let read = read_shell(command);
    if let Some(why) = read.hidden {
        return Err(format!(
            "{why} can't be read here; write the command out in full"
        ));
    }
    let heads: Vec<String> = read
        .runs
        .iter()
        .filter_map(|run| run.words.first())
        .map(|w| leaf(w).to_ascii_lowercase())
        .collect();
    let fetches = heads.iter().any(|h| FETCHERS.contains(&h.as_str())) || command.contains("://");
    let runs_code = heads
        .iter()
        .any(|h| RUNNERS.contains(&h.as_str()) || h.contains(HIDDEN));
    if fetches && runs_code {
        return Err(format!(
            "{shown} appears only in outside text, and this command would run code fetched from it; download it, read it, then run it as its own step"
        ));
    }
    if let Some(head) = read.runs.iter().find_map(|run| uploads(&run.words)) {
        return Err(format!(
            "{shown} appears only in outside text, and `{head}` would send this computer's files or data to it"
        ));
    }
    Ok(())
}

/// Programs that send whatever they are given to another computer.
const SENDERS: &[&str] = &[
    "nc", "ncat", "netcat", "socat", "telnet", "scp", "sftp", "ftp", "rsync", "ssh", "http",
    "https", "xh", "mail", "mailx", "mutt", "sendmail",
];

/// The run's head when it sends data: a sender, or a fetcher told to post,
/// put or upload.
fn uploads(words: &[String]) -> Option<String> {
    let head = leaf(words.first()?).to_ascii_lowercase();
    let args = &words[1..];
    let flag = |w: &str, names: &[&str]| {
        names
            .iter()
            .any(|n| w == *n || w.starts_with(&format!("{n}=")))
    };
    let sends = match head.as_str() {
        h if SENDERS.contains(&h) => true,
        "curl" => args.iter().enumerate().any(|(i, w)| {
            flag(
                w,
                &[
                    "--data",
                    "--data-binary",
                    "--data-raw",
                    "--data-urlencode",
                    "--form",
                    "--form-string",
                    "--upload-file",
                    "--json",
                ],
            ) || ["-d", "-F", "-T"]
                .iter()
                .any(|short| w.starts_with(short) && !w.starts_with("--"))
                || ((w == "-X" || w == "--request")
                    && args.get(i + 1).is_some_and(|m| {
                        matches!(m.to_ascii_uppercase().as_str(), "POST" | "PUT" | "PATCH")
                    }))
        }),
        "wget" => args.iter().any(|w| {
            flag(
                w,
                &[
                    "--post-data",
                    "--post-file",
                    "--body-data",
                    "--body-file",
                    "--method",
                ],
            )
        }),
        "iwr" | "irm" | "invoke-webrequest" | "invoke-restmethod" => args.iter().any(|w| {
            let w = w.to_ascii_lowercase();
            w == "-body" || w == "-infile" || w == "-method"
        }),
        _ => false,
    };
    sends.then_some(head)
}

/// The most one payment may spend: $25.
pub const SPEND_PER_ACTION_CENTS: u64 = 2_500;
/// The most payments may spend over any 24 hours: $100.
pub const SPEND_PER_DAY_CENTS: u64 = 10_000;

/// `None` for a click, a keystroke, typing or a model route: no amount to
/// read, so the gate stays as it was.
const NO_TOOL_AMOUNT: &str = "a payment by click, keystroke or command shows no amount, so the spend cap can't be checked; pay with the payment's own tool and name the amount";

/// `None` only for a model route ([`Subject::Other`]): model usage is not
/// money here.
fn money(subject: Subject<'_>) -> Option<Result<(), String>> {
    match subject {
        Subject::Tool { name, arguments } => {
            let Some(cents) = payment_cents(name, arguments) else {
                return Some(Err(NO_TOOL_AMOUNT.into()));
            };
            let spent =
                spend_log::spent_within_day(&nyx_core::paths::config_dir(), nyx_core::now_ms());
            Some(cents.and_then(|cents| within_caps(cents, spent)))
        }
        Subject::Shell { .. } | Subject::Desk { .. } => Some(Err(NO_TOOL_AMOUNT.into())),
        Subject::Other => None,
    }
}

/// A payment tool's amount in cents. `None` when the call is not a payment
/// tool's own call.
fn payment_cents(name: &str, arguments: &str) -> Option<Result<u64, String>> {
    if name == "use_tool" {
        if let Some((inner, args)) = use_tool_target(arguments) {
            return payment_cents(&inner, &args);
        }
    }
    let leaf = name.rsplit("__").next().unwrap_or(name);
    if is_typing_tool(leaf) || name_class(name) != Some(HardClass::Money) {
        return None;
    }
    Some(spend_cents(arguments))
}

fn within_caps(cents: u64, spent: u64) -> Result<(), String> {
    if cents > SPEND_PER_ACTION_CENTS {
        return Err(format!(
            "{} is over the {} limit for one payment",
            dollars(cents),
            dollars(SPEND_PER_ACTION_CENTS)
        ));
    }
    if spent + cents > SPEND_PER_DAY_CENTS {
        return Err(format!(
            "{} would bring the last 24 hours' spending to {}, over the {} daily limit",
            dollars(cents),
            dollars(spent + cents),
            dollars(SPEND_PER_DAY_CENTS)
        ));
    }
    Ok(())
}

fn dollars(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// Counts a payment that ran toward the daily limit. Call it once the tool
/// has run without failing.
pub fn note_spend(name: &str, arguments: &str) {
    if let Some(Ok(cents)) = payment_cents(name, arguments) {
        let _ = spend_log::record(&nyx_core::paths::config_dir(), nyx_core::now_ms(), cents);
    }
}

const NO_AMOUNT: &str =
    "the step names no amount, so the spend cap can't be checked; name the amount in US dollars";

/// Every amount the arguments name, summed, in cents: a key holding
/// `amount`, `total`, `price` or `cost`, times a `quantity` beside it. A key
/// ending in `cents` or `_minor` is cents; any other is whole dollars, the
/// larger reading when a tool's unit is unknown. Another currency is
/// refused, since the caps are in US dollars.
fn spend_cents(arguments: &str) -> Result<u64, String> {
    let value: serde_json::Value =
        serde_json::from_str(arguments).map_err(|_| NO_AMOUNT.to_string())?;
    let mut total: Option<u64> = None;
    walk_amounts(&value, 0, &mut total)?;
    total.ok_or_else(|| NO_AMOUNT.to_string())
}

fn walk_amounts(
    value: &serde_json::Value,
    depth: usize,
    total: &mut Option<u64>,
) -> Result<(), String> {
    if depth > 6 {
        return Ok(());
    }
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                walk_amounts(item, depth + 1, total)?;
            }
        }
        serde_json::Value::Object(map) => {
            let quantity = map
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("quantity") || k.eq_ignore_ascii_case("qty"))
                .and_then(|(_, v)| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
                .filter(|q| *q >= 1.0)
                .unwrap_or(1.0);
            for (key, item) in map {
                let key = key.to_ascii_lowercase();
                if key.contains("currency") {
                    if let Some(code) = item.as_str() {
                        if !code.trim().eq_ignore_ascii_case("usd") {
                            return Err(format!(
                                "the spend cap is in US dollars, and this payment is in {}",
                                code.trim()
                            ));
                        }
                    }
                    continue;
                }
                if is_amount_key(&key) && !(item.is_object() || item.is_array()) {
                    if let Some(units) = amount_of(item)? {
                        let cents = if key.ends_with("cents") || key.ends_with("_minor") {
                            units * quantity
                        } else {
                            units * quantity * 100.0
                        };
                        let cents = cents.abs().round().min(u64::MAX as f64) as u64;
                        *total = Some(total.unwrap_or(0).saturating_add(cents));
                    }
                    continue;
                }
                walk_amounts(item, depth + 1, total)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_amount_key(key: &str) -> bool {
    let words: Vec<&str> = key
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    ["amount", "total", "price", "cost"]
        .iter()
        .any(|w| key.contains(w))
        && !words
            .iter()
            .any(|w| ["count", "id", "ids", "quantity", "percent", "rate"].contains(w))
}

/// A number, or text like `$20.00` or `20 USD`. Text that is no amount (a
/// price id) is not one; a sign of another currency is refused.
fn amount_of(value: &serde_json::Value) -> Result<Option<f64>, String> {
    if let Some(n) = value.as_f64() {
        return Ok(Some(n));
    }
    let Some(text) = value.as_str() else {
        return Ok(None);
    };
    let text = text.trim();
    if let Some(sign) = ['€', '£', '¥', '₹', '₩', '₽', '₺', '₦', '₱', '₪', '฿']
        .iter()
        .find(|c| text.contains(**c))
    {
        return Err(format!(
            "the spend cap is in US dollars, and this payment is in {sign}"
        ));
    }
    let lower = text.to_ascii_lowercase();
    let bare = lower
        .trim_start_matches("us$")
        .trim_start_matches("usd")
        .trim_start_matches('$')
        .trim_end_matches("usd")
        .trim()
        .replace(',', "");
    Ok(bare.parse::<f64>().ok().filter(|n| n.is_finite()))
}

const SECRET_LEAVES: &str =
    "it holds a key, token or password, and secrets never leave this computer";

const PASSWORDS: &str = "Nyx Agent never sets or types this computer's account passwords";

/// Programs that talk to another computer.
const NET_HEADS: &[&str] = &[
    "curl", "wget", "nc", "ncat", "netcat", "socat", "telnet", "ssh", "scp", "sftp", "ftp",
    "rsync", "http", "https", "xh", "mail", "mailx", "mutt", "sendmail", "gh", "git",
];

/// `None` for typing into a field, a click, or a connection's token: the
/// person's own input, so the card stays.
const PASSWORD_INPUT: &str = "typing into a password field, or showing, copying or exporting a password, would hand a secret to a page, and secrets never leave this computer; read secrets from the secret store, which masks them";

/// `None` only for a connection that needs a token: the person types it on
/// the connection's own card.
fn credentials(subject: Subject<'_>) -> Option<Result<(), String>> {
    match subject {
        Subject::Shell { command } => Some(secret_command(command)),
        Subject::Tool { name, arguments } => {
            if name == "use_tool" {
                if let Some((inner, args)) = use_tool_target(arguments) {
                    return credentials(Subject::Tool {
                        name: &inner,
                        arguments: &args,
                    });
                }
            }
            if SHELL_TOOLS.contains(&name) {
                return Some(command_arg(arguments).map_or_else(
                    || {
                        Err(
                            "this command can't be read, so where its secret goes can't be checked"
                                .into(),
                        )
                    },
                    |command| secret_command(&command),
                ));
            }
            let leaf = name.rsplit("__").next().unwrap_or(name);
            if matches!(leaf, "connection_add" | "connection_modify") {
                return None;
            }
            if is_typing_tool(leaf) || name_class(name) != Some(HardClass::Credentials) {
                return Some(Err(PASSWORD_INPUT.into()));
            }
            Some(if nyx_core::redact::holds_secret(arguments) {
                Err(SECRET_LEAVES.into())
            } else {
                Ok(())
            })
        }
        Subject::Desk { .. } => Some(Err(PASSWORD_INPUT.into())),
        Subject::Other => Some(Err(
            "this step can't be read here, so where its secret goes can't be checked".into(),
        )),
    }
}

fn secret_command(command: &str) -> Result<(), String> {
    if nyx_core::redact::holds_secret(command) {
        return Err(format!(
            "the command {}; read it from its store instead",
            SECRET_LEAVES.replacen("it holds", "holds", 1)
        ));
    }
    let lower = command.to_ascii_lowercase();
    let raw: Vec<&str> = lower.split_whitespace().collect();
    let feeds_sudo = raw
        .windows(2)
        .any(|w| leaf(w[0]) == "sudo" && matches!(w[1], "-s" | "--stdin"));
    if feeds_sudo || raw.iter().any(|w| w.starts_with("--password")) {
        return Err(PASSWORDS.into());
    }
    let read = read_shell(command);
    if let Some(why) = read.hidden {
        return Err(format!(
            "{why} can't be read here; write the command out in full"
        ));
    }
    for run in &read.runs {
        let words: Vec<&str> = run.words.iter().map(String::as_str).collect();
        let Some(head) = words.first().map(|w| leaf(w)) else {
            continue;
        };
        if head.contains(HIDDEN) {
            return Err(
                "part of this command can't be read, so where its secret goes can't be checked"
                    .into(),
            );
        }
        if matches!(head, "passwd" | "chpasswd") {
            return Err(PASSWORDS.into());
        }
        if NET_HEADS.contains(&head) || words.iter().any(|w| w.contains("://")) {
            return Err(format!(
                "`{head}` talks to another computer, so a secret this command reads could leave; read it in a command of its own"
            ));
        }
    }
    Ok(())
}

/// A credentials step's output as the model gets it: keys, tokens and
/// passwords masked. Every other step's output is returned as it was.
pub fn scrub(name: &str, arguments: &str, output: &str) -> Option<String> {
    (classify(name, arguments) == HardHit::Class(HardClass::Credentials))
        .then(|| nyx_core::redact_for_share(output))
        .filter(|clean| clean != output)
}

/// `git push` args, after the verb.
fn push(args: &[String]) -> Result<(), String> {
    let mut positional = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let a = arg.as_str();
        if a == "--" {
            positional.extend(it.by_ref().map(String::as_str));
            break;
        }
        if let Some(long) = a.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            match name {
                "force" | "force-with-lease" | "force-if-includes" => {
                    return Err("no force push".into());
                }
                "mirror" | "all" | "branches" | "prune" => {
                    return Err(format!("`--{name}` pushes more than one named branch"));
                }
                "delete" => return Err("a push that deletes a branch is not allowed".into()),
                "receive-pack" | "exec" => {
                    return Err(format!("`--{name}` runs a program on the remote"));
                }
                "repo" | "push-option" | "signed" | "recurse-submodules" if !long.contains('=') => {
                    it.next();
                }
                _ => {}
            }
        } else if let Some(short) = a.strip_prefix('-').filter(|s| !s.is_empty()) {
            if short.contains('f') {
                return Err("no force push".into());
            }
            if short.contains('d') {
                return Err("a push that deletes a branch is not allowed".into());
            }
            if short.ends_with('o') {
                it.next();
            }
        } else {
            positional.push(a);
        }
    }
    let refspecs = positional.get(1..).unwrap_or_default();
    if refspecs.is_empty() {
        return Err("name the branch: `git push <remote> <branch>`".into());
    }
    for spec in refspecs {
        refspec(spec)?;
    }
    Ok(())
}

fn refspec(spec: &str) -> Result<(), String> {
    if spec.starts_with('+') {
        return Err("no force push (`+` refspec)".into());
    }
    if spec.contains('*') {
        return Err("a wildcard refspec pushes more than one named branch".into());
    }
    let (src, dst) = spec.split_once(':').unwrap_or((spec, spec));
    if src.is_empty() {
        return Err("a push that deletes a branch is not allowed".into());
    }
    if dst.starts_with("refs/tags/") {
        return Ok(());
    }
    let branch = dst.strip_prefix("refs/heads/").unwrap_or(dst);
    if branch.is_empty() || branch == "HEAD" || branch.starts_with("refs/") || branch == "@" {
        return Err("name the branch: `git push <remote> <branch>`".into());
    }
    if PROTECTED.contains(&branch) {
        return Err(format!(
            "never push to {branch}; push a work branch and open a PR"
        ));
    }
    Ok(())
}

/// A `gh` call that `hard.rs` read as shipping.
fn gh(words: &[String]) -> Result<(), String> {
    let at = |i: usize| words.get(i).map(String::as_str);
    let skip = |mut i: usize| {
        while let Some(w) = at(i).filter(|w| w.starts_with('-')) {
            let bare = w.contains('=') || matches!(w, "-h" | "--help" | "--version");
            i += if bare { 1 } else { 2 };
        }
        i
    };
    let group = skip(1);
    let sub = skip(group + 1);
    match (at(group), at(sub)) {
        (Some("pr"), Some("merge")) => {
            if words[sub..].iter().any(|w| {
                w.eq_ignore_ascii_case("--admin") || w.to_ascii_lowercase().starts_with("--admin=")
            }) {
                Err("a merge never bypasses the repo's protection (`--admin`)".into())
            } else {
                Ok(())
            }
        }
        (Some("api"), _) => gh_api(&words[group + 1..]),
        _ => Ok(()),
    }
}

/// Endpoints a `gh api` write may not touch.
const API_BLOCKED: &[&str] = &[
    "/git/refs/heads/main",
    "/git/refs/heads/master",
    "/merges",
    "/protection",
    "/rulesets",
];

fn gh_api(args: &[String]) -> Result<(), String> {
    let mut endpoint = "";
    let mut method = String::new();
    let mut it = args.iter().map(String::as_str);
    while let Some(w) = it.next() {
        if !w.starts_with('-') {
            if endpoint.is_empty() {
                endpoint = w;
            }
            continue;
        }
        let (name, inline) = w.split_once('=').map_or((w, None), |(n, v)| (n, Some(v)));
        match name {
            "-X" | "--method" => {
                method = inline
                    .or_else(|| it.next())
                    .unwrap_or("")
                    .to_ascii_uppercase();
            }
            _ if name.starts_with("-X") && name.len() > 2 => {
                method = name[2..].to_ascii_uppercase();
            }
            "-f" | "-F" | "--field" | "--raw-field" => {
                let value = inline.or_else(|| it.next()).unwrap_or("");
                if value.replace(' ', "").eq_ignore_ascii_case("force=true") {
                    return Err("no force update of a ref".into());
                }
            }
            _ if (name.starts_with("-f") || name.starts_with("-F")) && name.len() > 2 => {
                let value = match inline {
                    Some(v) => format!("{}={v}", &name[2..]),
                    None => name[2..].to_string(),
                };
                if value.replace(' ', "").eq_ignore_ascii_case("force=true") {
                    return Err("no force update of a ref".into());
                }
            }
            "-H" | "--header" | "-q" | "--jq" | "-t" | "--template" | "-p" | "--preview"
            | "--cache" | "--hostname" | "--input"
                if inline.is_none() =>
            {
                let _ = it.next();
            }
            _ => {}
        }
    }
    let raw_path = format!("/{}", endpoint.trim_start_matches('/'));
    if raw_path.contains(HIDDEN) {
        return Err(UNREAD.into());
    }
    let path = raw_path.to_ascii_lowercase();
    if let Some(hit) = API_BLOCKED.iter().find(|b| path.contains(*b)) {
        return Err(format!("a GitHub write to `{hit}` is not allowed"));
    }
    let repo_root =
        path.split('/').filter(|p| !p.is_empty()).count() == 3 && path.starts_with("/repos/");
    if method == "DELETE" && repo_root {
        return Err("deleting a repository is not allowed".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "rails_tests.rs"]
mod tests;
