use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use super::super::local::{ChatMessage, LocalRuntime};
use super::super::local_autoconfig::{KvType, Placement};
use super::super::local_flags::{RunFlags, Slots};
use super::super::local_http::HttpLocalRuntime;
use super::*;

const SYSTEM: &str = "You are the assistant on this computer. Use the tools you have.";

fn args(slots: u32) -> LaunchArgs {
    LaunchArgs {
        backend: nyx_core::local_profile::Backend::Vulkan,
        fit: false,
        placement: Placement::Gpu,
        ngl: 49,
        all_layers: 49,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: 16_384,
        kv: KvType::Q8,
        threads: 8,
        cpu_threads: 8,
        threads_batch: None,
        flash_attn: true,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: None,
        cpu_only: false,
        run: RunFlags {
            slots: Slots {
                parallel: Some(slots),
                kv_unified: Some(slots > 1),
                keep_idle: slots > 1,
                match_chat: true,
                ..Default::default()
            },
            ..Default::default()
        },
        projector: None,
        batch: None,
    }
}

/// One request the fake engine answered.
#[derive(Debug, Clone, PartialEq)]
enum Did {
    /// (slot, prompt bytes found in the slot)
    Chat(u64, usize),
    Save(String),
    Restore(String, bool),
}

/// A `llama-server` that keeps each slot's text, reuses the longest common
/// start of the next prompt, and writes and reads real slot files.
struct Engine {
    base: String,
    did: Arc<Mutex<Vec<Did>>>,
    /// Slot call bodies, whole.
    calls: Arc<Mutex<Vec<Value>>>,
}

impl Engine {
    fn start(dir: &Path, slots: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let did: Arc<Mutex<Vec<Did>>> = Arc::default();
        let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
        let (dir, log, seen) = (dir.to_path_buf(), did.clone(), calls.clone());
        std::thread::spawn(move || {
            let mut held = vec![String::new(); slots];
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let request =
                    super::super::local_sidecar::fake_server::read_http_request(&mut conn).unwrap();
                let (head, body) = request.split_once("\r\n\r\n").unwrap_or((&request, ""));
                let body: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let path = head.split(' ').nth(1).unwrap_or("");
                if let Some(action) = path.strip_prefix("/slots/0?action=") {
                    seen.lock().unwrap().push(body.clone());
                    let name = body["filename"].as_str().unwrap().to_string();
                    let file = dir.join(&name);
                    if action == "save" {
                        std::fs::write(&file, &held[0]).unwrap();
                        log.lock().unwrap().push(Did::Save(name));
                        answer(&mut conn, 200, json!({"n_saved": held[0].len()}));
                    } else {
                        let text = std::fs::read_to_string(&file).ok();
                        let ok = text.as_ref().is_some_and(|t| t != "corrupt");
                        log.lock().unwrap().push(Did::Restore(name, ok));
                        if ok {
                            held[0] = text.unwrap();
                            answer(&mut conn, 200, json!({"n_restored": held[0].len()}));
                        } else {
                            answer(&mut conn, 400, json!({"error": "invalid slot save file"}));
                        }
                    }
                    continue;
                }
                let prompt: String = body["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|m| format!("<{}>{}", m["role"], m["content"]))
                    .collect();
                let slot = body["id_slot"].as_u64().unwrap_or(0);
                let held = &mut held[slot as usize];
                let hit = held
                    .bytes()
                    .zip(prompt.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                log.lock().unwrap().push(Did::Chat(slot, hit));
                *held = prompt;
                answer(
                    &mut conn,
                    200,
                    json!({"choices": [{"message": {"content": "{\"d\": 0.5}"}}]}),
                );
            }
        });
        Self { base, did, calls }
    }

    /// What it did since the last call.
    fn took(&self) -> Vec<Did> {
        std::mem::take(&mut self.did.lock().unwrap())
    }
}

fn answer(conn: &mut TcpStream, status: u16, body: Value) {
    let body = body.to_string();
    write!(
        conn,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

/// A model file, an engine file and the snapshot folder.
struct Disk(tempfile::TempDir);

impl Disk {
    fn new() -> Self {
        // `cargo test` runs these in one process.
        NO_RESTORE.lock().unwrap().clear();
        forget();
        let d = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir(d.kv()).unwrap();
        d.model("chat template one");
        std::fs::write(d.0.path().join("engine"), b"engine one").unwrap();
        d
    }

    fn kv(&self) -> PathBuf {
        self.0.path().join("kv")
    }

    fn model_path(&self) -> PathBuf {
        self.0.path().join("m.gguf")
    }

    /// (Re)write the model with this chat template, keeping its size and time.
    fn model(&self, template: &str) {
        let mut raw = b"GGUF".to_vec();
        raw.extend(3u32.to_le_bytes());
        raw.extend(0u64.to_le_bytes());
        raw.extend(2u64.to_le_bytes());
        for (k, v) in [
            ("general.architecture", "llama"),
            ("tokenizer.chat_template", template),
        ] {
            raw.extend((k.len() as u64).to_le_bytes());
            raw.extend(k.as_bytes());
            raw.extend(8u32.to_le_bytes());
            raw.extend((v.len() as u64).to_le_bytes());
            raw.extend(v.as_bytes());
        }
        std::fs::write(self.model_path(), raw).unwrap();
        self.model_time(1_000);
    }

    fn model_time(&self, secs: u64) {
        std::fs::File::options()
            .write(true)
            .open(self.model_path())
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.kv())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// A fresh engine process with this launch, as after an app restart.
    fn load(&self, launch: LaunchArgs) -> (Engine, HttpLocalRuntime) {
        let slots = launch.run.seqs();
        let engine = Engine::start(&self.kv(), slots as usize);
        let token = engine.base.clone();
        register(
            Server {
                base_url: engine.base.clone(),
                token: token.clone(),
                binary: self.0.path().join("engine"),
                model: self.model_path(),
                launch,
                routed: false,
            },
            Some(self.kv()),
        );
        let rt = HttpLocalRuntime::new(&engine.base, &token).with_slots(
            slots,
            slots > 1,
            Arc::default(),
        );
        (engine, rt)
    }
}

fn say(rt: &HttpLocalRuntime, system: &str, user: &str) {
    let messages = [("system", system), ("user", user)].map(|(role, content)| ChatMessage {
        role: role.into(),
        content: content.into(),
    });
    rt.chat_stream(&messages, &mut |_| {}).unwrap();
}

/// The one chat in `did`: (slot, whether it reused the whole system prompt).
fn chat(did: &[Did]) -> (u64, bool) {
    let chats: Vec<_> = did
        .iter()
        .filter_map(|d| match d {
            Did::Chat(slot, hit) => Some((*slot, *hit >= SYSTEM.len())),
            _ => None,
        })
        .collect();
    assert_eq!(chats.len(), 1, "{did:?}");
    chats[0]
}

/// Chat once on `launch`, then close it, leaving one snapshot.
fn first_run(disk: &Disk, launch: LaunchArgs) {
    let (engine, rt) = disk.load(launch);
    assert!(!restore_newest(&engine.base), "nothing saved yet");
    say(&rt, SYSTEM, "first question");
    assert_eq!(chat(&engine.took()), (0, false), "a cold read");
    save_at_exit(&engine.base);
    assert_eq!(disk.files().len(), 1);
    assert!(disk.files()[0].ends_with(".kv"), "{:?}", disk.files());
}

#[test]
fn a_restart_reuses_the_last_runs_cache() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    let (engine, rt) = disk.load(args(2));
    assert!(restore_newest(&engine.base));
    say(&rt, SYSTEM, "a new chat after the restart");
    assert_eq!(chat(&engine.took()), (0, true));
}

#[test]
fn a_new_model_template_or_engine_drops_the_snapshot() {
    type Change = fn(&Disk);
    let change: [(&str, Change); 3] = [
        ("model", |d| d.model_time(2_000)),
        // Same size and time, so only the template tells them apart.
        ("template", |d| d.model("chat template two")),
        ("engine", |d| {
            std::fs::write(d.0.path().join("engine"), b"engine three").unwrap();
        }),
    ];
    for (what, change) in change {
        let disk = Disk::new();
        first_run(&disk, args(2));
        change(&disk);
        let (engine, rt) = disk.load(args(2));
        assert!(!restore_newest(&engine.base), "{what}");
        assert_eq!(disk.files(), Vec::<String>::new(), "{what}");
        say(&rt, SYSTEM, "hello");
        assert_eq!(engine.took(), [Did::Chat(0, 0)], "{what}");
    }
}

#[test]
fn other_cache_flags_do_not_match_and_their_own_still_do() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    let changed = [
        LaunchArgs {
            ctx: 8_192,
            ..args(2)
        },
        LaunchArgs {
            kv: KvType::Q4,
            ..args(2)
        },
        LaunchArgs {
            flash_attn: false,
            ..args(2)
        },
        args(1),
    ];
    for launch in changed {
        let (engine, _rt) = disk.load(launch.clone());
        assert!(!restore_newest(&engine.base), "{launch:?}");
        assert_eq!(engine.took(), [], "{launch:?}");
    }
    // Where the layers run does not change what the cache holds.
    let (engine, _rt) = disk.load(LaunchArgs { ngl: 20, ..args(2) });
    assert!(restore_newest(&engine.base));
}

#[test]
fn a_second_tab_reads_only_its_own_message() {
    let disk = Disk::new();
    let (engine, rt) = disk.load(args(2));
    say(&rt, SYSTEM, "tab one");
    engine.took();
    rt.difficulty("a background question").unwrap();
    assert_eq!(chat(&engine.took()).0, 1, "away from the chat's slot");
    say(&rt, SYSTEM, "tab two");
    assert_eq!(chat(&engine.took()), (0, true));
}

#[test]
fn the_prefix_is_the_system_prompt_and_the_tools() {
    let key = |system: &str, user: &str, tools: Value| {
        prefix_key(
            &json!([{"role": "system", "content": system}, {"role": "user", "content": user}]),
            &tools,
        )
    };
    let read = json!([{"name": "read_file"}]);
    let base = key(SYSTEM, "tab one", read.clone());
    assert_eq!(base, key(SYSTEM, "tab two", read.clone()));
    assert_ne!(base, key("Be brief.", "tab one", read));
    assert_ne!(base, key(SYSTEM, "tab one", json!([{"name": "shell"}])));
    assert_eq!(key(SYSTEM, "", json!([])), key(SYSTEM, "", Value::Null));
}

#[test]
fn two_chats_at_once_do_not_wait_for_one_slot() {
    let disk = Disk::new();
    let (engine, _rt) = disk.load(args(2));
    let one = begin_chat(&engine.base, "p", &|| false);
    assert_eq!(one.id(), Some(0));
    assert_eq!(begin_chat(&engine.base, "p", &|| false).id(), None);
    drop(one);
    assert_eq!(begin_chat(&engine.base, "p", &|| false).id(), Some(0));
    assert_eq!(begin_chat("another server", "p", &|| false).id(), None);
}

#[test]
fn the_first_chat_restores_its_own_prefix_over_the_newest() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    let mine = disk.files()[0].clone();
    let (engine, rt) = disk.load(args(2));
    say(&rt, "Another system prompt, newer than the first.", "hi");
    save(&engine.base);
    assert_eq!(disk.files().len(), 2);

    let (engine, rt) = disk.load(args(2));
    assert!(restore_newest(&engine.base));
    say(&rt, SYSTEM, "back to the first");
    let did = engine.took();
    assert_eq!(did[1], Did::Restore(mine, true), "{did:?}");
    assert_eq!(chat(&did), (0, true));
}

#[test]
fn a_restore_never_lands_on_a_chat_that_started() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    let (engine, rt) = disk.load(args(2));
    say(&rt, SYSTEM, "faster than the load's restore");
    engine.took();
    assert!(restore_newest(&engine.base), "slot 0 is in use");
    assert_eq!(engine.took(), []);
}

#[test]
fn one_slot_saves_the_chat_before_a_background_call_takes_it() {
    let disk = Disk::new();
    let (engine, rt) = disk.load(args(1));
    say(&rt, SYSTEM, "the chat");
    rt.difficulty("a background question").unwrap();
    let did = engine.took();
    assert!(matches!(did[1], Did::Save(_)), "{did:?}");
    // What is in the slot now is not the chat, so an exit keeps the save.
    save_at_exit(&engine.base);
    assert_eq!(engine.took(), []);
    let kept = std::fs::read_to_string(disk.kv().join(&disk.files()[0])).unwrap();
    assert!(kept.contains("the chat"), "{kept}");
    // A call on a deadline never waits for a save.
    say(&rt, "Another system prompt.", "hi");
    engine.took();
    assert_eq!(side_slot(&engine.base, true), None);
    assert_eq!(engine.took(), []);
}

#[test]
fn an_exit_a_deadline_and_a_stop_do_not_wait_for_a_slot_call() {
    let disk = Disk::new();
    let (engine, rt) = disk.load(args(1));
    say(&rt, SYSTEM, "the chat");
    engine.took();
    let _busy = live();
    save_at_exit(&engine.base);
    assert_eq!(side_slot(&engine.base, true), None);
    assert_eq!(begin_chat(&engine.base, "p", &|| true).id(), None);
    assert_eq!(engine.took(), []);
}

/// A server that takes a request and never answers. It counts slot calls
/// only: other programs on this computer probe open ports too.
fn silent(disk: &Disk, routed: bool) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
    let seen = asked.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let seen = seen.clone();
            std::thread::spawn(move || {
                let request =
                    super::super::local_sidecar::fake_server::read_http_request(&mut conn)
                        .unwrap_or_default();
                if request.starts_with("POST /slots/0") {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    // Hold the socket open until the caller gives up.
                    conn.set_read_timeout(None).ok();
                    let _ = std::io::copy(&mut conn, &mut std::io::sink());
                }
            });
        }
    });
    register(
        Server {
            base_url: base.clone(),
            token: base.clone(),
            binary: disk.0.path().join("engine"),
            model: disk.model_path(),
            launch: args(2),
            routed,
        },
        Some(disk.kv()),
    );
    (base, asked)
}

#[test]
fn a_router_that_stalls_holds_up_the_exit_no_longer_than_any_server() {
    let disk = Disk::new();
    let (base, asked) = silent(&disk, true);
    // A port scanner on this computer is not a slot call.
    let mut probe = TcpStream::connect(base.trim_start_matches("http://")).unwrap();
    probe
        .write_all(b"HEAD / HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    drop(begin_chat(&base, "p", &|| false));
    let started = std::time::Instant::now();
    save_at_exit(&base);
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(8), "{took:?}");
}

#[test]
fn stop_ends_the_first_chats_restore_and_keeps_the_file() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    let files = disk.files();
    let prefix = files[0]
        .trim_end_matches(".kv")
        .rsplit('-')
        .next()
        .unwrap()
        .to_string();
    let (base, asked) = silent(&disk, false);
    let pressed = move || asked.load(std::sync::atomic::Ordering::SeqCst) > 0;
    let stop = nyx_core::http::StopSwitch::new(pressed.clone());
    let started = std::time::Instant::now();
    let chat = nyx_core::http::with_stop(&stop, || begin_chat(&base, &prefix, &pressed));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(chat.id(), None);
    assert_eq!(disk.files(), files);
}

#[test]
fn a_save_cut_off_halfway_leaves_the_last_good_one() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    let good = disk.files()[0].clone();
    let part = good.replace(".kv", ".part");
    std::fs::write(disk.kv().join(&part), "corrupt").unwrap();
    let (engine, _rt) = disk.load(args(2));
    assert!(restore_newest(&engine.base));
    assert_eq!(disk.files(), [good]);
}

#[test]
fn a_file_the_engine_refuses_is_deleted() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    std::fs::write(disk.kv().join(&disk.files()[0]), "corrupt").unwrap();
    let (engine, _rt) = disk.load(args(2));
    assert!(!restore_newest(&engine.base));
    assert_eq!(disk.files(), Vec::<String>::new());
}

#[test]
fn a_router_is_told_which_model_the_slot_belongs_to() {
    let disk = Disk::new();
    let (engine, rt) = disk.load(args(2));
    live().as_mut().unwrap().server.routed = true;
    say(&rt, SYSTEM, "hi");
    save(&engine.base);
    assert_eq!(engine.calls.lock().unwrap()[0]["model"], "chat");
}

#[test]
fn a_restore_the_reply_used_nothing_from_is_dropped_and_not_tried_again() {
    assert!(missed(2_000, 0));
    assert!(!missed(400, 1_600));
    assert!(!missed(0, 0), "nothing read, nothing to judge");
    let disk = Disk::new();
    first_run(&disk, args(2));
    let (engine, _rt) = disk.load(args(2));
    assert!(restore_newest(&engine.base));
    assert!(judge_restore(2_000, 0));
    assert_eq!(disk.files(), Vec::<String>::new());
    assert!(!judge_restore(2_000, 0), "judged once");
    assert!(NO_RESTORE.lock().unwrap().contains("m.gguf"));
}

#[test]
fn a_new_load_clears_a_pending_restore_so_another_model_cannot_evict_it() {
    let disk = Disk::new();
    first_run(&disk, args(2));
    let kept = disk.files();
    let (engine, _rt) = disk.load(args(2));
    assert!(restore_newest(&engine.base));
    let _next = disk.load(args(1));
    assert!(!judge_restore(2_000, 0));
    assert_eq!(disk.files(), kept);
    assert!(NO_RESTORE.lock().unwrap().is_empty());
}

#[test]
fn the_folder_keeps_the_newest_snapshots_under_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for (i, name) in ["old.kv", "mid.kv", "new.kv"].iter().enumerate() {
        let p = dir.join(name);
        std::fs::write(&p, vec![0u8; 10]).unwrap();
        let t = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 + i as u64);
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }
    std::fs::write(dir.join("notes.txt"), vec![0u8; 50]).unwrap();
    prune(dir, 20);
    assert!(!dir.join("old.kv").exists());
    assert!(dir.join("mid.kv").exists() && dir.join("new.kv").exists());
    assert!(dir.join("notes.txt").exists(), "only snapshots are trimmed");
}
