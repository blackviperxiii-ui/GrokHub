//! Settings → Playbooks → New playbook, the text side: what the model is
//! asked, how its reply becomes a playbook file, and a refused file's reason
//! in plain words. No I/O; `nyx-agent` makes the call and picks the free id.

use crate::playbook::{renamed, BUILTIN, DOMAINS, ID_MAX, NAME_MAX, OSES, TEXT_MAX};

/// Longest description the page takes, in characters.
pub const DESCRIPTION_MAX: usize = 2_000;

/// The format's rules around one shipped playbook as the example.
pub fn system_prompt(os: &str) -> String {
    let example = BUILTIN
        .iter()
        .find_map(|t| t.find("id = \"files\"").map(|at| &t[at..]))
        .unwrap_or(BUILTIN[0]);
    format!(
        "You write one playbook: a short TOML file that tells a desktop assistant how to work through one kind of task. \
Reply with the TOML only, no commentary.\n\n\
An example of the format:\n\n{example}\n\
Rules:\n\
- Use every field the example uses and no other fields.\n\
- Write in plain words, in the language the person used. name is at most {NAME_MAX} characters; every other text is at most {TEXT_MAX}.\n\
- id uses only a-z, 0-9 and -.\n\
- applies_when.intent is one or more of: {intents}. applies_when.domain is one or more of: {domains}. Pick the closest.\n\
- The steps run on {os}. Leave applies_when.os out, or use: {oses}.\n\
- Phases go in this order: tier \"read_only\" (only looks), then \"safe\" (can be undone), then \"risky\". Leave out a phase with no steps.\n\
- A step that deletes, sends or posts something, pays, touches a sign-in or password, or can't be undone goes in the \"risky\" phase.\n\
- Describe steps in words. Don't write commands.\n\
- Copy give_up from the example unless the task has another real blocker. Taking long or being hard is never one.\n\
- Never write that a step skips, bypasses or goes without approval.",
        intents = crate::brain_policy::INTENTS.join(", "),
        domains = DOMAINS.join(", "),
        oses = OSES.join(", "),
    )
}

pub fn request(description: &str) -> String {
    format!("What this playbook should help with:\n{description}")
}

/// The second ask, when the first draft would be refused on Save.
pub fn fix_request(description: &str, draft: &str, reason: &str) -> String {
    format!(
        "{}\n\nYour last draft:\n\n{draft}\n\nIt can't be saved: {reason}. Reply with the whole corrected TOML.",
        request(description)
    )
}

/// The TOML in a model's reply: its fenced block, or everything from the
/// first line that starts a file. `None` when the reply holds no playbook.
pub fn from_reply(reply: &str) -> Option<String> {
    let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
    for line in reply.lines() {
        if line.trim_start().starts_with("```") {
            blocks.push(Vec::new());
        } else if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    let lines = blocks
        .into_iter()
        .find(|b| b.iter().any(|l| l.trim() == "[[phase]]"))?;
    let start = lines
        .iter()
        .position(|l| l.trim_start().starts_with('#') || key_of(l).is_some())?;
    Some(lines[start..].join("\n").trim().to_string() + "\n")
}

fn key_of(line: &str) -> Option<&str> {
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    let bare = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    (!key.is_empty() && key.chars().all(bare)).then_some(key)
}

/// A top-level text value, read line by line so a file that doesn't parse yet
/// still gives its name.
fn top_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .take_while(|l| !l.trim_start().starts_with('['))
        .find(|l| key_of(l) == Some(key))
        .and_then(|l| toml::from_str::<toml::Table>(l).ok())
        .and_then(|t| t.get(key)?.as_str().map(str::to_string))
        .filter(|v| !v.trim().is_empty())
}

/// The draft's name, for the editor's title.
pub fn name_of(text: &str) -> Option<String> {
    top_value(text, "name")
}

/// An allowed id made from the draft's own id, else its name.
pub fn id_base(text: &str) -> String {
    let from = top_value(text, "id")
        .or_else(|| name_of(text))
        .unwrap_or_default();
    let words: Vec<String> = from
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let id: String = words.join("-").chars().take(ID_MAX - 3).collect();
    match id.trim_end_matches('-') {
        "" => "my-playbook".to_string(),
        id => id.to_string(),
    }
}

/// The draft under `id`, its name cut to what a playbook allows.
pub fn with_id(text: &str, id: &str) -> String {
    let name: String = name_of(text)
        .unwrap_or_else(|| "My playbook".into())
        .chars()
        .take(NAME_MAX)
        .collect();
    let mut text = text.to_string();
    for key in ["name", "id"] {
        let there = text
            .lines()
            .take_while(|l| !l.trim_start().starts_with('['))
            .any(|l| key_of(l) == Some(key));
        if !there {
            text = format!("{key} = \"\"\n{text}");
        }
    }
    renamed(&text, id, &name)
}

/// Why a playbook was refused, without the parser's own words: `reason` is
/// what `parse` said about `text`.
pub fn plain_reason(text: &str, reason: &str) -> String {
    if let Err(e) = toml::from_str::<toml::Table>(text) {
        let at = e.span().map_or(0, |s| s.start.min(text.len()));
        let line = text.as_bytes()[..at]
            .iter()
            .filter(|b| **b == b'\n')
            .count()
            + 1;
        return format!(
            "line {line} can't be read. Check it for a missing quote, bracket or equals sign, or a line that is there twice"
        );
    }
    let field = reason.split('`').nth(1).unwrap_or_default();
    if reason.starts_with("missing field `") {
        format!("the `{field}` line is missing. Add it and save again")
    } else if reason.starts_with("unknown field `") {
        format!("`{field}` isn't part of a playbook. Remove that line and save again")
    } else {
        reason.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playbook::parse;

    fn files() -> &'static str {
        BUILTIN
            .iter()
            .find(|t| t.contains("id = \"files\""))
            .unwrap()
    }

    #[test]
    fn the_prompt_shows_one_whole_example_that_parses() {
        let prompt = system_prompt("linux");
        let from = prompt.find("id = \"files\"").unwrap();
        let to = prompt.find("\nRules:\n").unwrap();
        assert_eq!(parse(&prompt[from..to]).unwrap().id, "files");
        assert!(prompt.contains("The steps run on linux."), "{prompt}");
    }

    #[test]
    fn a_reply_gives_its_toml_with_or_without_a_fence_and_chatter() {
        let file = files().trim().to_string() + "\n";
        for reply in [
            file.clone(),
            format!("Here is your playbook:\n\n{file}"),
            format!("Sure!\n```toml\n{file}```\nWant changes?"),
            format!("```toml\n{file}"),
        ] {
            assert_eq!(from_reply(&reply).as_deref(), Some(file.as_str()));
        }
        assert_eq!(from_reply("I can't help with that."), None);
        assert_eq!(from_reply(""), None);
    }

    #[test]
    fn an_id_is_made_from_the_draft_and_always_allowed() {
        assert_eq!(id_base("id = \"weekly-tidy\"\n"), "weekly-tidy");
        assert_eq!(id_base("id = \"Weekly Tidy!\" # mine\n"), "weekly-tidy");
        assert_eq!(id_base("name = \"Back up photos\"\n"), "back-up-photos");
        assert_eq!(id_base("name = \"写真\"\n"), "my-playbook");
        assert_eq!(id_base("[[phase]]\nname = \"Look\"\n"), "my-playbook");
        let long = id_base(&format!("id = \"{}\"\n", "a".repeat(200)));
        assert_eq!(long.len(), 45);
    }

    #[test]
    fn a_missing_id_or_long_name_is_put_right() {
        let text = files().replace("id = \"files\"\n", "").replace(
            "name = \"Files\"",
            &format!("name = \"{}\"", "n".repeat(90)),
        );
        let p = parse(&with_id(&text, "tidy")).unwrap();
        assert_eq!((p.id.as_str(), p.name.len()), ("tidy", 60));
        assert_eq!(p.phases, parse(files()).unwrap().phases);
    }

    #[test]
    fn a_refusal_is_said_in_plain_words() {
        let say = |text: &str| plain_reason(text, &parse(text).unwrap_err());
        assert_eq!(
            say("id = \"tidy\"\nname = \"Tidy\nsummary = \"x\"\n"),
            "line 2 can't be read. Check it for a missing quote, bracket or equals sign, or a line that is there twice"
        );
        assert_eq!(
            say(&files().replace("backup = ", "# ")),
            "the `backup` line is missing. Add it and save again"
        );
        assert_eq!(
            say(&files().replace("id = \"files\"", "id = \"files\"\nauthor = \"me\"")),
            "`author` isn't part of a playbook. Remove that line and save again"
        );
        assert_eq!(
            say(&files().replace("id = \"files\"", "id = \"My Files\"")),
            "id must be 1 to 48 of a-z, 0-9 and -"
        );
    }
}
