use super::*;

fn dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-shell-episode-{label}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn step(dir: &Path, chat: &str, id: &str, tool: &str, decision: &str, result: &str) {
    let mut span = hx::Span::soft_allow(
        chat,
        tool,
        r#"{"x":1}"#,
        result,
        "c",
        hx::AccessMode::Supervised,
        "grok_build",
    );
    span.decision = decision.into();
    span.goal_step = "Turn on Wi-Fi".into();
    hx::append_span(dir, &span.in_episode(id).on_path("E")).expect("span");
}

/// Where an older build kept its cards.
fn park_dir(dir: &Path) -> PathBuf {
    dir.join("harness").join("park")
}

/// A card an older build's episode left on disk, named the way it named
/// them. Nothing posts one now; the panel and the end leave it alone.
fn old_card(dir: &Path, id: &str, n: u32, class: &str) -> String {
    let park_id = format!("epk-{id}-{n}");
    let park = park_dir(dir);
    std::fs::create_dir_all(&park).expect("park dir");
    std::fs::write(
        park.join(format!("{park_id}.json")),
        format!(
            r#"{{"id":"{park_id}","path":"E","tool":"click","action":"Click Send","class":"{class}","ts_ms":{n}}}"#
        ),
    )
    .expect("park");
    park_id
}

/// An older build's Approve on its card, as it wrote it.
fn old_answer(dir: &Path, park_id: &str) {
    std::fs::write(park_dir(dir).join(format!("{park_id}.answer")), "approve").expect("answer");
}

/// The files left in the old card folder, sorted.
fn park_files(dir: &Path) -> Vec<String> {
    let mut left: Vec<String> = std::fs::read_dir(park_dir(dir))
        .expect("park dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    left
}

#[test]
fn the_panel_lists_only_this_episodes_steps_and_counts_them_in_the_header() {
    let d = dir("panel");
    step(&d, "chat", "ep-1", "click", "allow", "click ok");
    step(&d, "chat", "ep-1", "type", "deny", "denied");
    step(&d, "chat", "ep-1", hx::REPLY_TOOL, "allow", "said it");
    step(&d, "chat", "ep-1", ep::EPISODE_TOOL, "begin", "open");
    step(&d, "chat", "ep-2", "click", "allow", "other episode");
    let p = panel(&d, "chat", "ep-1", 0, 4 * 60_000, None, false, false);
    assert_eq!(p.header, "Desktop session · 2 steps · 4 min");
    assert_eq!(
        p.steps,
        vec![
            StepRow {
                n: 1,
                tool: "click".into(),
                decision: "allow".into(),
                result: "click ok".into(),
                goal_step: "Turn on Wi-Fi".into(),
            },
            StepRow {
                n: 2,
                tool: "type".into(),
                decision: "deny".into(),
                result: "denied".into(),
                goal_step: "Turn on Wi-Fi".into(),
            },
        ]
    );
    assert_eq!((p.state.as_str(), p.ended), ("running", None));
    let one = panel(&d, "chat", "ep-1", 0, 0, None, true, true);
    assert_eq!((one.state.as_str(), one.cua), ("paused", true));
}

#[test]
fn an_end_marker_ends_the_panel_and_a_step_result_never_shows_a_secret() {
    let d = dir("end");
    step(
        &d,
        "chat",
        "ep-1",
        "type",
        "allow",
        "typed xai-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA into the box",
    );
    step(&d, "chat", "ep-1", ep::EPISODE_TOOL, "end", "halt");
    let p = panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    assert_eq!(p.ended.as_deref(), Some("halt"));
    assert_eq!(p.state, "ended");
    assert!(!p.steps[0].result.contains("xai-AAAA"), "{:?}", p.steps[0]);
}

#[test]
fn an_old_builds_card_never_shows_and_never_hides_the_picture() {
    let d = dir("parks");
    old_card(&d, "ep-1", 3, "send");
    old_card(&d, "ep-1", 4, "credentials");
    let shot = Some("data:image/png;base64,AAAA".to_string());
    let p = panel(&d, "chat", "ep-1", 0, 0, shot.clone(), false, false);
    assert_eq!(p.parks, Vec::new());
    assert!(!p.resume);
    assert_eq!(p.frame, shot, "nothing waits, so the picture stays");
}

#[test]
fn the_answer_command_has_no_card_to_answer_and_writes_nothing() {
    let d = dir("answer");
    let card = old_card(&d, "ep-1", 3, "send");
    assert_eq!(
        tauri::async_runtime::block_on(crate::episode_answer()),
        Err("Nothing on this chat waits for an OK: desktop steps run without one.".into())
    );
    assert_eq!(card, "epk-ep-1-3");
    assert_eq!(
        park_files(&d),
        vec!["epk-ep-1-3.json".to_string()],
        "nothing was written"
    );
}

#[test]
fn write_end_marks_the_episode_stopped_and_denies_nothing() {
    let d = dir("write-end");
    old_card(&d, "ep-1", 3, "delete");
    old_card(&d, "ep-2", 1, "delete");
    write_end(&d, "chat", "ep-1", "stop");
    assert_eq!(
        park_files(&d),
        vec!["epk-ep-1-3.json".to_string(), "epk-ep-2-1.json".to_string()]
    );
    let p = panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    assert_eq!(p.ended.as_deref(), Some("stop"));
    let spans: Vec<(String, String, String)> = hx::read_spans(&d, "chat")
        .expect("spans")
        .into_iter()
        .map(|s| (s.tool, s.decision, s.result))
        .collect();
    assert_eq!(
        spans,
        vec![(
            ep::EPISODE_TOOL.to_string(),
            "end".to_string(),
            "stop".to_string()
        )]
    );
}

#[test]
fn the_stops_that_end_an_episode_are_the_engines_words() {
    for stop in [
        "episode_verified",
        "halted",
        "cancelled",
        "episode_idle",
        "episode_unconfirmed",
    ] {
        assert!(ends(stop), "{stop}");
    }
    for stop in ["end_turn", "episode_ladder_pause", "error", "max_turns"] {
        assert!(!ends(stop), "{stop}");
    }
}

struct Desk {
    locked: bool,
    image: Option<String>,
    failed: bool,
}

impl DesktopOps for Desk {
    fn halted(&self) -> bool {
        false
    }
    fn locked(&self) -> bool {
        self.locked
    }
    fn call(&self, _name: &str, _args: &serde_json::Value) -> ToolOutput {
        ToolOutput {
            text: "windows: Settings".into(),
            image_data_url: self.image.clone(),
            failed: self.failed,
            mcp_app: None,
            ..Default::default()
        }
    }
}

fn tapped(desk: Desk) -> (FrameTap, FrameSlot) {
    let slot = FrameSlot::default();
    (
        FrameTap {
            inner: Box::new(desk),
            slot: slot.clone(),
        },
        slot,
    )
}

#[test]
fn a_screenshot_lands_in_the_slot_and_the_tool_output_is_unchanged() {
    let (tap, slot) = tapped(Desk {
        locked: false,
        image: Some("data:image/png;base64,AAAA".into()),
        failed: false,
    });
    assert_eq!(slot.get(), None);
    let out = tap.call("screenshot", &serde_json::json!({}));
    assert_eq!(out.text, "windows: Settings");
    assert_eq!(
        out.image_data_url.as_deref(),
        Some("data:image/png;base64,AAAA")
    );
    assert_eq!(slot.get().as_deref(), Some("data:image/png;base64,AAAA"));
    // A click is not a picture: the slot keeps the last frame.
    tap.call("click", &serde_json::json!({"x": 1, "y": 2}));
    assert_eq!(slot.get().as_deref(), Some("data:image/png;base64,AAAA"));
}

#[test]
fn a_locked_screen_an_oversized_picture_or_a_failed_shot_never_reach_the_page() {
    let (tap, slot) = tapped(Desk {
        locked: true,
        image: Some("data:image/png;base64,AAAA".into()),
        failed: false,
    });
    slot.set(Some("old".into()));
    tap.call("screenshot", &serde_json::json!({}));
    assert_eq!(slot.get(), None, "the lock screen clears the old frame");
    let huge = format!("data:image/png;base64,{}", "A".repeat(FRAME_CAP));
    let (tap, slot) = tapped(Desk {
        locked: false,
        image: Some(huge),
        failed: false,
    });
    tap.call("screenshot", &serde_json::json!({}));
    assert_eq!(slot.get(), None);
    let (tap, slot) = tapped(Desk {
        locked: false,
        image: Some("data:image/png;base64,AAAA".into()),
        failed: true,
    });
    slot.set(Some("kept".into()));
    tap.call("screenshot", &serde_json::json!({}));
    assert_eq!(
        slot.get().as_deref(),
        Some("kept"),
        "a failed shot leaves it alone"
    );
}

#[test]
fn a_frame_carries_the_time_it_was_set_and_clearing_drops_both() {
    let slot = FrameSlot::default();
    assert_eq!(slot.stamped(), None);
    let before = nyx_core::now_ms();
    slot.set(Some("data:image/png;base64,AAAA".into()));
    let (frame, at) = slot.stamped().expect("a frame");
    assert_eq!(frame, "data:image/png;base64,AAAA");
    assert!(at >= before && at <= nyx_core::now_ms(), "{at} vs {before}");
    assert_eq!(slot.get().as_deref(), Some("data:image/png;base64,AAAA"));
    slot.set(None);
    assert_eq!(slot.stamped(), None);
}

#[test]
fn the_watcher_emits_when_the_panel_changes_and_marks_a_closed_episode_ended() {
    let d = dir("watch");
    let open = Open {
        id: "ep-1".into(),
        started_ms: nyx_core::now_ms(),
        turn: 1,
        paused: false,
        cua: false,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let live = Arc::new(Mutex::new(Some(open)));
    let seen: Arc<Mutex<Vec<Panel>>> = Arc::default();
    let handle = {
        let (stop, live, seen, d) = (stop.clone(), live.clone(), seen.clone(), d.clone());
        std::thread::spawn(move || {
            watch(
                &stop,
                &d,
                "chat",
                &|| live.lock().unwrap().clone(),
                &|| None,
                &mut |p| seen.lock().unwrap().push(p.clone()),
            )
        })
    };
    let wait_for = |want: usize| {
        for _ in 0..100 {
            if seen.lock().unwrap().len() >= want {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("watcher emitted {} panels", seen.lock().unwrap().len());
    };
    wait_for(1);
    step(&d, "chat", "ep-1", "click", "allow", "click ok");
    wait_for(2);
    *live.lock().unwrap() = None;
    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
    let got = seen.lock().unwrap().clone();
    let states: Vec<(usize, &str)> = got
        .iter()
        .map(|p| (p.steps.len(), p.state.as_str()))
        .collect();
    assert_eq!(states, vec![(0, "running"), (1, "running"), (1, "ended")]);
}

#[test]
fn the_cua_flag_comes_from_the_saved_app_json_and_defaults_off() {
    let d = dir("cua-flag");
    assert!(!cua_flag(&d));
    std::fs::write(d.join("app.json"), r#"{"deviceName":"cabin"}"#).unwrap();
    assert!(!cua_flag(&d));
    std::fs::write(d.join("app.json"), r#"{"cuaDriver":true}"#).unwrap();
    assert!(cua_flag(&d));
    std::fs::write(d.join("app.json"), "not json").unwrap();
    assert!(!cua_flag(&d));
}

#[test]
fn the_cua_gate_registers_only_on_linux_and_mac_with_both_switches_and_the_hub() {
    let hub = Some(PathBuf::from("/opt/grokhub/grokhub-hub"));
    assert!(!sync_cua(false, true, hub.clone()), "desktop control off");
    assert!(!sync_cua(true, false, hub.clone()), "cuaDriver off");
    assert!(!sync_cua(true, true, None), "no hub binary");
    assert_eq!(
        sync_cua(true, true, hub),
        matches!(
            (std::env::consts::OS, std::env::consts::ARCH),
            ("linux" | "macos", "x86_64" | "aarch64")
        )
    );
    assert!(!sync_cua(true, true, None));
}

/// One span of episode `id` on chat "chat", with the claim the kernel gives a
/// step (`episode step N`).
fn span(dir: &Path, id: &str, n: u32, tool: &str, decision: &str, result: &str) {
    let mut span = hx::Span::soft_allow(
        "chat",
        tool,
        r#"{"x":900,"y":40}"#,
        result,
        &format!("episode step {n}"),
        hx::AccessMode::Supervised,
        "native",
    );
    span.decision = decision.into();
    hx::append_span(dir, &span.in_episode(id).on_path("E")).expect("span");
}

fn decisions(p: &Panel) -> Vec<(u32, &str, &str)> {
    p.steps
        .iter()
        .map(|s| (s.n, s.decision.as_str(), s.result.as_str()))
        .collect()
}

#[test]
fn write_end_leaves_an_old_builds_answered_card_on_disk() {
    let d = dir("write-end-answered");
    let mine = old_card(&d, "ep-1", 3, "send");
    old_answer(&d, &mine);
    write_end(&d, "chat", "ep-1", "halt");
    assert_eq!(
        park_files(&d),
        vec![
            "epk-ep-1-3.answer".to_string(),
            "epk-ep-1-3.json".to_string()
        ]
    );
    let denied = hx::read_spans(&d, "chat")
        .expect("spans")
        .into_iter()
        .filter(|s| s.decision == "deny")
        .count();
    assert_eq!(denied, 0);
}

#[test]
fn an_old_park_row_is_not_a_step_and_an_approve_settles_nothing() {
    let d = dir("park-row");
    span(&d, "ep-1", 1, "click", "allow", "click ok");
    span(
        &d,
        "ep-1",
        2,
        "click",
        "park",
        "parked: waiting for your approval",
    );
    let card = old_card(&d, "ep-1", 2, "send");
    old_answer(&d, &card);
    span(&d, "ep-1", 2, "click", "approve", "click ok");
    let p = panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    assert_eq!(decisions(&p), vec![(1, "allow", "click ok")]);
    assert_eq!(p.parks, Vec::new());
    assert_eq!(p.header, "Desktop session · 1 step · 0 min");
}

#[test]
fn every_deny_row_reads_as_written() {
    let d = dir("park-row-deny");
    span(
        &d,
        "ep-1",
        1,
        "click",
        "deny",
        "a desktop task can't ask for a merge",
    );
    span(&d, "ep-1", 2, "click", "deny", "denied");
    let p = panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    assert_eq!(
        decisions(&p),
        vec![
            (1, "deny", "a desktop task can't ask for a merge"),
            (2, "deny", "denied"),
        ]
    );
}

#[test]
fn a_torn_span_line_does_not_blank_the_step_list() {
    let d = dir("torn");
    step(&d, "chat", "ep-1", "click", "allow", "click ok");
    let path = hx::span_path(&d, "chat");
    let mut text = std::fs::read_to_string(&path).expect("span file");
    text.push_str("{\"tool\":\"click\",\"decis\n");
    std::fs::write(&path, text).expect("torn line");
    step(&d, "chat", "ep-1", "type", "allow", "type ok");
    let p = panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    let tools: Vec<&str> = p.steps.iter().map(|s| s.tool.as_str()).collect();
    assert_eq!(tools, vec!["click", "type"]);
}

#[test]
fn a_second_read_parses_only_the_lines_appended_since() {
    let d = dir("cursor");
    step(&d, "chat", "ep-1", "click", "allow", "first");
    step(&d, "chat", "ep-1", "click", "allow", "second");
    let mut cursor = Cursor::default();
    let first = cursor.panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    assert_eq!(first.steps.len(), 2);
    // What was read is scribbled over in place (same length), and one step is
    // appended. A reader that goes back to the start loses the first two.
    let path = hx::span_path(&d, "chat");
    let before = std::fs::read(&path).expect("span file");
    let mut scribbled: Vec<u8> = before
        .iter()
        .map(|b| if *b == b'\n' { b'\n' } else { b'#' })
        .collect();
    std::fs::write(&path, &scribbled).expect("scribble");
    step(&d, "chat", "ep-1", "type", "allow", "third");
    scribbled = std::fs::read(&path).expect("span file");
    assert!(scribbled.len() > before.len());
    let second = cursor.panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    let results: Vec<&str> = second.steps.iter().map(|s| s.result.as_str()).collect();
    assert_eq!(results, vec!["first", "second", "third"]);
    assert_eq!(second.header, "Desktop session · 3 steps · 0 min");
    // A half-written last line waits for its newline; it is not skipped for good.
    let whole = std::fs::read_to_string(&path).expect("span file");
    step(&d, "chat", "ep-1", "key", "allow", "fourth");
    let full = std::fs::read_to_string(&path).expect("span file");
    let cut = whole.len() + (full.len() - whole.len()) / 2;
    std::fs::write(&path, &full[..cut]).expect("half a line");
    assert_eq!(
        cursor
            .panel(&d, "chat", "ep-1", 0, 0, None, false, false)
            .steps
            .len(),
        3
    );
    std::fs::write(&path, &full).expect("the whole line");
    let third = cursor.panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    assert_eq!(third.steps.len(), 4);
    assert_eq!(third.steps[3].result, "fourth");
    // Another episode starts the read over.
    step(&d, "chat", "ep-2", "click", "allow", "other");
    let other = cursor.panel(&d, "chat", "ep-2", 0, 0, None, false, false);
    assert_eq!(other.steps.len(), 1);
}

#[test]
fn the_watcher_sends_a_picture_once_and_then_says_it_is_the_same() {
    let d = dir("watch-frame");
    let open = Open {
        id: "ep-1".into(),
        started_ms: nyx_core::now_ms(),
        turn: 1,
        paused: false,
        cua: false,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let shot: Arc<Mutex<Option<String>>> =
        Arc::new(Mutex::new(Some("data:image/png;base64,ONE".into())));
    let seen: Arc<Mutex<Vec<Panel>>> = Arc::default();
    let handle = {
        let (stop, shot, seen, d, open) = (
            stop.clone(),
            shot.clone(),
            seen.clone(),
            d.clone(),
            open.clone(),
        );
        std::thread::spawn(move || {
            watch(
                &stop,
                &d,
                "chat",
                &|| Some(open.clone()),
                &|| shot.lock().unwrap().clone(),
                &mut |p| seen.lock().unwrap().push(p.clone()),
            )
        })
    };
    let wait_for = |want: usize| {
        for _ in 0..100 {
            if seen.lock().unwrap().len() >= want {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("watcher emitted {} panels", seen.lock().unwrap().len());
    };
    wait_for(1);
    step(&d, "chat", "ep-1", "click", "allow", "click ok");
    wait_for(2);
    *shot.lock().unwrap() = Some("data:image/png;base64,TWO".into());
    wait_for(3);
    *shot.lock().unwrap() = None;
    wait_for(4);
    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
    let got = seen.lock().unwrap().clone();
    let frames: Vec<(usize, Option<&str>, bool)> = got
        .iter()
        .map(|p| (p.steps.len(), p.frame.as_deref(), p.frame_same))
        .collect();
    assert_eq!(
        frames,
        vec![
            (0, Some("data:image/png;base64,ONE"), false),
            (1, None, true),
            (1, Some("data:image/png;base64,TWO"), false),
            (1, None, false),
        ]
    );
}

struct Acts(Arc<Mutex<Vec<String>>>);

impl DesktopOps for Acts {
    fn halted(&self) -> bool {
        false
    }
    fn locked(&self) -> bool {
        false
    }
    fn call(&self, name: &str, _args: &serde_json::Value) -> ToolOutput {
        self.0.lock().unwrap().push(name.to_string());
        ToolOutput::ok(format!("{name} ok"))
    }
    fn hint(&self, name: &str, _args: &serde_json::Value) -> serde_json::Value {
        self.0.lock().unwrap().push(format!("hint {name}"));
        serde_json::json!({})
    }
}

#[test]
fn the_tap_refuses_input_once_the_switch_is_off() {
    let ran: Arc<Mutex<Vec<String>>> = Arc::default();
    let on = Arc::new(AtomicBool::new(true));
    let desk = Switched {
        inner: Box::new(Acts(ran.clone())),
        on: on.clone(),
    };
    assert_eq!(
        desk.call("click", &serde_json::json!({"x": 1, "y": 2}))
            .text,
        "click ok"
    );
    on.store(false, Ordering::SeqCst);
    for tool in ["click", "type", "key", "screenshot"] {
        let out = desk.call(tool, &serde_json::json!({}));
        assert!(out.failed, "{tool}");
        assert_eq!(
            out.text,
            "Desktop control is off. Turn on Settings → Let Nyx Agent control the desktop.",
            "{tool}"
        );
    }
    // Nothing is read off the screen for a step that can't run either.
    assert_eq!(
        desk.hint("click", &serde_json::json!({"x": 1, "y": 2})),
        serde_json::json!({"x": 1, "y": 2})
    );
    assert_eq!(*ran.lock().unwrap(), vec!["click".to_string()]);
    on.store(true, Ordering::SeqCst);
    assert_eq!(
        desk.call("type", &serde_json::json!({"text": "a"})).text,
        "type ok"
    );
}

struct StaleDesk;

impl DesktopOps for StaleDesk {
    fn halted(&self) -> bool {
        false
    }
    fn locked(&self) -> bool {
        false
    }
    fn call(&self, name: &str, _args: &serde_json::Value) -> ToolOutput {
        if name == "click" {
            ToolOutput::err(
                "Not run: the screen changed since screenshot o1 (focused window). Take a new screenshot and choose again.",
            )
        } else {
            ToolOutput::ok("ok")
        }
    }
    fn hint(&self, _name: &str, args: &serde_json::Value) -> serde_json::Value {
        args.clone()
    }
}

#[test]
fn a_stale_click_refusal_surfaces_to_the_worker() {
    let desk = Switched {
        inner: Box::new(StaleDesk),
        on: Arc::new(AtomicBool::new(true)),
    };
    let out = desk.call("click", &serde_json::json!({"x": 1, "y": 2}));
    assert!(out.failed);
    assert_eq!(
        out.text,
        "Not run: the screen changed since screenshot o1 (focused window). Take a new screenshot and choose again."
    );
}

#[test]
fn the_hub_is_found_next_to_the_app_or_in_the_package_lib_dir() {
    let me = Path::new("/usr/bin/nyx-agent");
    assert_eq!(
        hub_candidates(me, false),
        vec![
            PathBuf::from("/usr/bin/nyx-hub"),
            PathBuf::from("/usr/bin/../lib/nyx-agent/nyx-hub"),
            PathBuf::from("/usr/bin/grokhub-hub"),
            PathBuf::from("/usr/bin/../lib/loadout/grokhub-hub"),
        ]
    );
    assert_eq!(
        hub_candidates(Path::new("C:/Apps/Nyx Agent/nyx-agent.exe"), true),
        vec![
            PathBuf::from("C:/Apps/Nyx Agent/nyx-hub.exe"),
            PathBuf::from("C:/Apps/Nyx Agent/grokhub-hub.exe"),
        ]
    );
    assert!(hub_candidates(Path::new("/"), false).is_empty());
}

#[test]
fn the_askpass_server_starts_only_with_a_hub_path_on_linux() {
    assert!(!start_askpass(None), "no grokhub-hub, no askpass server");
    if !cfg!(target_os = "linux") {
        assert!(!start_askpass(Some(PathBuf::from(
            "/opt/loadout/grokhub-hub"
        ))));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn with_the_hub_there_the_askpass_server_starts_and_shell_commands_get_its_helper() {
    let d = dir("askpass");
    let _cfg = nyx_agent::perm::ConfigGuard::set(&d);
    let hub = d.join("grokhub-hub");
    std::fs::write(&hub, "").expect("hub");
    assert!(start_askpass(Some(hub.clone())));
    let env = nyx_agent::sudo_pass::shell_env();
    assert_eq!(env[0].0, "SUDO_ASKPASS");
    let script = PathBuf::from(&env[0].1);
    let helper_dir = script.parent().expect("helper dir");
    assert_eq!(
        std::fs::read_to_string(&script).expect("script"),
        format!(
            "#!/bin/sh\nexec '{}' --askpass '{}' \"$@\"\n",
            hub.display(),
            helper_dir.join("s").display()
        ),
        "the helper sudo runs is the bundled grokhub-hub"
    );
    let _ = std::fs::remove_dir_all(helper_dir);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_shell_starts_askpass_with_the_bundled_hub_and_registers_cua_with_it() {
    let lib = include_str!("lib.rs");
    let setup = lib
        .split("episode::start_askpass(episode::hub_exe());")
        .count();
    assert_eq!(setup, 2, "setup starts the askpass server exactly once");
    let episode = include_str!("episode.rs");
    assert!(
        episode.contains("nyx_agent::sudo_pass::install(exe)"),
        "the askpass helper is the bundled grokhub-hub path"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn cua_on_shows_the_hub_with_mcp_cua_and_either_switch_off_removes_it() {
    let hub = PathBuf::from("/opt/loadout/grokhub-hub");
    assert!(sync_cua(true, true, Some(hub)));
    let row = nyx_agent::mcp::doctor()
        .into_iter()
        .find(|r| r.name == nyx_core::CUA_MCP_SERVER)
        .expect("the Cua gate row");
    assert_eq!(row.detail, "/opt/loadout/grokhub-hub --mcp-cua");
    assert!(!sync_cua(
        false,
        true,
        Some(PathBuf::from("/opt/loadout/grokhub-hub"))
    ));
    assert!(!sync_cua(
        true,
        false,
        Some(PathBuf::from("/opt/loadout/grokhub-hub"))
    ));
    assert!(nyx_agent::mcp::doctor()
        .into_iter()
        .all(|r| r.name != nyx_core::CUA_MCP_SERVER));
}

#[test]
fn the_linux_bundles_list_nyx_hub_beside_the_fps_probe() {
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
    for kind in ["deb", "appimage"] {
        let files = &conf["bundle"]["linux"][kind]["files"];
        assert_eq!(
            files["/usr/lib/nyx-agent/nyx-hub"], "../target/hub/release/nyx-hub",
            "{kind} bundle"
        );
        assert_eq!(
            files["/usr/lib/nyx-agent/fps-probe"],
            "../target/fps-probe/release/nyx-agent-fps-probe",
            "{kind} bundle"
        );
    }
    let script = include_str!("../../scripts/shell-fps-probe.mjs");
    assert!(script.contains("[\"nyx-hub\", \"hub\"]"));
}

/// Two steps share a tool and redacted args (typed text is kept as its
/// length): each keeps its own row, and a refusal of one leaves the other.
#[test]
fn two_steps_with_the_same_tool_and_args_each_keep_their_own_row() {
    let d = dir("park-row-other-deny");
    span(&d, "ep-1", 1, "type", "allow", "type ok");
    span(&d, "ep-1", 2, "type", "deny", "You said no to type.");
    let p = panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    assert_eq!(
        decisions(&p),
        vec![(1, "allow", "type ok"), (2, "deny", "You said no to type.")]
    );
    assert_eq!(p.parks.len(), 0, "no card waits");
}

/// A step's result reads on one line, cut at the row's cap: the page has no
/// card that shows a whole action any more.
#[test]
fn a_step_result_reads_on_one_line_cut_at_the_rows_cap() {
    let d = dir("card-whole");
    let long = format!("echo {}", "a".repeat(395));
    assert_eq!(long.chars().count(), 400);
    span(
        &d,
        "ep-1",
        1,
        "type",
        "allow",
        &format!("cd /tmp\nls\n{long}"),
    );
    let p = panel(&d, "chat", "ep-1", 0, 0, None, false, false);
    let want = format!("cd /tmp ls echo {}", "a".repeat(104));
    assert_eq!(want.chars().count(), 120);
    assert_eq!(p.steps[0].result, want);
}

/// A session the engine ended is over, whatever the shell last knew of it:
/// a Pause followed by the reply's own Stop must not leave a "Paused" panel
/// with Stop and Halt buttons.
#[test]
fn an_ended_episode_never_reads_paused() {
    let d = dir("ended-not-paused");
    step(&d, "chat", "ep-1", "click", "allow", "click ok");
    step(&d, "chat", "ep-1", ep::EPISODE_TOOL, "end", "stop");
    let p = panel(&d, "chat", "ep-1", 0, 0, None, true, false);
    assert_eq!(
        (p.state.as_str(), p.ended.as_deref()),
        ("ended", Some("stop"))
    );
}

#[cfg(unix)]
#[test]
fn node_hands_its_arguments_to_the_hub_and_returns_its_exit_code() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = dir("node");
    let hub = dir.join("nyx-hub");
    let script = "#!/bin/sh\nprintf '%s|' \"$NYX_NODE_PROGRAM\" \"$@\" > \"$0.args\"\nexit 7\n";
    std::fs::write(&hub, script).expect("stub hub");
    std::fs::set_permissions(&hub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let args = ["pair", "192.168.1.20", "ABC-123"].map(String::from);
    assert_eq!(run_node(Some(hub), "nyx-agent", &args), Ok(7));
    assert_eq!(
        std::fs::read_to_string(dir.join("nyx-hub.args")).expect("args"),
        "nyx-agent|node|pair|192.168.1.20|ABC-123|"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn node_without_a_hub_says_what_is_missing() {
    assert_eq!(
        run_node(None, "nyx-agent", &["status".to_string()]),
        Err("nyx-agent node needs nyx-hub, which is missing from this install. Reinstall the app.".to_string())
    );
}
