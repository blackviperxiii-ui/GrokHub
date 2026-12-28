//! The on-device pair: a small worker model loaded beside the main
//! (orchestrator) model, so a helper's steps run on the worker without
//! swapping the main model out. It is the one exception to
//! [`local_swap`](super::local_swap)'s one-model rule.
//!
//! A helper that asks for an on-device model other than the loaded one gets
//! the worker: its own `llama-server` on its own loopback port, with an
//! explicit context, started only when [`local_resident::reserve`] finds room
//! for it plus [`MARGIN_MB`] beside what is loaded. The two take turns: a
//! worker step waits while the main model answers, and the main model waits
//! while the worker answers, so they never decode at once and never split the
//! memory bus. A game, the battery, power saver, heat or low memory (the
//! governor at Throttle or Unload) stops the worker first, and helper steps
//! run on the main model instead (the role split). So does too little room or
//! a worker that won't start. The running-model rows say which and why.
//! Ollama and LM Studio have no sidecar here, so they get no pair and helper
//! steps go the usual way.
//!
//! [`local_resident::reserve`]: super::local_resident::reserve

use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use nyx_core::local_governor::Level;

use super::local::{ChatMessage, LocalRuntime};
use super::local_resident::Mem;
use crate::client::{CancelToken, ResponsesRequest, StreamEvent, TurnOutput};

/// Free memory kept on top of the worker's own need before it loads.
pub const MARGIN_MB: u64 = 1_024;
/// The worker's context, passed to its server with `-c`.
pub const WORKER_CTX: u64 = 8_192;
/// The worker's KV cache and compute buffers at [`WORKER_CTX`], on top of its file.
const WORKER_OVERHEAD_MB: u64 = 512;
/// A worker that failed to start isn't tried again for this long.
const RETRY_AFTER: Duration = Duration::from_secs(600);
/// How often a step waiting for its turn checks for Stop.
const TURN_POLL: Duration = Duration::from_millis(50);

/// Which model of the pair a call runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Orchestrator,
    Worker,
}

/// Why helper steps run on the main model instead of the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Split {
    /// The governor's reason: a game, the battery, power saver, heat or low memory.
    Governor(&'static str),
    /// Both models don't fit: this many MB had to be free.
    NoRoom(u64),
    /// Free memory hasn't been read yet.
    Unmeasured,
    /// The worker model's file isn't on this computer.
    NoFile,
    /// The worker's server didn't start.
    NoStart(String),
    /// The pair speed test found the worker didn't help on this device.
    BenchOff,
    /// The fit planner refused the pair (dense spill or VRAM) — role split.
    RoleSplit(&'static str),
    /// The order is too big for the small worker (size, writes, or rounds).
    OrderTooBig,
}

impl Split {
    /// The running-model row.
    pub fn line(&self) -> String {
        let why = match self {
            Self::Governor(reason) => (*reason).to_string(),
            Self::NoRoom(mb) => format!(
                "both models need {} free beside each other and less is free now",
                nyx_core::local_setup::size_label(*mb)
            ),
            Self::Unmeasured => "free memory hasn't been read yet".to_string(),
            Self::NoFile => "its model file isn't on this computer".to_string(),
            Self::NoStart(e) => format!("its server didn't start ({e})"),
            Self::BenchOff => {
                "the pair speed test found the worker didn't help".to_string()
            }
            Self::RoleSplit(reason) => (*reason).to_string(),
            Self::OrderTooBig => {
                "the order is not size=small with at most one write and eight steps".to_string()
            }
        };
        let role = matches!(self, Self::RoleSplit(_) | Self::OrderTooBig);
        if role {
            format!(
                "Worker model: off (role split), so helper steps run on the main model, because {why}."
            )
        } else {
            format!("Worker model: off, so helper steps run on the main model, because {why}.")
        }
    }
}

/// Room held for the worker while it is loaded; dropping it gives the room back.
pub type Room = Box<dyn Send + Sync>;

/// What the pair needs from the machine. Production reads the sidecar, the
/// memory ledger and the governor; tests use a fake.
pub trait Host: Send + Sync {
    /// The model the main server has loaded, as a request can name it.
    fn loaded(&self) -> Option<String>;
    /// `requested` names the `loaded` model.
    fn same(&self, loaded: &str, requested: &str) -> bool;
    /// The governor's reason to run one model only, if it has one now.
    fn holds_back(&self) -> Option<&'static str>;
    /// What the worker needs in memory (file, KV cache and buffers), and
    /// its name for the rows; `None` when its file isn't here.
    fn need(&self, model: &str) -> Option<(Mem, String)>;
    /// Room for `need` beside what is loaded, without unloading anything,
    /// or the MB that had to be free (`None`: no memory reading yet).
    fn room(&self, need: Mem) -> Result<Room, Option<u64>>;
    /// Start the worker's server. It stops, and `room` is given back, once
    /// the last handle to the returned runtime drops.
    fn start(&self, model: &str, room: Room) -> Result<Arc<dyn LocalRuntime>, String>;
}

/// Where a call should run.
pub enum Pick {
    /// Not a pair call: the usual path.
    Usual,
    /// The worker, already taking turns.
    Worker(Arc<dyn LocalRuntime>),
    /// The role split: the model the main server has loaded.
    Orchestrator(String),
}

struct Worker {
    model: String,
    name: String,
    rt: Arc<dyn LocalRuntime>,
}

#[derive(Default)]
struct State {
    worker: Option<Worker>,
    split: Option<Split>,
    failed: Option<(String, Instant, String)>,
    /// Last fit-planner / bench reason for Settings → AI rows.
    plan_line: Option<String>,
    /// Last bench verdict line, when one was taken.
    bench_line: Option<String>,
}

#[cfg(not(test))]
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    let mut s = STATE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    f(&mut s)
}

#[cfg(test)]
thread_local! {
    static STATE: std::cell::RefCell<State> = std::cell::RefCell::default();
    static TEST_HOST: std::cell::RefCell<Option<Arc<dyn Host>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

#[cfg(not(test))]
fn host() -> Arc<dyn Host> {
    static HOST: OnceLock<Arc<dyn Host>> = OnceLock::new();
    HOST.get_or_init(|| Arc::new(Machine)).clone()
}

/// Tests: the fake host for this thread, else the real one.
#[cfg(test)]
fn host() -> Arc<dyn Host> {
    TEST_HOST
        .with(|h| h.borrow().clone())
        .unwrap_or_else(|| Arc::new(Machine))
}

/// Tests: `host` for this thread until dropped, with the pair cleared.
#[cfg(test)]
pub(crate) struct HostGuard;

#[cfg(test)]
impl HostGuard {
    pub(crate) fn install(host: Arc<dyn Host>) -> Self {
        TEST_HOST.with(|h| *h.borrow_mut() = Some(host));
        with_state(|s| *s = State::default());
        Self
    }
}

#[cfg(test)]
impl Drop for HostGuard {
    fn drop(&mut self) {
        with_state(|s| *s = State::default());
        TEST_HOST.with(|h| *h.borrow_mut() = None);
    }
}

/// Serializes worker starts, so two helpers can't start two workers.
fn start_lock() -> std::sync::MutexGuard<'static, ()> {
    static START: Mutex<()> = Mutex::new(());
    START.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a call for `requested` runs. Only a helper's call for an on-device
/// model other than the loaded one is a pair call; the rest go as before.
pub fn pick(requested: Option<&str>) -> Pick {
    if !super::live::in_helper() {
        return Pick::Usual;
    }
    let Some(model) = requested
        .map(str::trim)
        .filter(|m| super::local::is_local(m))
    else {
        return Pick::Usual;
    };
    let host = host();
    let Some(loaded) = host.loaded() else {
        return Pick::Usual;
    };
    if host.same(&loaded, model) {
        return Pick::Usual;
    }
    // A work order the small worker may not take runs on the orchestrator.
    if super::live::worker_order_admits() == Some(false) {
        split(Split::OrderTooBig);
        return Pick::Orchestrator(loaded);
    }
    match worker_for(&*host, model) {
        Ok(rt) => {
            let server = worker_server(&rt);
            Pick::Worker(Arc::new(Gated {
                rt,
                role: Role::Worker,
                server,
            }))
        }
        Err(why) => {
            split(why);
            Pick::Orchestrator(loaded)
        }
    }
}

fn worker_for(host: &dyn Host, model: &str) -> Result<Arc<dyn LocalRuntime>, Split> {
    let _one = start_lock();
    if let Some(reason) = host.holds_back() {
        return Err(Split::Governor(reason));
    }
    // A negative pair-bench verdict (or apply_verdict(false)) keeps the worker off.
    if with_state(|s| matches!(s.split, Some(Split::BenchOff))) {
        return Err(Split::BenchOff);
    }
    let (resident, recent_fail) = with_state(|s| {
        let resident = s
            .worker
            .as_ref()
            .filter(|w| w.model == model)
            .filter(|w| worker_server(&w.rt).is_none_or(|m| m.alive()))
            .map(|w| w.rt.clone());
        let recent_fail = s
            .failed
            .as_ref()
            .filter(|(m, at, _)| m == model && at.elapsed() < RETRY_AFTER)
            .map(|(_, _, e)| e.clone());
        (resident, recent_fail)
    });
    if let Some(rt) = resident {
        return Ok(rt);
    }
    drop_worker();
    if let Some(e) = recent_fail {
        return Err(Split::NoStart(e));
    }
    // Per-device pair bench: a negative verdict disables the worker.
    if let (Some(loaded), Some(file)) = (host.loaded(), worker_file(model)) {
        let orch = Path::new(&loaded)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let worker = file
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(device) = pair_device_key() {
            if verdict_keep(&device, &orch, &worker) == Some(false) {
                note_bench(Split::BenchOff.line());
                return Err(Split::BenchOff);
            }
        }
    }
    let (need, name) = host.need(model).ok_or(Split::NoFile)?;
    let room = host.room(with_margin(need)).map_err(|e| match e {
        Some(mb) => Split::NoRoom(mb),
        None => Split::Unmeasured,
    })?;
    let rt = host.start(model, room).map_err(|e| {
        with_state(|s| s.failed = Some((model.to_string(), Instant::now(), e.clone())));
        Split::NoStart(e)
    })?;
    with_state(|s| {
        s.worker = Some(Worker {
            model: model.to_string(),
            name,
            rt: rt.clone(),
        });
        s.split = None;
        s.failed = None;
    });
    Ok(rt)
}

/// `need` with [`MARGIN_MB`] added where the worker sits: in VRAM when it
/// loads on the GPU, else in RAM.
pub fn with_margin(need: Mem) -> Mem {
    if need.vram_mb > 0 {
        Mem {
            vram_mb: need.vram_mb + MARGIN_MB,
            ..need
        }
    } else {
        Mem {
            ram_mb: need.ram_mb + MARGIN_MB,
            ..need
        }
    }
}

fn split(why: Split) {
    drop_worker();
    with_state(|s| s.split = Some(why));
}

/// Let the worker go. Its server stops once a step still answering on it is
/// done; the next helper step may load it again.
pub fn drop_worker() {
    let gone = with_state(|s| s.worker.take());
    drop(gone);
}

/// The governor moved: at Throttle or Unload (a game, the battery, power
/// saver, heat or low memory) the worker goes first and helper steps run on
/// the main model. Back at Normal the split's row clears.
pub fn on_governor() {
    let host = host();
    match host.holds_back() {
        Some(reason) => {
            if with_state(|s| s.worker.is_some()) {
                split(Split::Governor(reason));
            }
        }
        None => with_state(|s| {
            if matches!(s.split, Some(Split::Governor(_))) {
                s.split = None;
            }
        }),
    }
}

/// The worker model loaded now, by name.
pub fn worker_name() -> Option<String> {
    with_state(|s| s.worker.as_ref().map(|w| w.name.clone()))
}

/// The pair's running-model rows: the worker beside the main model, or why
/// helper steps run on the main model. Includes the fit-planner reason and
/// the last pair-bench verdict when known.
pub fn rows() -> Vec<String> {
    with_state(|s| {
        let mut out = match (&s.worker, &s.split) {
            (Some(w), _) => vec![format!(
                "Worker model: {}, loaded beside the main model for helper steps. The main model plans and the worker does the steps; they take turns and never answer at once.",
                w.name
            )],
            (None, Some(split)) => vec![split.line()],
            (None, None) => Vec::new(),
        };
        if let Some(plan) = &s.plan_line {
            if out.iter().all(|l| l != plan) {
                out.push(plan.clone());
            }
        }
        if let Some(bench) = &s.bench_line {
            if out.iter().all(|l| l != bench) {
                out.push(bench.clone());
            }
        }
        out
    })
}

/// Record the fit-planner reason for Settings → AI running-model rows.
pub fn note_plan(line: impl Into<String>) {
    with_state(|s| s.plan_line = Some(line.into()));
}

/// Record the pair-bench verdict line for Settings → AI.
pub fn note_bench(line: impl Into<String>) {
    with_state(|s| s.bench_line = Some(line.into()));
}

/// Apply a stored pair-bench verdict: `keep == false` disables the worker
/// ([`Split::BenchOff`]) and returns that split; `keep == true` clears a
/// prior bench-off. Used by the planner and by tests (AC-3).
pub fn apply_verdict(keep: bool) -> Option<Split> {
    if keep {
        with_state(|s| {
            if matches!(s.split, Some(Split::BenchOff)) {
                s.split = None;
            }
        });
        None
    } else {
        split(Split::BenchOff);
        Some(Split::BenchOff)
    }
}

/// Whether a negative pair-bench verdict for `orch_file` + `worker_file` on
/// this device disables the pair. `None` when there is no standing verdict.
pub fn verdict_keep(device: &str, orch_file: &str, worker_file: &str) -> Option<bool> {
    let dir = super::local_autoconfig::tune_dir()?;
    let key = nyx_core::local_pair_bench::verdict_key(device, orch_file, worker_file);
    let v = nyx_core::local_pair_bench::load_verdicts(&dir).remove(&key)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    v.standing(now).then_some(v.keep)
}

/// Device key for pair-bench verdicts (same shape as the drafter bench).
fn pair_device_key() -> Option<String> {
    let dir = super::local_autoconfig::tune_dir()?;
    let profile = super::local_autoconfig::launch_profile()?;
    let backend = if profile.device_plan().gpus.is_empty() {
        nyx_core::local_profile::Backend::Cpu
    } else {
        nyx_core::local_profile::Backend::Cuda
    };
    let label = super::local_autoconfig::device_label(&profile, backend);
    Some(super::local_spec::verdict_device(&label, &dir))
}

/// The main model's runtime, taking turns with the worker.
pub fn orchestrator(rt: Arc<dyn LocalRuntime>) -> Arc<dyn LocalRuntime> {
    Arc::new(Gated {
        rt,
        role: Role::Orchestrator,
        server: super::local_sidecar::safety::take_remembered(),
    })
}

type Managed = super::local_sidecar::safety::Managed;

type WorkerServers = Mutex<Vec<(usize, std::sync::Weak<Managed>)>>;

/// Worker runtimes and the servers behind them, by runtime address.
fn worker_servers() -> &'static WorkerServers {
    static W: OnceLock<WorkerServers> = OnceLock::new();
    W.get_or_init(Default::default)
}

fn runtime_key(rt: &Arc<dyn LocalRuntime>) -> usize {
    Arc::as_ptr(rt) as *const () as usize
}

fn worker_server(rt: &Arc<dyn LocalRuntime>) -> Option<Arc<Managed>> {
    let key = runtime_key(rt);
    worker_servers()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, w)| w.upgrade())
}

#[derive(Default)]
struct Turns {
    active: [usize; 2],
    waiting: [usize; 2],
}

fn turns() -> &'static (Mutex<Turns>, Condvar) {
    static T: OnceLock<(Mutex<Turns>, Condvar)> = OnceLock::new();
    T.get_or_init(Default::default)
}

thread_local! {
    static HOLDING: Cell<bool> = const { Cell::new(false) };
}

fn slot(role: Role) -> usize {
    match role {
        Role::Orchestrator => 0,
        Role::Worker => 1,
    }
}

/// One role's turn on the models, given back on drop.
pub struct Turn {
    role: Option<Role>,
}

/// Wait until the other role has no step answering, then hold `role`'s turn.
/// Steps of one role may run together; a role with steps waiting goes next,
/// so neither waits forever. `None` when `stop` said so first. A call made
/// while this thread already holds a turn passes through.
pub fn take_turn(role: Role, stop: &dyn Fn() -> bool) -> Option<Turn> {
    if HOLDING.with(Cell::get) {
        return Some(Turn { role: None });
    }
    let (lock, cv) = turns();
    let me = slot(role);
    let other = 1 - me;
    let mut t = lock.lock().unwrap_or_else(PoisonError::into_inner);
    t.waiting[me] += 1;
    while t.active[other] > 0 || (t.waiting[other] > 0 && t.active[me] > 0) {
        if stop() {
            t.waiting[me] -= 1;
            cv.notify_all();
            return None;
        }
        t = cv
            .wait_timeout(t, TURN_POLL)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
    t.waiting[me] -= 1;
    t.active[me] += 1;
    HOLDING.with(|h| h.set(true));
    Some(Turn { role: Some(role) })
}

impl Drop for Turn {
    fn drop(&mut self) {
        let Some(role) = self.role else {
            return;
        };
        HOLDING.with(|h| h.set(false));
        let (lock, cv) = turns();
        let mut t = lock.lock().unwrap_or_else(PoisonError::into_inner);
        t.active[slot(role)] -= 1;
        cv.notify_all();
    }
}

/// A runtime whose every model call waits for its role's turn.
struct Gated {
    rt: Arc<dyn LocalRuntime>,
    role: Role,
    server: Option<Arc<Managed>>,
}

impl Gated {
    fn turn(&self) -> Turn {
        take_turn(self.role, &|| false).unwrap_or(Turn { role: None })
    }

    fn turn_or_stop(&self, cancel: &CancelToken) -> Result<Turn, String> {
        take_turn(self.role, &|| cancel.is_cancelled()).ok_or_else(|| "cancelled".to_string())
    }
}

impl LocalRuntime for Gated {
    fn classify(&self, text: &str, labels: &[&str]) -> Result<serde_json::Value, String> {
        let _turn = self.turn();
        self.rt.classify(text, labels)
    }

    fn summarize(&self, text: &str, max_words: u32) -> Result<serde_json::Value, String> {
        let _turn = self.turn();
        self.rt.summarize(text, max_words)
    }

    fn difficulty(&self, text: &str) -> Result<serde_json::Value, String> {
        let _turn = self.turn();
        self.rt.difficulty(text)
    }

    fn chat_stream(
        &self,
        messages: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let _turn = self.turn();
        self.rt.chat_stream(messages, on_delta)
    }

    fn chat_stream_at(
        &self,
        messages: &[ChatMessage],
        effort: Option<&str>,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let _turn = self.turn();
        self.rt.chat_stream_at(messages, effort, on_delta)
    }

    fn context_tokens(&self) -> Option<u64> {
        self.rt.context_tokens()
    }

    fn sees_pictures(&self) -> bool {
        self.rt.sees_pictures()
    }

    fn warmed(&self) -> bool {
        self.rt.warmed()
    }

    fn chat_tools(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        let _turn = self.turn_or_stop(cancel)?;
        super::local_sidecar::safety::with_cancel(self.server.as_ref(), cancel, || {
            self.rt.chat_tools(req, cancel)
        })
    }

    fn chat_tools_stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        let _turn = self.turn_or_stop(cancel)?;
        super::local_sidecar::safety::with_cancel(self.server.as_ref(), cancel, || {
            self.rt.chat_tools_stream(req, cancel, on_event)
        })
    }
}

/// This computer: the sidecar, the memory ledger and the governor.
struct Machine;

impl Host for Machine {
    fn loaded(&self) -> Option<String> {
        super::local_sidecar::loaded().map(|l| l.model.display().to_string())
    }

    fn same(&self, loaded: &str, requested: &str) -> bool {
        super::local_sidecar::model_matches_id(Path::new(loaded), requested)
    }

    fn holds_back(&self) -> Option<&'static str> {
        matches!(super::local_gov::level(), Level::Throttle | Level::Unload)
            .then(super::local_gov::reason)
    }

    fn need(&self, model: &str) -> Option<(Mem, String)> {
        let file = worker_file(model)?;
        let name = super::local_swap::catalog_for(&file).map_or_else(
            || {
                file.file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default()
            },
            |m| m.name.to_string(),
        );
        // Hybrid-aware worker size from the fit planner when the header reads.
        let mb = nyx_core::gguf::read_meta(&file)
            .ok()
            .map(|meta| {
                let launch = super::local_pair_fit::worker_launch(
                    &meta,
                    WORKER_CTX as u32,
                    super::local_autoconfig::KvType::Q8,
                );
                super::local_pair_fit::worker_gpu_mb(&meta, &launch)
            })
            .unwrap_or_else(|| {
                nyx_core::gguf::model_bytes(&file) / (1024 * 1024) + WORKER_OVERHEAD_MB
            });
        let on_gpu = super::local_scale::room_at(super::local_sidecar::unix_ms())
            .is_some_and(|(r, _)| r.free_vram_mb.is_some_and(|v| v > 0) && !r.unified);
        let need = if on_gpu {
            Mem {
                ram_mb: 0,
                vram_mb: mb,
            }
        } else {
            Mem::ram(mb)
        };
        Some((need, name))
    }

    fn room(&self, need: Mem) -> Result<Room, Option<u64>> {
        if super::local_scale::room_at(super::local_sidecar::unix_ms()).is_none() {
            return Err(None);
        }
        super::local_resident::reserve(super::local_resident::Kind::Worker, need, false)
            .map(|hold| Box::new(hold) as Room)
            .map_err(Some)
    }

    fn start(&self, model: &str, room: Room) -> Result<Arc<dyn LocalRuntime>, String> {
        let file = worker_file(model).ok_or("its model file isn't on this computer")?;
        let dir = nyx_core::paths::config_dir();
        let binary = super::local_sidecar::resolve_paths(&dir)
            .map(|p| p.binary)
            .ok_or("the on-device engine isn't installed")?;
        let host = "127.0.0.1";
        let main = super::local_sidecar::safety::current_main();
        super::local_sidecar::safety::cleanup_orphans();
        let mut perf = super::local_perf::current_defaults();
        perf.ctx = WORKER_CTX;
        perf.n_gpu_layers = if self.need(model).is_some_and(|(m, _)| m.vram_mb > 0) {
            999
        } else {
            0
        };
        let mut avoid = Vec::new();
        let mut room = Some(room);
        loop {
            let port = super::local_sidecar::safety::choose_port(host, &avoid)?;
            let token = super::local_sidecar::random_token();
            let mut args = super::local_sidecar::llama_args_with_perf(&file, host, port, &perf);
            let options = super::local_flags::engine_options(&binary);
            super::local_worker::apply_tool_grammar(&mut args, &options);
            let mut cmd = nyx_core::proc_util::command(&binary);
            cmd.args(&args)
                .env("LLAMA_API_KEY", &token)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            nyx_core::proc_util::hide_windows_console(&mut cmd);
            let (child, managed) =
                super::local_sidecar::safety::launch(cmd, &binary, host, port, &token)
                    .map_err(|e| format!("start: {e}"))?;
            let mut proc = Proc {
                child,
                managed,
                _room: Some(room.take().ok_or("worker memory was released")?),
            };
            let wait = super::local_sidecar::health_timeout(nyx_core::gguf::model_bytes(&file));
            let until = Instant::now() + wait;
            let conflict = loop {
                match proc.managed.check_start() {
                    Ok(true) => break false,
                    Ok(false) => {}
                    Err(e) if e == super::local_sidecar::safety::PORT_CONFLICT => break true,
                    Err(_) => return Err("it didn't answer its health check".to_string()),
                }
                if Instant::now() >= until {
                    return Err("it didn't answer its health check".to_string());
                }
                std::thread::sleep(Duration::from_millis(250));
            };
            if conflict {
                super::local_sidecar::safety::cleanup_orphans();
                avoid.push(port);
                if avoid.len() > 3 {
                    return Err(super::local_sidecar::safety::PORT_CONFLICT.to_string());
                }
                room = proc._room.take();
                continue;
            }
            if let Some(main) = main {
                super::local_sidecar::safety::attach_worker(main, proc.managed.clone());
            }
            let managed = Arc::downgrade(&proc.managed);
            let http =
                super::local_http::HttpLocalRuntime::new(format!("http://{host}:{port}"), token);
            let rt: Arc<dyn LocalRuntime> = Arc::new(Running { http, _proc: proc });
            let mut servers = worker_servers()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            servers.retain(|(_, w)| w.strong_count() > 0);
            servers.push((runtime_key(&rt), managed));
            return Ok(rt);
        }
    }
}

/// The worker model's file on disk: a catalog id, `local:<id>`, a path or a
/// file name among the downloads.
fn worker_file(model: &str) -> Option<std::path::PathBuf> {
    let dir = nyx_core::paths::config_dir();
    super::local_sidecar::on_disk(&dir)
        .into_iter()
        .map(|(_, p)| p)
        .find(|p| super::local_sidecar::model_matches_id(p, model))
}

/// The worker's process and its room; dropping it stops the server.
struct Proc {
    child: std::process::Child,
    managed: Arc<Managed>,
    _room: Option<Room>,
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.managed.stop(&mut self.child, true);
    }
}

/// The worker's HTTP runtime, owning its process.
struct Running {
    http: super::local_http::HttpLocalRuntime,
    _proc: Proc,
}

impl LocalRuntime for Running {
    fn classify(&self, text: &str, labels: &[&str]) -> Result<serde_json::Value, String> {
        self.http.classify(text, labels)
    }

    fn summarize(&self, text: &str, max_words: u32) -> Result<serde_json::Value, String> {
        self.http.summarize(text, max_words)
    }

    fn difficulty(&self, text: &str) -> Result<serde_json::Value, String> {
        self.http.difficulty(text)
    }

    fn chat_stream(
        &self,
        messages: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.http.chat_stream(messages, on_delta)
    }

    fn chat_stream_at(
        &self,
        messages: &[ChatMessage],
        effort: Option<&str>,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.http.chat_stream_at(messages, effort, on_delta)
    }

    fn context_tokens(&self) -> Option<u64> {
        Some(WORKER_CTX)
    }

    fn chat_tools(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        self.http.chat_tools(req, cancel)
    }

    fn chat_tools_stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        self.http.chat_tools_stream(req, cancel, on_event)
    }
}

#[cfg(test)]
#[path = "local_pair_tests.rs"]
mod tests;
