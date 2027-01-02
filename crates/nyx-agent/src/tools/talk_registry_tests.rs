//! LO-45: the tool list a Talk chat sends, its one upgrade, and loads.

use serde_json::{json, Value};

use super::*;
use crate::brain::{Brief, Intent};
use crate::gate::{Gate, PermMode};

const ON: Settings = Settings { enabled: true };
const OFF: Settings = Settings { enabled: false };

/// Pins deferred tools on for this thread so `load_tool_schema` reads them as on.
struct LazyOn;

impl LazyOn {
    fn set() -> Self {
        set_enabled_for_tests(Some(true));
        Self
    }
}

impl Drop for LazyOn {
    fn drop(&mut self) {
        set_enabled_for_tests(None);
    }
}

fn gate(readonly: bool) -> Gate {
    Gate {
        mode: PermMode::Auto,
        readonly_session: readonly,
        attended: true,
        desktop: false,
    }
}

fn chat() -> Brief {
    Brief {
        intent: Intent::Chat,
        domain: "general".into(),
        confidence: 100,
        ..Default::default()
    }
}

fn task() -> Brief {
    Brief {
        intent: Intent::Task,
        domain: "files".into(),
        confidence: 100,
        ..Default::default()
    }
}

/// One user turn in `session`: its Brief, then the list the model is sent.
fn turn(session: &str, brief: &Brief, cfg: Settings) -> Vec<Value> {
    note_brief(session, brief);
    begin_turn(session);
    schemas_for_settings(&gate(false), cfg)
}

fn wire(tools: &[Value]) -> String {
    serde_json::to_string(tools).unwrap()
}

fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect()
}

fn index(tools: &[Value]) -> String {
    tools
        .iter()
        .find(|t| t["name"] == TOOL_SEARCH)
        .and_then(|t| t["description"].as_str())
        .unwrap_or("")
        .to_string()
}

#[test]
fn talk_chat_indexes_the_workspace_tools_instead_of_sending_them() {
    let tools = turn("talk-reg-names", &chat(), ON);
    let sent = names(&tools);
    for name in ["write", "read_file", "run_terminal_command"] {
        assert!(!sent.iter().any(|n| n == name), "{name} sent: {sent:?}");
    }
    for name in TALK_DEMOTED {
        assert!(!sent.iter().any(|n| n == name), "{name} sent: {sent:?}");
    }
    assert!(sent.iter().any(|n| n == "web_search"), "web_search stays");
    let index = index(&tools);
    assert!(
        index.contains("\nread_file — Read a workspace file\n"),
        "{index}"
    );
    assert!(
        index.contains("run_terminal_command — Run a shell command"),
        "{index}"
    );
    let lines: Vec<&str> = index
        .split_once("Full deferred index:\n")
        .map(|(_, l)| l)
        .unwrap_or("")
        .lines()
        .collect();
    let mut sorted = lines.clone();
    sorted.sort();
    assert_eq!(lines, sorted, "the index stays sorted");
}

#[test]
fn full_chat_sends_todays_list() {
    begin_turn("talk-reg-today");
    let today = schemas_for_settings(&gate(false), ON);
    let full = turn("talk-reg-full", &task(), ON);
    assert_eq!(wire(&full), wire(&today));
    assert!(names(&full).iter().any(|n| n == "read_file"));
}

#[test]
fn talk_then_task_appends_the_demoted_list_once_then_holds() {
    let s = "talk-reg-upgrade";
    let first = turn(s, &chat(), ON);
    let second = turn(s, &task(), ON);
    let head = wire(&first);
    let grown = wire(&second);
    assert!(
        grown.starts_with(head.trim_end_matches(']')),
        "the upgrade only appends"
    );
    let added: Vec<String> = names(&second)[first.len()..].to_vec();
    assert_eq!(added, TALK_DEMOTED.map(str::to_string));
    let third = turn(s, &chat(), ON);
    assert_eq!(wire(&third), grown, "byte-identical after the upgrade");
    let fourth = turn(s, &task(), ON);
    assert_eq!(wire(&fourth), grown);
}

#[test]
fn task_then_chat_stays_full() {
    begin_turn("talk-reg-today-2");
    let today = wire(&schemas_for_settings(&gate(false), ON));
    let s = "talk-reg-task-first";
    assert_eq!(wire(&turn(s, &task(), ON)), today);
    assert_eq!(wire(&turn(s, &chat(), ON)), today);
}

#[test]
fn load_read_file_upgrades_a_talk_chat_and_still_fails_on_full() {
    let _lazy = LazyOn::set();
    let s = "talk-reg-load";
    let before = turn(s, &chat(), ON);
    let out = run_load_tool_schema(&json!({"name": "read_file"}));
    assert!(!out.failed, "{}", out.text);
    assert!(out.text.contains("\"read_file\""), "{}", out.text);
    let after = schemas_for_settings(&gate(false), ON);
    let added: Vec<String> = names(&after)[before.len()..].to_vec();
    assert_eq!(added, TALK_DEMOTED.map(str::to_string), "all at once");
    // Loading another demoted tool now changes nothing.
    assert!(!run_load_tool_schema(&json!({"name": "write"})).failed);
    assert_eq!(wire(&schemas_for_settings(&gate(false), ON)), wire(&after));

    turn("talk-reg-load-full", &task(), ON);
    let out = run_load_tool_schema(&json!({"name": "read_file"}));
    assert!(out.failed);
    assert!(out.text.contains("always available"), "{}", out.text);
}

#[test]
fn talk_leaves_lazy_off_and_job_sets_as_they_were() {
    begin_turn("talk-reg-legacy-none");
    let legacy = wire(&schemas_for_settings(&gate(false), OFF));
    assert_eq!(wire(&turn("talk-reg-legacy", &chat(), OFF)), legacy);

    let s = "talk-reg-job";
    let _job = crate::run::bind_job_tool_set(s, crate::tools::ToolSet::background());
    begin_turn("talk-reg-job-none");
    let today = wire(&schemas_for_settings(&gate(false), ON));
    assert_eq!(wire(&turn(s, &chat(), ON)), today);
    // A child of a job session inherits the job, so it stays Full too.
    note_brief(&format!("{s}/child"), &chat());
    begin_turn(&format!("{s}/child"));
    assert_eq!(wire(&schemas_for_settings(&gate(false), ON)), today);
    crate::run::clear_job_tool_set(s);
}

#[test]
fn read_only_talk_chat_upgrades_to_the_read_tools_it_may_see() {
    let s = "talk-reg-readonly";
    note_brief(s, &chat());
    begin_turn(s);
    let ro = gate(true);
    let first = schemas_for_settings(&ro, ON);
    assert!(!names(&first).iter().any(|n| n == "read_file"));
    assert!(
        !index(&first).contains("write —"),
        "write is hidden read-only"
    );
    note_brief(s, &task());
    let after = schemas_for_settings(&ro, ON);
    let added: Vec<String> = names(&after)[first.len()..].to_vec();
    assert_eq!(
        added,
        [
            "read_file",
            "list_dir",
            "grep",
            "glob",
            "get_command_or_subagent_output",
            "diagnose"
        ]
    );
}

#[test]
fn a_picture_ask_sends_the_picture_tool_up_front_at_the_tail() {
    let image = Brief {
        intent: Intent::Image,
        domain: "media".into(),
        confidence: 100,
        ..Default::default()
    };
    let before = turn("talk-reg-image", &chat(), ON);
    assert!(!names(&before).iter().any(|n| n == "image_generate"));
    let tools = turn("talk-reg-image", &image, ON);
    let sent = names(&tools);
    assert!(sent.iter().any(|n| n == "image_generate"), "{sent:?}");
    // Only the tail grew: the cached prefix the first turn sent holds.
    assert!(wire(&tools).starts_with(wire(&before).trim_end_matches(']')));
    // A read-only chat never gets it, picture ask or not.
    note_brief("talk-reg-image-ro", &image);
    begin_turn("talk-reg-image-ro");
    let readonly = names(&schemas_for_settings(&gate(true), ON));
    assert!(
        !readonly.iter().any(|n| n == "image_generate"),
        "{readonly:?}"
    );
}

#[test]
fn hangout_picture_and_video_asks_offer_media_tools_up_front() {
    let s = "talk-reg-hangout-media";
    let before = turn(s, &chat(), ON);
    assert!(!names(&before).iter().any(|n| n == "image_generate"));
    assert!(!names(&before).iter().any(|n| n == "video_generate"));

    ensure_media_tools(s, "Nyx send me a picture of yourself");
    let after_img = turn(s, &chat(), ON);
    let sent_img = names(&after_img);
    assert!(
        sent_img.iter().any(|n| n == "image_generate"),
        "{sent_img:?}"
    );
    assert!(wire(&after_img).starts_with(wire(&before).trim_end_matches(']')));

    ensure_media_tools(s, "make a short video of ocean waves");
    let after_vid = turn(s, &chat(), ON);
    let sent_vid = names(&after_vid);
    assert!(
        sent_vid.iter().any(|n| n == "video_generate"),
        "{sent_vid:?}"
    );
    assert!(wire(&after_vid).starts_with(wire(&after_img).trim_end_matches(']')));
}

#[test]
fn print_lab_chat_offers_its_tools_up_front_and_other_chats_do_not() {
    let lab = "shell-printlab-reg-1";
    let other = "shell-reg-print-lab-other";
    ensure_pinned_tools(lab);
    ensure_pinned_tools(other);

    // These three show with no printer saved and no Blender installed.
    let sent = names(&turn(lab, &chat(), ON));
    for name in ["print3d_printers", "blender_inspect_scene", "cad_status"] {
        assert!(sent.iter().any(|n| n == name), "{name}: {sent:?}");
    }
    let plain = names(&turn(other, &chat(), ON));
    assert!(
        !plain
            .iter()
            .any(|n| n.starts_with("print3d_") || n.starts_with("cad_")),
        "{plain:?}"
    );
    // A read-only turn still gets no tool that acts on a printer.
    begin_turn(lab);
    let readonly = names(&schemas_for_settings(&gate(true), ON));
    for name in ["print3d_start", "print3d_control", "print3d_upload"] {
        assert!(!readonly.iter().any(|n| n == name), "{name}: {readonly:?}");
    }
}

#[test]
fn main_chat_3d_model_ask_loads_cad_and_prep_tools_up_front() {
    let s = "shell-main-chat-3d-ask";
    let comfy = crate::tools::cad::offer_gen3d_for_tests();
    let before = turn(s, &chat(), ON);
    for name in [
        "cad_status",
        "cad_compile",
        "cad_gen3d",
        "cad_repair_export",
        "print3d_slice",
    ] {
        assert!(
            !names(&before).iter().any(|n| n == name),
            "before should defer {name}"
        );
    }

    ensure_media_tools(
        s,
        "generate me a detailed 3d printable model of a demon skull using black and red pla",
    );
    let after = turn(s, &chat(), ON);
    let sent = names(&after);
    for name in PRINTABLE_3D_TOOLS {
        assert!(sent.iter().any(|n| n == name), "missing {name}: {sent:?}");
    }
    for action in ["print3d_start", "print3d_control", "print3d_upload"] {
        assert!(
            !sent.iter().any(|n| n == action),
            "printer action {action} must stay deferred"
        );
    }
    assert!(wire(&after).starts_with(wire(&before).trim_end_matches(']')));

    // Without a ComfyUI backend only cad_gen3d drops out.
    drop(comfy);
    let no_gen3d = names(&turn(s, &chat(), ON));
    for name in PRINTABLE_3D_TOOLS {
        assert_eq!(
            no_gen3d.iter().any(|n| n == name),
            *name != "cad_gen3d",
            "{name}: {no_gen3d:?}"
        );
    }
    let _comfy = crate::tools::cad::offer_gen3d_for_tests();

    // Read-only chat excludes write CAD/print3d tools while keeping cad_status.
    let ro = "shell-main-chat-3d-ask-ro";
    ensure_media_tools(
        ro,
        "generate me a detailed 3d printable model of a demon skull using black and red pla",
    );
    begin_turn(ro);
    let readonly = names(&schemas_for_settings(&gate(true), ON));
    assert!(
        readonly.iter().any(|n| n == "cad_status"),
        "cad_status should remain allowed in read-only chat"
    );
    for write_tool in [
        "cad_compile",
        "cad_gen3d",
        "cad_repair_export",
        "print3d_repair",
        "print3d_slice",
    ] {
        assert!(
            !readonly.iter().any(|n| n == write_tool),
            "read-only chat must exclude {write_tool}: {readonly:?}"
        );
    }

    // Casual chat loads none of them.
    let casual = "shell-main-chat-casual-no-3d";
    ensure_media_tools(casual, "hey, how's it going");
    let casual_tools = names(&turn(casual, &chat(), ON));
    for name in PRINTABLE_3D_TOOLS {
        assert!(
            !casual_tools.iter().any(|n| n == name),
            "casual chat must not load {name}: {casual_tools:?}"
        );
    }
}

#[test]
fn casual_talk_about_3d_models_loads_no_cad_tools() {
    for (s, text) in [
        ("shell-main-chat-3d-hobby-1", "I used to design 3d models."),
        (
            "shell-main-chat-3d-hobby-2",
            "I love to make 3d models in my spare time.",
        ),
    ] {
        ensure_media_tools(s, text);
        assert_eq!(pinned_tools(s), Vec::<&str>::new(), "{text:?}");
        let sent = names(&turn(s, &chat(), ON));
        assert!(
            !sent.iter().any(|n| n == "cad_compile"),
            "{text:?}: {sent:?}"
        );
    }
}
