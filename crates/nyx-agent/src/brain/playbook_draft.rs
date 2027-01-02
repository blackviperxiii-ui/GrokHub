//! Settings → Playbooks → New playbook: one plain description in, one drafted
//! playbook out. The call goes through the router like a chat turn, so a cloud
//! model, a free one or the local one writes it. Nothing is saved here: the
//! editor opens the draft and [`super::playbook::save`] still decides.

use std::path::Path;

use nyx_core::playbook_draft as text;

use super::playbook as pb;
use crate::client::{CancelToken, ContentPart, InputItem, ModelClient};
use crate::route::{call_model, ModelCall};

/// The person is waiting on it, so it routes as a chat turn, not background work.
const CLASS: &str = "chat:default";
/// Longest part of a reply without a playbook that is shown as the reason.
const SAID_MAX: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub name: String,
    pub text: String,
    /// Why Save would refuse it as it stands, in plain words.
    pub problem: Option<String>,
}

/// Drafts a playbook for `description` under an id no other playbook has. A
/// draft that Save would refuse is sent back once with the reason; if it is
/// still refused, it is returned with [`Draft::problem`] for the person to fix.
pub fn draft(
    config_dir: &Path,
    description: &str,
    cancel: &CancelToken,
    client: &dyn ModelClient,
) -> Result<Draft, String> {
    let description = description.trim();
    if description.is_empty() {
        return Err("Say what this playbook should help with first.".into());
    }
    if description.chars().count() > text::DESCRIPTION_MAX {
        return Err(format!(
            "That description is too long. Keep it under {} characters.",
            text::DESCRIPTION_MAX
        ));
    }
    let first = checked(
        config_dir,
        &ask(client, cancel, text::request(description))?,
    )?;
    let Some(reason) = &first.problem else {
        return Ok(first);
    };
    let again = text::fix_request(description, &first.text, reason);
    let second = ask(client, cancel, again).and_then(|reply| checked(config_dir, &reply));
    if cancel.is_cancelled() {
        return Err(CANCELLED.into());
    }
    // The first draft is still worth opening when the second try brought nothing.
    Ok(second.unwrap_or(first))
}

const CANCELLED: &str = "The draft was cancelled.";

fn ask(client: &dyn ModelClient, cancel: &CancelToken, user: String) -> Result<String, String> {
    if cancel.is_cancelled() {
        return Err(CANCELLED.into());
    }
    let say = |role: &str, text: String| InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text)],
    };
    let (model, effort) = crate::route::host::chat_start();
    let call = ModelCall::xai(
        &model,
        effort.as_deref(),
        CLASS,
        "playbook-draft",
        vec![
            say("system", text::system_prompt(pb::host_os())),
            say("user", user),
        ],
    );
    let routed = call_model(client, &call, cancel);
    if cancel.is_cancelled() {
        return Err(CANCELLED.into());
    }
    routed
        .map(|r| r.out.text)
        .map_err(|e| format!("Couldn't draft the playbook: {e}"))
}

fn checked(config_dir: &Path, reply: &str) -> Result<Draft, String> {
    let Some(found) = text::from_reply(reply) else {
        // A refusal or the router's own notice is the real reason, so show it.
        let said: String = reply.trim().chars().take(SAID_MAX).collect();
        return Err(if said.is_empty() {
            "The model sent an empty reply. Try again.".into()
        } else {
            format!("No playbook came back. The model said: {said}")
        });
    };
    let id = pb::free_id(config_dir, &text::id_base(&found))?;
    let file = with_priority(text::with_id(&found, &id));
    Ok(Draft {
        name: text::name_of(&file).unwrap_or(id),
        problem: pb::parse(&file)
            .err()
            .map(|e| text::plain_reason(&file, &e)),
        text: file,
    })
}

/// Gives a draft `priority = 1` unless it names one, so the person's own
/// playbook wins a tie with a shipped one.
fn with_priority(file: String) -> String {
    let mut out = String::with_capacity(file.len() + 16);
    let mut added = false;
    let named = file
        .lines()
        .skip_while(|l| !is_applies_when(l))
        .skip(1)
        .take_while(|l| !l.trim_start().starts_with('['))
        .any(|l| {
            l.split_once('=')
                .is_some_and(|(k, _)| k.trim() == "priority")
        });
    if named {
        return file;
    }
    for line in file.split_inclusive('\n') {
        out.push_str(line);
        if !added && is_applies_when(line) {
            if !line.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("priority = 1\n");
            added = true;
        }
    }
    out
}

fn is_applies_when(line: &str) -> bool {
    line.split('#').next().unwrap_or_default().trim() == "[applies_when]"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{ClientError, ResponsesRequest, StreamEvent, TurnOutput};
    use std::path::PathBuf;
    use std::sync::Mutex;

    const TIDY: &str = r#"id = "files"
name = "Tidy downloads"
summary = "Sort the Downloads folder and clear out what is old."
checklist = ["folders in place"]
backup = "Write down where each file was."
verify = "List the folder again."
rollback = "Move the files back."
give_up = ["a hard step was refused"]

[applies_when]
intent = ["task"]
domain = ["files"]

[[phase]]
name = "Look"
tier = "read_only"

[[phase.step]]
name = "List what is in Downloads"

[[phase]]
name = "Clear"
tier = "risky"

[[phase.step]]
name = "Delete installers older than a month"
"#;

    /// Answers each call with the next reply, last one first; `press` is a
    /// Cancel that lands while the model is still writing.
    struct Model {
        replies: Mutex<Vec<Result<String, ()>>>,
        sent: Mutex<Vec<ResponsesRequest>>,
        press: Option<CancelToken>,
    }

    impl Model {
        fn new(replies: &[&str]) -> Self {
            Self {
                replies: Mutex::new(replies.iter().rev().map(|r| Ok(r.to_string())).collect()),
                sent: Mutex::new(Vec::new()),
                press: None,
            }
        }

        fn asked(&self) -> Vec<String> {
            let sent = self.sent.lock().unwrap();
            sent.iter()
                .map(|r| match r.input.last() {
                    Some(InputItem::Message { content, .. }) => match content.as_slice() {
                        [ContentPart::InputText(t)] => t.clone(),
                        other => panic!("{other:?}"),
                    },
                    other => panic!("{other:?}"),
                })
                .collect()
        }
    }

    impl ModelClient for Model {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _: &CancelToken,
            _: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            self.sent.lock().unwrap().push(req.clone());
            if let Some(token) = &self.press {
                token.cancel();
            }
            match self.replies.lock().unwrap().pop() {
                Some(Ok(text)) => Ok(TurnOutput {
                    text,
                    ..TurnOutput::default()
                }),
                _ => Err(ClientError::Protocol("no model can answer now".into())),
            }
        }
    }

    fn scratch(tag: &str) -> (PathBuf, crate::perm::ConfigGuard) {
        let dir = std::env::temp_dir().join(format!("gh-pb-draft-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let guard = crate::perm::ConfigGuard::set(&dir);
        (dir, guard)
    }

    #[test]
    fn a_draft_gets_its_own_id_and_nothing_is_saved() {
        let (cfg, _config) = scratch("new");
        let model = Model::new(&[&format!("Here you go:\n```toml\n{TIDY}```")]);
        let made = draft(&cfg, " Tidy my Downloads ", &CancelToken::new(), &model).unwrap();
        // The model reused the shipped `files` id; saving that would replace it.
        assert_eq!(
            made.text,
            TIDY.replace("id = \"files\"", "id = \"files-2\"")
                .replace("[applies_when]\n", "[applies_when]\npriority = 1\n")
        );
        assert_eq!((made.name.as_str(), made.problem), ("Tidy downloads", None));
        assert_eq!(
            model.asked(),
            ["What this playbook should help with:\nTidy my Downloads"]
        );
        assert!(!pb::playbooks_dir(&cfg).exists());

        let saved = pb::save(&cfg, &made.text).unwrap();
        assert_eq!(saved.id, "files-2");
        let (all, problems) = pb::load(&cfg);
        assert_eq!(problems, Vec::<String>::new());
        let shipped = all.iter().find(|l| l.playbook.id == "files").unwrap();
        assert_eq!(shipped.source, pb::Source::Shipped);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_saved_draft_beats_the_shipped_playbook_it_ties_with() {
        let (cfg, _config) = scratch("priority");
        let picked = || {
            let (all, _) = pb::load(&cfg);
            pb::pick(&all, "task", "files", "linux", "calm").map(|p| p.id.clone())
        };
        assert_eq!(picked().as_deref(), Some("files"));
        let made = draft(&cfg, "Tidy", &CancelToken::new(), &Model::new(&[TIDY])).unwrap();
        pb::save(&cfg, &made.text).unwrap();
        assert_eq!(picked().as_deref(), Some("files-2"));

        let own = TIDY.replace("[applies_when]\n", "[applies_when]\npriority = 5\n");
        let made = draft(&cfg, "Tidy", &CancelToken::new(), &Model::new(&[&own])).unwrap();
        assert_eq!(pb::parse(&made.text).unwrap().applies_when.priority, 5);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_refused_draft_goes_back_once_with_the_reason() {
        let (cfg, _config) = scratch("fix");
        let unsafe_step = TIDY.replace(
            "name = \"List what is in Downloads\"",
            "name = \"Clear it\"\nrun = \"rm -rf ~/Downloads/old\"",
        );
        let reason = "step \"Clear it\" is a hard-class action (Delete) and must be marked risky; it runs behind its auto-backup";
        let model = Model::new(&[&unsafe_step, TIDY]);
        let made = draft(&cfg, "Tidy", &CancelToken::new(), &model).unwrap();
        assert_eq!(made.problem, None);
        let asked = model.asked();
        assert_eq!(asked.len(), 2);
        assert!(asked[1].contains(reason), "{}", asked[1]);

        // Still refused: it opens with the reason, and Save still says no.
        let model = Model::new(&[&unsafe_step, &unsafe_step]);
        let made = draft(&cfg, "Tidy", &CancelToken::new(), &model).unwrap();
        assert_eq!(made.problem.as_deref(), Some(reason));
        assert_eq!(model.asked().len(), 2);
        assert_eq!(pb::save(&cfg, &made.text).unwrap_err(), reason);

        // The second try failed: the first draft is kept.
        let model = Model::new(&[&unsafe_step]);
        let made = draft(&cfg, "Tidy", &CancelToken::new(), &model).unwrap();
        assert_eq!(made.problem.as_deref(), Some(reason));
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_cancel_while_the_model_writes_throws_the_draft_away() {
        let (cfg, _config) = scratch("cancel");
        let token = CancelToken::new();
        let model = Model {
            press: Some(token.clone()),
            ..Model::new(&[TIDY])
        };
        assert_eq!(
            draft(&cfg, "Tidy", &token, &model),
            Err("The draft was cancelled.".to_string())
        );
        // Cancelled before it started: the model is never asked.
        assert_eq!(
            draft(&cfg, "Tidy", &token, &model),
            Err("The draft was cancelled.".to_string())
        );
        assert_eq!(model.asked().len(), 1);
        assert!(!pb::playbooks_dir(&cfg).exists());
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn no_playbook_no_model_and_no_words_are_each_said() {
        let (cfg, _config) = scratch("errors");
        let go = |words: &str, model: &Model| {
            draft(&cfg, words, &CancelToken::new(), model).unwrap_err()
        };
        assert_eq!(
            go("Tidy", &Model::new(&["I can't help with that."])),
            "No playbook came back. The model said: I can't help with that."
        );
        assert_eq!(
            go("Tidy", &Model::new(&["  "])),
            "The model sent an empty reply. Try again."
        );
        assert_eq!(
            go("Tidy", &Model::new(&[])),
            "Couldn't draft the playbook: no model can answer now"
        );
        let unused = Model::new(&[TIDY]);
        assert_eq!(
            go("  ", &unused),
            "Say what this playbook should help with first."
        );
        assert_eq!(
            go(&"a".repeat(2_001), &unused),
            "That description is too long. Keep it under 2000 characters."
        );
        assert_eq!(unused.asked().len(), 0);
        let _ = std::fs::remove_dir_all(&cfg);
    }
}
