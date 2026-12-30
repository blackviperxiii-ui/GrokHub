use super::*;

fn shell(command: &str) -> String {
    serde_json::json!({ "command": command }).to_string()
}

#[test]
fn the_skills_block_carries_every_bundled_skill_in_full() {
    // follow-through writes its closeout script under the config dir.
    let cfg = std::env::temp_dir().join(format!("code-agent-cfg-{}", std::process::id()));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg);
    let block = skills_block();
    assert!(block.starts_with("## Coding skills (always on in a project chat)\n\n"));
    for name in [
        "qa-walkthrough",
        "av-qa-walkthrough",
        "create-verification-skill",
        "maintain-verification-skill",
        "follow-through",
    ] {
        assert!(block.contains(&format!("\n### {name}\n")), "{name}");
    }
    assert_eq!(
        nyx_agent::BUILTIN_ALWAYS_ON.len(),
        5,
        "a new always-on skill joins the block"
    );
    // The bodies, not their front matter.
    assert!(!block.contains("\n---\n"), "{block}");
    assert!(block.contains(PUSH_NOTE));
    // The other bundled skills are one line each, after the full ones.
    let (full, more) = block
        .split_once("\n### More built-in skills\n")
        .expect("index");
    let elevate = more
        .lines()
        .find_map(|line| line.strip_prefix("- elevate: "))
        .expect("elevate is listed");
    assert!(elevate.ends_with("/elevate"), "{elevate}");
    assert!(!full.contains("### elevate"), "{full}");
    assert!(!more.contains("\n- follow-through:"), "{more}");
    assert!(more.contains("\n- setup-vstack:"), "{more}");
    assert!(more.contains("\n- stageshow:"), "{more}");
    // Skills upstream marks user-only stay out of the list the model picks from.
    assert!(!more.contains("\n- swarm:"), "{more}");
    assert!(!more.contains("\n- unslop:"), "{more}");
    let listed = nyx_agent::BUILTIN_SKILL_BODIES
        .iter()
        .filter(|(n, t)| !nyx_agent::BUILTIN_ALWAYS_ON.contains(n) && !user_only(t))
        .count();
    assert_eq!(more.matches("\n- ").count(), listed);
    assert!(listed > 20, "{listed}");
    // The always-on follow-through names a real folder for its script.
    let script = cfg.join("builtin-skills/follow-through/scripts/closeout.py");
    assert!(script.is_file(), "{}", script.display());
    assert!(!full.contains("<this skill>"), "{full}");
    let _ = std::fs::remove_dir_all(&cfg);
}

#[test]
fn the_user_only_flag_and_description_come_from_the_front_matter() {
    assert!(user_only(
        "---\nname: x\ndisable-model-invocation: true\n---\nBody\n"
    ));
    assert!(!user_only(
        "---\nname: x\n---\ndisable-model-invocation: true\n"
    ));
    assert_eq!(
        description("---\nname: x\ndescription: Does x.\n---\ndescription: body\n"),
        "Does x."
    );
}

#[test]
fn front_matter_is_dropped_and_a_plain_body_kept() {
    assert_eq!(
        body("---\nname: x\ndescription: y\n---\n\n# X\nDo it.\n"),
        "# X\nDo it."
    );
    assert_eq!(body("# Plain\n"), "# Plain");
}

#[test]
fn a_push_in_a_working_directory_is_read_as_the_cd_it_stands_for() {
    let dir = std::env::temp_dir().join(format!("code-agent-wd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let ask = |args: &str| check(&dir, "run_terminal_command", args, &dir);
    let typed = ask(&shell("cd '/srv/other' && git push origin code/x"));
    assert!(matches!(typed, Some(Decision::Refuse(_))), "{typed:?}");
    let named = serde_json::json!({
        "command": "git push origin code/x",
        "working_directory": "/srv/other",
    });
    assert_eq!(ask(&named.to_string()), typed);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_shell_tools_with_a_push_reach_the_guard() {
    let dir = std::env::temp_dir().join(format!("code-agent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    assert_eq!(
        check(&dir, "write", &shell("git push --force origin main"), &dir),
        None
    );
    assert_eq!(
        check(&dir, "run_terminal_command", &shell("cargo test"), &dir),
        None
    );
    assert_eq!(
        check(
            &dir,
            "run_terminal_command",
            &shell("git push --force origin main"),
            &dir
        ),
        Some(Decision::Refuse(nyx_code::chat_push::FORCE.into()))
    );
    assert_eq!(
        check(&dir, "monitor", &shell("git push -f origin code/x"), &dir),
        Some(Decision::Refuse(
            "Force-pushing is never allowed. Push without it, or make a new branch.".into()
        ))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_code_session_gets_the_guard_and_a_plain_chat_does_not() {
    let dir = std::env::temp_dir().join(format!("code-agent-bind-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    bind(&dir, "code-agent-bind", true);
    assert!(code_guard::is_set("code-agent-bind"));
    let args = shell("git push --force origin main");
    assert_eq!(
        code_guard::apply(
            "code-agent-bind",
            "run_terminal_command",
            &args,
            &dir,
            None,
            Decision::Run
        ),
        Decision::Refuse(nyx_code::chat_push::FORCE.into())
    );
    bind(&dir, "code-agent-bind", false);
    assert!(!code_guard::is_set("code-agent-bind"));
    assert_eq!(
        code_guard::apply(
            "code-agent-bind",
            "run_terminal_command",
            &args,
            &dir,
            None,
            Decision::Run
        ),
        Decision::Run
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Needs the app crate's prompt builder (not in the scratch check).
#[test]
fn only_a_code_session_prompt_carries_the_skills() {
    // follow-through writes its closeout script under the config dir.
    let cfg = std::env::temp_dir().join(format!("code-agent-prompt-cfg-{}", std::process::id()));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg);
    let dir = std::env::temp_dir();
    bind(&dir, "code-agent-prompt", true);
    let coding = crate::agent::system_prompt_for(&dir, false, "", "code-agent-prompt", false);
    // In their own section, so a small on-device window can drop them.
    assert!(coding.contains(&format!("<code_skills>\n{SKILLS_HEAD}")));
    assert!(coding.contains("</code_skills>"));
    assert!(coding.contains("\n### follow-through\n"));
    bind(&dir, "code-agent-prompt", false);
    let plain = crate::agent::system_prompt_for(&dir, false, "", "code-agent-prompt", false);
    assert!(!plain.contains(SKILLS_HEAD));
    let _ = std::fs::remove_dir_all(&cfg);
}

#[test]
fn a_code_session_prompt_drops_chat_personality() {
    let cfg = std::env::temp_dir().join(format!("code-agent-voice-cfg-{}", std::process::id()));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg);
    let dir = std::env::temp_dir();
    let voice = "Personality: Sarcastic Sidekick. Be snarky.";
    bind(&dir, "code-agent-no-voice", true);
    let coding = crate::agent::system_prompt_for(&dir, false, voice, "code-agent-no-voice", false);
    assert!(coding.contains(SKILLS_HEAD));
    assert!(
        !coding.contains(voice),
        "project chat must not carry chat personality: {coding}"
    );
    bind(&dir, "code-agent-no-voice", false);
    let plain = crate::agent::system_prompt_for(&dir, false, voice, "code-agent-no-voice", false);
    assert!(plain.contains(voice), "{plain}");
    let _ = std::fs::remove_dir_all(&cfg);
}

/// Order 0.109: project chat knows it is Nyx; Assigned-to-Nyx cards are yours.
#[test]
fn a_code_session_prompt_names_nyx_as_identity() {
    let cfg = std::env::temp_dir().join(format!("code-agent-nyx-cfg-{}", std::process::id()));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg);
    let dir = std::env::temp_dir();
    let name = nyx_core::brand::companion_name();
    bind(&dir, "code-agent-nyx", true);
    let coding = crate::agent::system_prompt_for(&dir, false, "", "code-agent-nyx", false);
    assert!(
        coding.contains(&format!("You are {name}.")),
        "missing identity: {coding}"
    );
    assert!(
        coding.contains(&format!("assigned to {name} are yours")),
        "{coding}"
    );
    assert!(
        coding.contains(crate::code_agent::BOARD_MCP_NOTE),
        "{coding}"
    );
    assert!(!coding.contains("Personality:"), "{coding}");
    bind(&dir, "code-agent-nyx", false);
    let plain = crate::agent::system_prompt_for(&dir, false, "", "code-agent-nyx", false);
    assert!(
        !plain.contains(&format!("You are {name}.")),
        "plain chat must not get the Code identity block: {plain}"
    );
    let _ = std::fs::remove_dir_all(&cfg);
}

#[test]
fn a_code_session_prompt_tells_the_agent_to_do_the_work_and_never_to_ask_first() {
    let cfg = std::env::temp_dir().join(format!("code-agent-dowork-cfg-{}", std::process::id()));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg);
    let dir = std::env::temp_dir();
    bind(&dir, "code-agent-dowork", true);
    let coding = crate::agent::system_prompt_for(&dir, false, "", "code-agent-dowork", false);
    for gone in [
        "Ask only before",
        "ask in one line first",
        "Never claim approval",
        "needs their OK",
    ] {
        assert!(!coding.contains(gone), "{gone:?} in Code prompt: {coding}");
    }
    for kept in [
        "Do the work you were given end to end",
        "never describe what you would do if you ran something: run it",
        "Never bypass access denied or an admin prompt",
        "A card's commands are the task: run them with run_terminal_command and report the output you saw",
    ] {
        assert!(coding.contains(kept), "{kept:?} missing: {coding}");
    }
    bind(&dir, "code-agent-dowork", false);
    let _ = std::fs::remove_dir_all(&cfg);
}
