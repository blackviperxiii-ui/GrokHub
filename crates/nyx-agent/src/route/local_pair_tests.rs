use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::route::live::HelperScope;
use crate::route::local::{self, ForceOn};

const BIG: &str = "/models/big-model.gguf";
const SMALL: &str = "local:small-worker";

/// The pair tests share the turn table, so they run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Who is decoding now, across both fakes.
#[derive(Default)]
struct Decoding {
    orchestrator: AtomicI32,
    worker: AtomicI32,
    overlapped: AtomicBool,
}

struct FakeRt {
    name: &'static str,
    role: Role,
    log: Arc<Mutex<Vec<&'static str>>>,
    decoding: Arc<Decoding>,
    takes: Duration,
}

impl FakeRt {
    fn new(
        name: &'static str,
        role: Role,
        log: &Arc<Mutex<Vec<&'static str>>>,
        decoding: &Arc<Decoding>,
        takes: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            name,
            role,
            log: log.clone(),
            decoding: decoding.clone(),
            takes,
        })
    }

    fn decode(&self) -> String {
        let (mine, other) = match self.role {
            Role::Orchestrator => (&self.decoding.orchestrator, &self.decoding.worker),
            Role::Worker => (&self.decoding.worker, &self.decoding.orchestrator),
        };
        mine.fetch_add(1, Ordering::SeqCst);
        if other.load(Ordering::SeqCst) > 0 {
            self.decoding.overlapped.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(self.takes);
        if other.load(Ordering::SeqCst) > 0 {
            self.decoding.overlapped.store(true, Ordering::SeqCst);
        }
        mine.fetch_sub(1, Ordering::SeqCst);
        self.log.lock().unwrap().push(self.name);
        self.name.to_string()
    }
}

impl LocalRuntime for FakeRt {
    fn classify(&self, _: &str, _: &[&str]) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({ "label": self.decode() }))
    }

    fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({ "summary": self.decode() }))
    }

    fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({ "d": 0.5 }))
    }

    fn chat_stream(
        &self,
        _: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let out = self.decode();
        on_delta(&out);
        Ok(out)
    }
}

/// The worker the fake host starts: its room goes back when it drops.
struct FakeWorker {
    rt: Arc<FakeRt>,
    _room: Room,
}

impl LocalRuntime for FakeWorker {
    fn classify(&self, text: &str, labels: &[&str]) -> Result<serde_json::Value, String> {
        self.rt.classify(text, labels)
    }

    fn summarize(&self, text: &str, max_words: u32) -> Result<serde_json::Value, String> {
        self.rt.summarize(text, max_words)
    }

    fn difficulty(&self, text: &str) -> Result<serde_json::Value, String> {
        self.rt.difficulty(text)
    }

    fn chat_stream(
        &self,
        messages: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.rt.chat_stream(messages, on_delta)
    }
}

struct Freed(Arc<AtomicUsize>);

impl Drop for Freed {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct FakeHost {
    loaded: Mutex<Option<String>>,
    holds_back: Mutex<Option<&'static str>>,
    need: Option<Mem>,
    free: Mutex<Option<Mem>>,
    start_fails: bool,
    starts: AtomicUsize,
    freed: Arc<AtomicUsize>,
    worker: Arc<FakeRt>,
}

impl FakeHost {
    fn new(worker: Arc<FakeRt>) -> Arc<Self> {
        Arc::new(Self {
            loaded: Mutex::new(Some(BIG.to_string())),
            holds_back: Mutex::new(None),
            need: Some(Mem {
                ram_mb: 0,
                vram_mb: 3_000,
            }),
            free: Mutex::new(Some(Mem {
                ram_mb: 16_000,
                vram_mb: 9_000,
            })),
            start_fails: false,
            starts: AtomicUsize::new(0),
            freed: Arc::new(AtomicUsize::new(0)),
            worker,
        })
    }

    fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    fn freed(&self) -> usize {
        self.freed.load(Ordering::SeqCst)
    }
}

impl Host for FakeHost {
    fn loaded(&self) -> Option<String> {
        self.loaded.lock().unwrap().clone()
    }

    fn same(&self, loaded: &str, requested: &str) -> bool {
        loaded == requested || requested == "local:big-model"
    }

    fn holds_back(&self) -> Option<&'static str> {
        *self.holds_back.lock().unwrap()
    }

    fn need(&self, _: &str) -> Option<(Mem, String)> {
        self.need.map(|m| (m, "Small Worker 3B".to_string()))
    }

    fn room(&self, need: Mem) -> Result<Room, Option<u64>> {
        let free = (*self.free.lock().unwrap()).ok_or(None)?;
        if need.vram_mb <= free.vram_mb && need.ram_mb <= free.ram_mb {
            Ok(Box::new(Freed(self.freed.clone())))
        } else {
            Err(Some(need.vram_mb + need.ram_mb))
        }
    }

    fn start(&self, _: &str, room: Room) -> Result<Arc<dyn LocalRuntime>, String> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        if self.start_fails {
            return Err("port in use".to_string());
        }
        Ok(Arc::new(FakeWorker {
            rt: self.worker.clone(),
            _room: room,
        }))
    }
}

struct Fakes {
    log: Arc<Mutex<Vec<&'static str>>>,
    decoding: Arc<Decoding>,
    orchestrator: Arc<FakeRt>,
    host: Arc<FakeHost>,
}

fn fakes(takes: Duration) -> Fakes {
    let log = Arc::new(Mutex::new(Vec::new()));
    let decoding = Arc::new(Decoding::default());
    let orchestrator = FakeRt::new("orchestrator", Role::Orchestrator, &log, &decoding, takes);
    let worker = FakeRt::new("worker", Role::Worker, &log, &decoding, takes);
    Fakes {
        host: FakeHost::new(worker),
        log,
        decoding,
        orchestrator,
    }
}

fn helper_pick(model: &str) -> Pick {
    let _helper = HelperScope::enter();
    pick(Some(model))
}

fn say(rt: &Arc<dyn LocalRuntime>) -> String {
    rt.chat_stream(&[], &mut |_| {}).unwrap()
}

const WORKER_ROW: &str = "Worker model: Small Worker 3B, loaded beside the main model for helper steps. The main model plans and the worker does the steps; they take turns and never answer at once.";

#[test]
fn worker_stays_loaded_across_three_handoffs() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    let _local = ForceOn::with(Some(f.orchestrator.clone()));

    for _ in 0..3 {
        let lead = local::runtime_for(None, false).expect("lead runs on device");
        assert_eq!(say(&lead), "orchestrator");
        let helper = {
            let _helper = HelperScope::enter();
            local::runtime_for(Some(SMALL), false).expect("helper runs on device")
        };
        assert_eq!(say(&helper), "worker");
    }

    assert_eq!(
        *f.log.lock().unwrap(),
        vec![
            "orchestrator",
            "worker",
            "orchestrator",
            "worker",
            "orchestrator",
            "worker"
        ]
    );
    assert_eq!(f.host.starts(), 1);
    assert_eq!(f.host.freed(), 0);
    assert_eq!(worker_name().as_deref(), Some("Small Worker 3B"));
    assert_eq!(rows(), vec![WORKER_ROW.to_string()]);
}

#[test]
fn helper_asking_for_the_loaded_model_or_a_cloud_model_goes_the_usual_way() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());

    assert!(matches!(helper_pick("local:big-model"), Pick::Usual));
    assert!(matches!(helper_pick("grok-4"), Pick::Usual));
    assert!(matches!(pick(Some(SMALL)), Pick::Usual), "not a helper");
    *f.host.loaded.lock().unwrap() = None;
    assert!(matches!(helper_pick(SMALL), Pick::Usual), "nothing loaded");
    assert_eq!(f.host.starts(), 0);
    assert_eq!(rows(), Vec::<String>::new());
}

#[test]
fn the_two_models_never_decode_at_once() {
    let _one = one_at_a_time();
    let f = fakes(Duration::from_millis(15));
    let _host = HostGuard::install(f.host.clone());
    let Pick::Worker(worker) = helper_pick(SMALL) else {
        panic!("room for both: the worker loads");
    };
    let lead = orchestrator(f.orchestrator.clone());

    let threads: Vec<_> = (0..6)
        .map(|i| {
            let rt = if i % 2 == 0 {
                lead.clone()
            } else {
                worker.clone()
            };
            std::thread::spawn(move || {
                for _ in 0..4 {
                    say(&rt);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }

    assert!(!f.decoding.overlapped.load(Ordering::SeqCst));
    let log = f.log.lock().unwrap();
    assert_eq!(log.len(), 24);
    assert_eq!(log.iter().filter(|n| **n == "worker").count(), 12);
}

#[test]
fn a_step_waiting_for_its_turn_stops_on_cancel() {
    let _one = one_at_a_time();
    let held = take_turn(Role::Orchestrator, &|| false).expect("free: the turn is taken");
    let waited = std::thread::spawn(|| take_turn(Role::Worker, &|| true).is_none())
        .join()
        .unwrap();
    assert!(waited);
    drop(held);
    assert!(take_turn(Role::Worker, &|| true).is_some());
}

#[test]
fn a_game_unloads_the_worker_and_helpers_run_on_the_main_model() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    assert!(matches!(helper_pick(SMALL), Pick::Worker(_)));

    *f.host.holds_back.lock().unwrap() = Some("a game is running");
    on_governor();

    assert_eq!(f.host.freed(), 1);
    assert_eq!(worker_name(), None);
    assert_eq!(
        rows(),
        vec![
            "Worker model: off, so helper steps run on the main model, because a game is running."
                .to_string()
        ]
    );
    let Pick::Orchestrator(model) = helper_pick(SMALL) else {
        panic!("held back: the helper runs on the main model");
    };
    assert_eq!(model, BIG);
    assert_eq!(f.host.starts(), 1);

    *f.host.holds_back.lock().unwrap() = None;
    on_governor();
    assert_eq!(rows(), Vec::<String>::new());
    assert!(matches!(helper_pick(SMALL), Pick::Worker(_)));
    assert_eq!(f.host.starts(), 2);
}

#[test]
fn the_battery_splits_the_roles_before_the_worker_loads() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    *f.host.holds_back.lock().unwrap() = Some("the battery is low");

    let Pick::Orchestrator(model) = helper_pick(SMALL) else {
        panic!("held back: the helper runs on the main model");
    };
    assert_eq!(model, BIG);
    assert_eq!(f.host.starts(), 0);
    assert_eq!(
        rows(),
        vec![
            "Worker model: off, so helper steps run on the main model, because the battery is low."
                .to_string()
        ]
    );
}

#[test]
fn one_mb_short_of_the_margin_keeps_the_worker_off() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    *f.host.free.lock().unwrap() = Some(Mem {
        ram_mb: 16_000,
        vram_mb: 4_023,
    });

    let Pick::Orchestrator(model) = helper_pick(SMALL) else {
        panic!("no room: the helper runs on the main model");
    };
    assert_eq!(model, BIG);
    assert_eq!(f.host.starts(), 0);
    assert_eq!(
        rows(),
        vec!["Worker model: off, so helper steps run on the main model, because both models need 3.9 GB free beside each other and less is free now.".to_string()]
    );

    *f.host.free.lock().unwrap() = Some(Mem {
        ram_mb: 16_000,
        vram_mb: 4_024,
    });
    assert!(matches!(helper_pick(SMALL), Pick::Worker(_)));
    assert_eq!(f.host.starts(), 1);
    assert_eq!(rows(), vec![WORKER_ROW.to_string()]);
}

#[test]
fn the_margin_goes_where_the_worker_sits() {
    assert_eq!(
        with_margin(Mem {
            ram_mb: 0,
            vram_mb: 3_000
        }),
        Mem {
            ram_mb: 0,
            vram_mb: 4_024
        }
    );
    assert_eq!(
        with_margin(Mem::ram(3_000)),
        Mem {
            ram_mb: 4_024,
            vram_mb: 0
        }
    );
}

#[test]
fn no_memory_reading_or_no_file_keeps_the_worker_off() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    *f.host.free.lock().unwrap() = None;

    assert!(matches!(helper_pick(SMALL), Pick::Orchestrator(_)));
    assert_eq!(
        rows(),
        vec!["Worker model: off, so helper steps run on the main model, because free memory hasn't been read yet.".to_string()]
    );

    let mut no_file = fakes(Duration::ZERO);
    Arc::get_mut(&mut no_file.host).unwrap().need = None;
    let _host = HostGuard::install(no_file.host.clone());
    assert!(matches!(helper_pick(SMALL), Pick::Orchestrator(_)));
    assert_eq!(
        rows(),
        vec!["Worker model: off, so helper steps run on the main model, because its model file isn't on this computer.".to_string()]
    );
    assert_eq!(f.host.starts() + no_file.host.starts(), 0);
}

#[test]
fn a_worker_that_fails_to_start_is_not_retried_at_once() {
    let _one = one_at_a_time();
    let mut f = fakes(Duration::ZERO);
    Arc::get_mut(&mut f.host).unwrap().start_fails = true;
    let _host = HostGuard::install(f.host.clone());

    assert!(matches!(helper_pick(SMALL), Pick::Orchestrator(_)));
    assert!(matches!(helper_pick(SMALL), Pick::Orchestrator(_)));
    assert_eq!(f.host.starts(), 1);
    assert_eq!(f.host.freed(), 1, "the failed start gave its room back");
    assert_eq!(
        rows(),
        vec!["Worker model: off, so helper steps run on the main model, because its server didn't start (port in use).".to_string()]
    );
}

#[test]
fn every_helper_step_stays_on_device() {
    let _one = one_at_a_time();
    for (holds_back, free_vram) in [
        (None, 9_000),
        (None, 1_000),
        (Some("memory is running low"), 9_000),
        (Some("power saver is on"), 1_000),
    ] {
        let f = fakes(Duration::ZERO);
        *f.host.holds_back.lock().unwrap() = holds_back;
        *f.host.free.lock().unwrap() = Some(Mem {
            ram_mb: 16_000,
            vram_mb: free_vram,
        });
        let _host = HostGuard::install(f.host.clone());
        let _local = ForceOn::with(Some(f.orchestrator.clone()));
        let helper = {
            let _helper = HelperScope::enter();
            local::runtime_for(Some(SMALL), false).expect("helper runs on device")
        };
        let answer = say(&helper);
        assert!(
            answer == "worker" || answer == "orchestrator",
            "{holds_back:?} {free_vram}: {answer}"
        );
        let expect_worker = holds_back.is_none() && free_vram == 9_000;
        assert_eq!(
            answer == "worker",
            expect_worker,
            "{holds_back:?} {free_vram}"
        );
    }
}

#[test]
fn dropping_the_worker_frees_its_room() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    assert!(matches!(helper_pick(SMALL), Pick::Worker(_)));
    drop_worker();
    assert_eq!(f.host.freed(), 1);
    assert_eq!(rows(), Vec::<String>::new());
}

#[test]
fn medium_order_runs_on_orchestrator_not_worker() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    // size=medium (default admits false) forces the orchestrator path.
    let _helper = HelperScope::enter_with(Some(false));
    let Pick::Orchestrator(model) = pick(Some(SMALL)) else {
        panic!("medium order must not load the worker");
    };
    assert_eq!(model, BIG);
    let lines = rows();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("size=small") || l.contains("role split")),
        "{lines:?}"
    );
    // A small-order admit still gets the worker.
    drop(_helper);
    let _helper = HelperScope::enter_with(Some(true));
    assert!(matches!(pick(Some(SMALL)), Pick::Worker(_)));
}

#[test]
fn ac3_negative_verdict_disables_the_pair() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    assert!(matches!(helper_pick(SMALL), Pick::Worker(_)));
    assert_eq!(apply_verdict(false), Some(Split::BenchOff));
    assert_eq!(worker_name(), None);
    let lines = rows();
    assert!(
        lines.iter().any(|l| l.contains("didn't help")
            || l.contains("BenchOff")
            || l.contains("pair speed test")),
        "{lines:?}"
    );
    // A negative standing verdict also blocks a fresh start via the host path
    // when files are present; here apply_verdict already role-splits.
    assert!(matches!(helper_pick(SMALL), Pick::Orchestrator(_)));
}

#[test]
fn ac4_planner_and_bench_reasons_appear_in_running_model_rows() {
    let _one = one_at_a_time();
    let f = fakes(Duration::ZERO);
    let _host = HostGuard::install(f.host.clone());
    note_plan(
        "Pair fit: Small Worker 3B beside the main model with 21 expert layers in RAM (4096 + 2048 + 1024 MB margin ≤ 16384 MB VRAM; KV q8 keys, q8 values, q8 keys, q8 values).",
    );
    note_bench("Worker Small Worker 3B: kept (pass 100% vs single 100%, wall 1.4× faster).");
    let lines = rows();
    assert!(lines.iter().any(|l| l.contains("Pair fit:")), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("kept") && l.contains("wall")),
        "{lines:?}"
    );
}
