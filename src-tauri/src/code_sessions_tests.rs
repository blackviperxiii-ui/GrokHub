use super::*;
use std::collections::BTreeMap;

use nyx_agent::perm::ConfigGuard;
use nyx_agent::{ContentPart, InputItem, Usage};

use crate::projects::chat::{attached, Attached, PROJECT_FILE};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nyx-code-sessions-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// What the Code tab left for a session it bound: the mark, the folder, a
/// checkpoint and a plan.
fn saved_code_session(config: &Path, id: &str, folder: &Path) {
    let dir = session_dir(config, id).expect("dir");
    std::fs::create_dir_all(&dir).expect("session dir");
    std::fs::write(dir.join(CODE_MARK), b"").expect("mark");
    std::fs::write(
        dir.join(WORKSPACE_FILE),
        folder.to_string_lossy().as_bytes(),
    )
    .expect("workspace");
    std::fs::write(
        dir.join(CHECKPOINT_FILE),
        format!("{{\"goal\":\"Fix {id}\",\"next\":\"Run the tests\",\"blocker\":\"\"}}"),
    )
    .expect("checkpoint");
    std::fs::write(dir.join("plan.md"), format!("Ship {id}\n- [ ] Write it")).expect("plan");
}

fn said(config: &Path, id: &str, folder: &Path, text: &str) {
    let _config = ConfigGuard::set(config);
    nyx_agent::record_turn(
        id,
        &folder.to_string_lossy(),
        "",
        &[InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(text.into())],
        }],
        &Usage::default(),
        "",
        text,
    )
    .expect("turn");
}

/// Every file under `root`, by its path from `root`, with its bytes.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).expect("under root");
                out.insert(
                    rel.to_string_lossy().replace('\\', "/"),
                    std::fs::read(&path).expect("read"),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn two_saved_code_sessions_become_two_chats_bound_to_their_folders() {
    let config = temp_dir("migrate-cfg");
    let (alpha, beta) = (temp_dir("migrate-alpha"), temp_dir("migrate-beta"));
    saved_code_session(&config, "shell-code-alpha", &alpha);
    saved_code_session(&config, "shell-code-beta", &beta);
    said(&config, "shell-code-alpha", &alpha, "Fix the login page");
    said(&config, "shell-code-beta", &beta, "Add a dark theme");
    let before = files(&config);

    assert_eq!(migrate_to_chats(&config), 2);

    assert_eq!(
        attached(&config, "shell-code-alpha"),
        Ok(Some(Attached::Here(alpha.clone())))
    );
    assert_eq!(
        attached(&config, "shell-code-beta"),
        Ok(Some(Attached::Here(beta.clone())))
    );
    // Everything the sessions had is still there, byte for byte, turns and
    // all: the migration only added each chat's project file.
    let mut expected = before.clone();
    for (id, folder) in [("shell-code-alpha", &alpha), ("shell-code-beta", &beta)] {
        expected.insert(
            format!("sessions/{id}/{PROJECT_FILE}"),
            folder.to_string_lossy().as_bytes().to_vec(),
        );
    }
    assert_eq!(files(&config), expected);
    {
        let _config = ConfigGuard::set(&config);
        let rows = crate::history::list(&config);
        let titles: BTreeMap<&str, &str> = rows
            .iter()
            .map(|row| (row.id.as_str(), row.title.as_str()))
            .collect();
        assert_eq!(titles.get("shell-code-alpha"), Some(&"Fix the login page"));
        assert_eq!(titles.get("shell-code-beta"), Some(&"Add a dark theme"));
    }
    for dir in [config, alpha, beta] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn running_the_migration_twice_changes_nothing() {
    let config = temp_dir("twice-cfg");
    let (alpha, beta) = (temp_dir("twice-alpha"), temp_dir("twice-beta"));
    saved_code_session(&config, "shell-code-alpha", &alpha);
    saved_code_session(&config, "shell-code-beta", &beta);

    assert_eq!(migrate_to_chats(&config), 2);
    let once = files(&config);
    assert_eq!(migrate_to_chats(&config), 0);
    assert_eq!(files(&config), once);
    for dir in [config, alpha, beta] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn a_plain_chat_and_a_chat_with_its_own_project_are_left_alone() {
    let config = temp_dir("alone-cfg");
    let (code_folder, picked) = (temp_dir("alone-code"), temp_dir("alone-picked"));
    // A Code session whose chat was later given another project in Chat.
    saved_code_session(&config, "shell-code-moved", &code_folder);
    crate::projects::chat::keep(&config, "shell-code-moved", &picked).expect("keep");
    // A chat that only has a plan, and no Code mark.
    let plain = session_dir(&config, "shell-plain").expect("dir");
    std::fs::create_dir_all(&plain).expect("plain dir");
    std::fs::write(plain.join("plan.md"), "Just a plan").expect("plan");
    // A Code mark with no folder saved.
    let bare = session_dir(&config, "shell-code-bare").expect("dir");
    std::fs::create_dir_all(&bare).expect("bare dir");
    std::fs::write(bare.join(CODE_MARK), b"").expect("mark");
    let before = files(&config);

    assert_eq!(migrate_to_chats(&config), 0);
    assert_eq!(files(&config), before);
    assert_eq!(
        attached(&config, "shell-code-moved"),
        Ok(Some(Attached::Here(picked.clone())))
    );
    assert_eq!(attached(&config, "shell-plain"), Ok(None));
    assert_eq!(attached(&config, "shell-code-bare"), Ok(None));
    for dir in [config, code_folder, picked] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn a_code_session_whose_folder_is_gone_is_attached_as_missing() {
    let config = temp_dir("gone-cfg");
    let gone = temp_dir("gone-folder");
    saved_code_session(&config, "shell-code-gone", &gone);
    std::fs::remove_dir_all(&gone).expect("remove folder");

    assert_eq!(migrate_to_chats(&config), 1);
    assert_eq!(
        attached(&config, "shell-code-gone"),
        Ok(Some(Attached::Missing(gone)))
    );
    let _ = std::fs::remove_dir_all(config);
}

#[test]
fn a_config_with_no_sessions_folder_migrates_nothing() {
    let config = temp_dir("empty-cfg");
    assert_eq!(migrate_to_chats(&config), 0);
    assert!(!config.join("sessions").exists());
    let _ = std::fs::remove_dir_all(config);
}

#[test]
fn an_id_that_could_leave_the_folder_has_no_session_dir() {
    let cfg = temp_dir("ids");
    for id in ["a/b", "a\\b", ".", "..", "", "nul\0"] {
        assert_eq!(session_dir(&cfg, id), None, "{id:?}");
    }
    let _ = std::fs::remove_dir_all(&cfg);
}
