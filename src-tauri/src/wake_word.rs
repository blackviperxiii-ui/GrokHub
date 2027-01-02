//! Wake word settings and on-device feed (Order 970).
//!
//! Preferences live in `wake_word.json`. The shell only accepts local
//! transcript snippets for matching — never cloud STT for always-listen.

#[cfg(not(test))]
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

use nyx_agent::indexers::power::{OsPower, PowerSource};
use nyx_core::voice_engine::is_permissive_kws_license;
#[cfg(not(test))]
use nyx_core::voice_turn::{platform_mic_argv, platform_mic_recorders};
use nyx_core::voice_turn::{s16le, to_voice_rate, SileroVadBackend, VadStats};
use nyx_core::{
    effective_phrases, effective_stop, set_allow_in_games, set_default_profile, set_enabled,
    set_mic_consent, set_phrases, set_routes, set_stop_phrases, AcousticKwsEngine,
    LocalAcousticKws, WakeAction, WakeConfig, WakeGateStep, WakeListener, WakePauseReason,
    WakePhase, WakeRoute, WakeVadGate, MIC_OFF,
};
use serde::{Deserialize, Serialize};

const FILE: &str = "wake_word.json";
const STORE_CAP: u64 = 256 * 1024;

static STORE: Mutex<()> = Mutex::new(());
static LISTENER: Mutex<Option<(PathBuf, WakeListener)>> = Mutex::new(None);
/// Strictly RAM-only 500 ms pre-roll ring buffer + Silero VAD v5 gate.
static VAD_GATE: LazyLock<Mutex<WakeVadGate>> = LazyLock::new(|| Mutex::new(WakeVadGate::new()));
/// Default permissive on-device acoustic KWS + post-VAD verification engine.
static KWS_ENGINE: LazyLock<Mutex<Box<dyn AcousticKwsEngine>>> =
    LazyLock::new(|| Mutex::new(Box::new(LocalAcousticKws::new())));
/// Optional local on-device KWS callback registered by downstream speech stages.
type KwsHook = Box<dyn FnMut(&[i16]) -> Option<String> + Send>;
static KWS_HOOK: Mutex<Option<KwsHook>> = Mutex::new(None);
/// [`set_kws_engine`] replaced the built-in engine, which has no templates.
static ENGINE_SET: AtomicBool = AtomicBool::new(false);
/// Whether voice mode holds the mic, kept even before a listener exists so a
/// listener built later starts paused.
static VOICE_BUSY: AtomicBool = AtomicBool::new(false);
/// Background OS mic-stream capture loop flag & handles.
static CAPTURE_RUNNING: AtomicBool = AtomicBool::new(false);
static CAPTURE_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
#[cfg(not(test))]
static CAPTURE_CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);

fn kill_active_capture_child() {
    #[cfg(not(test))]
    {
        let mut child_opt = CAPTURE_CHILD
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some(ref mut child) = child_opt {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn store() -> MutexGuard<'static, ()> {
    STORE.lock().unwrap_or_else(|err| err.into_inner())
}

fn vad_gate() -> MutexGuard<'static, WakeVadGate> {
    VAD_GATE.lock().unwrap_or_else(|err| err.into_inner())
}

fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

#[cfg(test)]
fn reset_listener() {
    CAPTURE_RUNNING.store(false, Ordering::SeqCst);
    let mut slot = LISTENER.lock().unwrap_or_else(|err| err.into_inner());
    *slot = None;
    *KWS_HOOK.lock().unwrap_or_else(|err| err.into_inner()) = None;
    *KWS_ENGINE.lock().unwrap_or_else(|err| err.into_inner()) = Box::new(LocalAcousticKws::new());
    ENGINE_SET.store(false, Ordering::SeqCst);
    vad_gate().clear_audio();
    *vad_gate() = WakeVadGate::new();
    VOICE_BUSY.store(false, Ordering::SeqCst);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteView {
    pub phrase: String,
    pub profile_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub mic_consent: bool,
    pub enabled: bool,
    pub phrases: Vec<String>,
    pub stop_phrases: Vec<String>,
    pub routes: Vec<RouteView>,
    pub default_profile: String,
    pub phase: String,
    pub voice_busy: bool,
    pub allow_in_games: bool,
    pub game_muted: bool,
    pub listening_active: bool,
    /// A detector is installed. Without one nothing listens.
    pub available: bool,
    /// Built-in defaults shown when the saved lists are empty.
    pub default_phrases: Vec<String>,
    pub default_stop: Vec<String>,
    /// Privacy line for Settings.
    pub privacy: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedResult {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phrase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub phase: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Act {
    SetMicConsent { on: bool },
    SetEnabled { on: bool },
    SetPhrases { phrases: Vec<String> },
    SetStopPhrases { phrases: Vec<String> },
    SetRoutes { routes: Vec<RouteIn> },
    SetDefaultProfile { profile_id: String },
    SetAllowInGames { on: bool },
    Arm,
    Disarm,
    EndTurn,
    SetVoiceBusy { busy: bool },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteIn {
    pub phrase: String,
    #[serde(default)]
    pub profile_id: String,
}

fn phase_label(phase: WakePhase) -> &'static str {
    match phase {
        WakePhase::Off => "off",
        WakePhase::Armed => "armed",
        WakePhase::InTurn => "in_turn",
    }
}

/// Whether anything installed can hear a wake phrase.
fn has_detector() -> bool {
    ENGINE_SET.load(Ordering::SeqCst)
        || KWS_HOOK
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_some()
}

fn page_of(listen: &WakeListener) -> Page {
    let cfg = &listen.config;
    let game_muted = OsGameState.game_active() && !cfg.allow_in_games;
    let available = has_detector();
    let listening_active = available
        && cfg.consent.mic
        && cfg.enabled
        && listen.phase() != WakePhase::Off
        && !listen.voice_busy()
        && !game_muted
        && !OsPower.on_battery();
    Page {
        mic_consent: cfg.consent.mic,
        enabled: cfg.enabled,
        phrases: cfg.phrases.clone(),
        stop_phrases: cfg.stop_phrases.clone(),
        routes: cfg
            .routes
            .iter()
            .map(|r| RouteView {
                phrase: r.phrase.clone(),
                profile_id: r.profile_id.clone(),
            })
            .collect(),
        default_profile: cfg.default_profile.clone(),
        phase: phase_label(listen.phase()).to_string(),
        voice_busy: listen.voice_busy(),
        allow_in_games: cfg.allow_in_games,
        game_muted,
        listening_active,
        available,
        default_phrases: effective_phrases(&WakeConfig::default()),
        default_stop: effective_stop(&WakeConfig::default()),
        privacy: "Wake listening stays on this computer. Mic access is opt-in; audio for wake matching is never sent to the cloud."
            .into(),
    }
}

fn feed_view(action: WakeAction, phase: WakePhase) -> FeedResult {
    match action {
        WakeAction::None => FeedResult {
            kind: "none".into(),
            phrase: None,
            profile_id: None,
            phase: phase_label(phase).into(),
        },
        WakeAction::StartTurn { phrase, profile_id } => FeedResult {
            kind: "start_turn".into(),
            phrase: Some(phrase),
            profile_id: Some(profile_id),
            phase: phase_label(phase).into(),
        },
        WakeAction::Stop => FeedResult {
            kind: "stop".into(),
            phrase: None,
            profile_id: None,
            phase: phase_label(phase).into(),
        },
    }
}

fn load_unlocked(config_dir: &Path) -> Result<WakeConfig, String> {
    let path = path(config_dir);
    if !path.is_file() {
        return Ok(WakeConfig::default());
    }
    let len = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if len > STORE_CAP {
        return Err(format!("{FILE} is too large to be wake word settings."));
    }
    let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    if raw.trim().is_empty() {
        return Ok(WakeConfig::default());
    }
    serde_json::from_str(&raw).map_err(|e| format!("{FILE}: {e}"))
}

static SAVE_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn save(config_dir: &Path, cfg: &WakeConfig) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let seq = SAVE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!("{FILE}.shell-{}-{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, raw).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    std::fs::rename(&tmp, path(config_dir)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn arm_if_listening_enabled(listen: &mut WakeListener) {
    if listen.phase() == WakePhase::Off {
        let _ = listen.arm();
    }
}

fn capture_should_run(listen: &WakeListener) -> bool {
    listen.config.consent.mic
        && listen.config.enabled
        && listen.phase() != WakePhase::Off
        && has_detector()
}

fn with_listener<F, T>(config_dir: &Path, f: F) -> Result<T, String>
where
    F: FnOnce(&mut WakeListener) -> Result<T, String>,
{
    let _g = store();
    let mut slot = LISTENER.lock().unwrap_or_else(|err| err.into_inner());
    let need_new = match slot.as_ref() {
        Some((dir, _)) => dir != config_dir,
        None => true,
    };
    if need_new {
        let cfg = load_unlocked(config_dir)?;
        let mut listen = WakeListener::new(cfg);
        listen.set_voice_busy(VOICE_BUSY.load(Ordering::SeqCst));
        arm_if_listening_enabled(&mut listen);
        *slot = Some((config_dir.to_path_buf(), listen));
    }
    let listen = slot
        .as_mut()
        .map(|(_, l)| l)
        .ok_or_else(|| MIC_OFF.to_string())?;
    f(listen)
}

/// Load wake word settings and listener phase.
pub fn load(config_dir: &Path) -> Result<Page, String> {
    let (page, should_run) = with_listener(config_dir, |listen| {
        // Refresh config from disk so another process save is visible.
        listen.config = load_unlocked(config_dir)?;
        if !listen.config.enabled || !listen.config.consent.mic {
            listen.disarm();
        }
        Ok((page_of(listen), capture_should_run(listen)))
    })?;
    // Sync the background capture thread only after releasing STORE and LISTENER,
    // avoiding an AB-BA deadlock when the capture thread calls push_pcm_16k().
    set_capture_loop(config_dir, should_run);
    Ok(page)
}

pub fn act(config_dir: &Path, act: Act) -> Result<Page, String> {
    let (page, should_run) = with_listener(config_dir, |listen| {
        listen.config = load_unlocked(config_dir)?;
        match act {
            Act::SetMicConsent { on } => set_mic_consent(&mut listen.config, on),
            Act::SetEnabled { on } => {
                set_enabled(&mut listen.config, on).map_err(|e| e.to_string())?;
                if on {
                    arm_if_listening_enabled(listen);
                }
            }
            Act::SetPhrases { phrases } => set_phrases(&mut listen.config, &phrases),
            Act::SetStopPhrases { phrases } => set_stop_phrases(&mut listen.config, &phrases),
            Act::SetRoutes { routes } => {
                let mapped: Vec<WakeRoute> = routes
                    .into_iter()
                    .map(|r| WakeRoute {
                        phrase: r.phrase,
                        profile_id: r.profile_id,
                    })
                    .collect();
                set_routes(&mut listen.config, &mapped);
            }
            Act::SetDefaultProfile { profile_id } => {
                set_default_profile(&mut listen.config, &profile_id)
            }
            Act::SetAllowInGames { on } => set_allow_in_games(&mut listen.config, on),
            Act::Arm => {
                listen.arm().map_err(|e| e.to_string())?;
            }
            Act::Disarm => {
                listen.disarm();
                vad_gate().clear_audio();
            }
            Act::EndTurn => {
                listen.finish_turn();
            }
            Act::SetVoiceBusy { busy } => {
                VOICE_BUSY.store(busy, Ordering::SeqCst);
                listen.set_voice_busy(busy);
                if busy {
                    vad_gate().clear_audio();
                }
            }
        }
        // Turning listen off or clearing consent drops the phase and wipes RAM audio.
        if !listen.config.enabled || !listen.config.consent.mic {
            listen.disarm();
            vad_gate().clear_audio();
        }
        save(config_dir, &listen.config)?;
        Ok((page_of(listen), capture_should_run(listen)))
    })?;
    // Sync the background capture thread only after releasing STORE and LISTENER,
    // avoiding an AB-BA deadlock when the capture thread calls push_pcm_16k().
    set_capture_loop(config_dir, should_run);
    Ok(page)
}

/// Feed one **on-device** transcript. Callers must not pass cloud STT text.
pub fn feed_local(config_dir: &Path, text: &str) -> Result<FeedResult, String> {
    with_listener(config_dir, |listen| {
        listen.config = load_unlocked(config_dir)?;
        let action = listen.feed(text).map_err(|e| e.to_string())?;
        Ok(feed_view(action, listen.phase()))
    })
}

/// Snapshot the RAM-only 500 ms pre-roll ring buffer for handoff into [`crate::voice_live::Live`].
pub fn snapshot_pre_roll() -> Vec<i16> {
    vad_gate().turn_or_pre_roll()
}

/// Return the wake listener from [`WakePhase::InTurn`] back to [`WakePhase::Armed`]
/// once a hands-free turn finishes or is stopped.
pub fn end_turn(config_dir: &Path) -> Result<Page, String> {
    act(config_dir, Act::EndTurn)
}

/// Source of foreground game / exclusive fullscreen state (`local_governor` / `game_watch`).
pub trait GameStateSource: Send + Sync {
    fn game_active(&self) -> bool;
}

/// Production game-state probe backed by `nyx_desktop::game_guard`.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsGameState;

impl GameStateSource for OsGameState {
    fn game_active(&self) -> bool {
        #[cfg(any(target_os = "linux", windows))]
        {
            nyx_desktop::game_guard::peek().gaming
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            false
        }
    }
}

/// Replace the active acoustic KWS engine (only permissive redistributable licenses
/// are accepted; non-commercial engines are rejected).
pub fn set_kws_engine(engine: Box<dyn AcousticKwsEngine>) -> Result<(), String> {
    if !is_permissive_kws_license(engine.license()) {
        return Err(format!(
            "Refusing KWS engine with non-permissive license: {}",
            engine.license()
        ));
    }
    *KWS_ENGINE.lock().unwrap_or_else(|err| err.into_inner()) = engine;
    ENGINE_SET.store(true, Ordering::SeqCst);
    Ok(())
}

/// Outcome of pushing one 16 kHz mono block through the RAM ring buffer & Silero VAD gate.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeAudioOutcome {
    pub feed: FeedResult,
    pub kws_ran: bool,
    pub paused_reason: Option<WakePauseReason>,
    pub audio_len: usize,
    pub ring_len: usize,
    pub vad_prob: f32,
}

/// True while voice mode / push-to-talk owns the mic.
pub fn is_voice_busy() -> bool {
    VOICE_BUSY.load(Ordering::SeqCst)
}

/// Clear the RAM ring buffer and VAD state immediately.
pub fn clear_audio_buffer() {
    vad_gate().clear_audio();
}

/// Attach an optional Silero VAD v5 backend to the shell's wake gate.
pub fn set_silero_backend(backend: Option<Box<dyn SileroVadBackend>>) {
    vad_gate().set_silero_backend(backend);
}

/// Register a local on-device keyword-spotting hook (used by downstream KWS stages).
pub fn set_kws_hook(hook: Option<KwsHook>) {
    *KWS_HOOK.lock().unwrap_or_else(|err| err.into_inner()) = hook;
}

/// Current Silero VAD window statistics.
pub fn vad_stats() -> VadStats {
    vad_gate().vad_stats()
}

fn outcome_of(
    step: WakeGateStep,
    listen: &WakeListener,
    ring_len: usize,
    vad_prob: f32,
) -> WakeAudioOutcome {
    match step {
        WakeGateStep::Paused(reason) => WakeAudioOutcome {
            feed: feed_view(WakeAction::None, listen.phase()),
            kws_ran: false,
            paused_reason: Some(reason),
            audio_len: 0,
            ring_len,
            vad_prob,
        },
        WakeGateStep::Listening { kws_ran } => WakeAudioOutcome {
            feed: feed_view(WakeAction::None, listen.phase()),
            kws_ran,
            paused_reason: None,
            audio_len: 0,
            ring_len,
            vad_prob,
        },
        WakeGateStep::Action { action, audio_len } => WakeAudioOutcome {
            feed: feed_view(action, listen.phase()),
            kws_ran: true,
            paused_reason: None,
            audio_len,
            ring_len,
            vad_prob,
        },
    }
}

/// Push 16 kHz mono PCM samples through the strictly RAM-only 500 ms pre-roll
/// ring buffer and Silero VAD gate, invoking `run_kws` only on voiced frames
/// while respecting `WakeConfig.consent.mic`, `voice_busy`, and `power.on_battery()`.
pub fn push_pcm_with_kws<F>(
    config_dir: &Path,
    samples: &[i16],
    power: &dyn PowerSource,
    run_kws: F,
) -> Result<WakeAudioOutcome, String>
where
    F: FnMut(&[i16]) -> Option<String>,
{
    let on_bat = power.on_battery();
    with_listener(config_dir, |listen| {
        listen.config = load_unlocked(config_dir)?;
        if !listen.config.consent.mic || !listen.config.enabled {
            listen.disarm();
        }
        let mut gate = vad_gate();
        gate.set_on_battery(on_bat);
        let step = gate.push_16k_mono(listen, samples, run_kws);
        let ring_len = gate.ring_len();
        let vad_prob = gate.last_vad_prob();
        Ok(outcome_of(step, listen, ring_len, vad_prob))
    })
}

/// Push 16 kHz mono PCM through the VAD gate + dual-gate permissive acoustic KWS
/// + 1.5 s refractory cooldown + game-mute guard (`local_governor` / `game_watch`).
pub fn push_pcm_acoustic_with(
    config_dir: &Path,
    samples: &[i16],
    now_ms: u64,
    power: &dyn PowerSource,
    game: &dyn GameStateSource,
    engine: &mut dyn AcousticKwsEngine,
) -> Result<WakeAudioOutcome, String> {
    let on_bat = power.on_battery();
    let in_game = game.game_active();
    with_listener(config_dir, |listen| {
        listen.config = load_unlocked(config_dir)?;
        if !listen.config.consent.mic || !listen.config.enabled {
            listen.disarm();
        }
        let mut gate = vad_gate();
        gate.set_on_battery(on_bat);
        gate.set_game_active(in_game);
        let step = gate.push_acoustic_at(listen, samples, now_ms, engine);
        let ring_len = gate.ring_len();
        let vad_prob = gate.last_vad_prob();
        Ok(outcome_of(step, listen, ring_len, vad_prob))
    })
}

/// Push 16 kHz mono PCM samples using the OS power probe (`indexers::power::on_battery()`),
/// OS game guard (`nyx_desktop::game_guard`), and either the registered KWS hook or the
/// permissive acoustic KWS engine. Strictly RAM-only, zero cloud audio prior to wake.
pub fn push_pcm_16k(config_dir: &Path, samples: &[i16]) -> Result<WakeAudioOutcome, String> {
    let has_hook = KWS_HOOK
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .is_some();
    if has_hook {
        push_pcm_with_kws(config_dir, samples, &OsPower, |voiced| {
            let mut guard = KWS_HOOK.lock().unwrap_or_else(|err| err.into_inner());
            guard.as_mut().and_then(|f| f(voiced))
        })
    } else {
        let mut engine = KWS_ENGINE.lock().unwrap_or_else(|err| err.into_inner());
        push_pcm_acoustic_with(
            config_dir,
            samples,
            nyx_core::now_ms(),
            &OsPower,
            &OsGameState,
            engine.as_mut(),
        )
    }
}

/// Decode little-endian 16-bit mono 16 kHz bytes and feed [`push_pcm_16k`].
pub fn push_pcm_bytes(config_dir: &Path, bytes_s16le: &[u8]) -> Result<WakeAudioOutcome, String> {
    if bytes_s16le.len() > crate::voice_live::BLOCK_MAX || !bytes_s16le.len().is_multiple_of(2) {
        return Err(crate::voice_live::BAD_BLOCK.into());
    }
    let samples = s16le(bytes_s16le);
    push_pcm_16k(config_dir, &samples)
}

/// Downmix + linearly resample arbitrary PCM to 16 kHz mono and feed [`push_pcm_16k`].
pub fn push_pcm_resampled(
    config_dir: &Path,
    interleaved: &[i16],
    channels: u16,
    rate: u32,
) -> Result<WakeAudioOutcome, String> {
    let mono_16k = to_voice_rate(interleaved, channels, rate);
    push_pcm_16k(config_dir, &mono_16k)
}

fn set_capture_loop(config_dir: &Path, should_run: bool) {
    if should_run {
        #[cfg(not(test))]
        start_capture_loop(config_dir.to_path_buf());
        // Tests record the start without opening a mic.
        #[cfg(test)]
        {
            let _ = config_dir;
            CAPTURE_RUNNING.store(true, Ordering::SeqCst);
        }
    } else {
        stop_capture_loop();
    }
}

#[cfg(not(test))]
fn find_mic_recorder() -> Option<(&'static str, PathBuf, &'static [&'static str])> {
    let path_env = std::env::var_os("PATH")?;
    let os = std::env::consts::OS;
    for &bin in platform_mic_recorders(os) {
        let exe_name = if cfg!(windows) {
            format!("{bin}.exe")
        } else {
            bin.to_string()
        };
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                if let Some(argv) = platform_mic_argv(os, bin) {
                    return Some((bin, candidate, argv));
                }
            }
        }
    }
    None
}

#[cfg(not(test))]
fn game_muted_now(config_dir: &Path) -> bool {
    OsGameState.game_active() && !load_unlocked(config_dir).is_ok_and(|c| c.allow_in_games)
}

/// Start the continuous 16 kHz mono RAM-only mic capture loop if not running.
/// Automatically yields & wipes RAM whenever `on_battery()`, `VOICE_BUSY`,
/// `game_active && !allow_in_games`, or mic consent revocation occurs.
#[cfg(not(test))]
pub fn start_capture_loop(config_dir: PathBuf) {
    let mut thread_slot = CAPTURE_THREAD.lock().unwrap_or_else(|err| err.into_inner());
    if thread_slot.as_ref().is_some_and(|h| !h.is_finished()) {
        return;
    }
    if let Some(done) = thread_slot.take() {
        let _ = done.join();
    }
    CAPTURE_RUNNING.store(true, Ordering::SeqCst);
    let handle = std::thread::spawn(move || {
        nyx_agent::indexers::power::lower_thread_priority();
        let frame_bytes =
            (nyx_core::voice_turn::RATE as usize * nyx_core::voice_turn::FRAME_MS as usize / 1000)
                * 2;
        while CAPTURE_RUNNING.load(Ordering::SeqCst) {
            if is_voice_busy()
                || nyx_agent::indexers::power::on_battery()
                || game_muted_now(&config_dir)
            {
                clear_audio_buffer();
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
            let Some((_bin, path, argv)) = find_mic_recorder() else {
                // No CLI stream recorder on PATH; WebView push bridge handles capture.
                CAPTURE_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let mut cmd = nyx_core::proc_util::command(path);
            cmd.args(argv)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let Ok(mut child) = cmd.spawn() else {
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            };
            let stdout = child.stdout.take();
            *CAPTURE_CHILD.lock().unwrap_or_else(|err| err.into_inner()) = Some(child);
            let mut backoff_ms = 0u64;
            if let Some(mut stdout) = stdout {
                let mut buf = vec![0u8; frame_bytes];
                while CAPTURE_RUNNING.load(Ordering::SeqCst)
                    && !is_voice_busy()
                    && !nyx_agent::indexers::power::on_battery()
                    && !game_muted_now(&config_dir)
                {
                    match stdout.read_exact(&mut buf) {
                        Ok(()) => {
                            let samples = s16le(&buf);
                            match push_pcm_16k(&config_dir, &samples) {
                                Ok(out)
                                    if matches!(
                                        out.paused_reason,
                                        Some(WakePauseReason::Cooldown)
                                    ) => {}
                                Ok(out)
                                    if matches!(
                                        out.paused_reason,
                                        Some(
                                            WakePauseReason::MicConsentOff
                                                | WakePauseReason::ListenOff
                                                | WakePauseReason::NotArmed
                                        )
                                    ) =>
                                {
                                    CAPTURE_RUNNING.store(false, Ordering::SeqCst);
                                    break;
                                }
                                Ok(out) if out.paused_reason.is_some() => break,
                                Err(_) => {
                                    backoff_ms = 500;
                                    break;
                                }
                                Ok(_) => {}
                            }
                        }
                        Err(_) => {
                            backoff_ms = 500;
                            break;
                        }
                    }
                }
            }
            kill_active_capture_child();
            clear_audio_buffer();
            if backoff_ms > 0 && CAPTURE_RUNNING.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
            }
        }
        clear_audio_buffer();
    });
    *thread_slot = Some(handle);
}

/// Stop any active background mic capture thread and wipe the RAM ring buffer.
pub fn stop_capture_loop() {
    CAPTURE_RUNNING.store(false, Ordering::SeqCst);
    kill_active_capture_child();
    let handle = CAPTURE_THREAD
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .take();
    if let Some(h) = handle {
        if h.thread().id() != std::thread::current().id() {
            let _ = h.join();
        }
    }
    clear_audio_buffer();
}

/// Pause or resume wake matching when open-mic / push-to-talk owns the mic.
/// A listener loaded later picks the flag up when it is built.
pub fn set_voice_busy_flag(busy: bool) {
    let mut slot = LISTENER.lock().unwrap_or_else(|err| err.into_inner());
    VOICE_BUSY.store(busy, Ordering::SeqCst);
    if busy {
        vad_gate().clear_audio();
    }
    if let Some((_, listen)) = slot.as_mut() {
        listen.set_voice_busy(busy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "grokhub-wake-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Fresh listener slot per test process is shared; clear by disarming via act.
        root
    }

    #[test]
    fn consent_arm_feed_and_stop_round_trip() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("round");
        let page = load(&root).unwrap();
        assert!(!page.mic_consent);
        assert!(!page.enabled);
        assert_eq!(page.phase, "off");

        act(&root, Act::SetMicConsent { on: true }).unwrap();
        act(&root, Act::SetEnabled { on: true }).unwrap();
        act(
            &root,
            Act::SetPhrases {
                phrases: vec!["hey cabin".into()],
            },
        )
        .unwrap();
        act(
            &root,
            Act::SetRoutes {
                routes: vec![RouteIn {
                    phrase: "hey cabin".into(),
                    profile_id: "nyx".into(),
                }],
            },
        )
        .unwrap();
        let page = act(&root, Act::Arm).unwrap();
        assert_eq!(page.phase, "armed");

        let hit = feed_local(&root, "Hey cabin, status").unwrap();
        assert_eq!(hit.kind, "start_turn");
        assert_eq!(hit.phrase.as_deref(), Some("hey cabin"));
        // All routes now speak as Nyx; legacy profile IDs are dropped.
        assert_eq!(hit.profile_id.as_deref(), Some(""));
        assert_eq!(hit.phase, "in_turn");

        let stop = feed_local(&root, "that's enough").unwrap();
        assert_eq!(stop.kind, "stop");
        assert_eq!(stop.phase, "armed");

        let busy = act(&root, Act::SetVoiceBusy { busy: true }).unwrap();
        assert!(busy.voice_busy);
        let err = feed_local(&root, "hey cabin").unwrap_err();
        assert!(err.contains("paused") || err.contains("owns the mic"));
        act(&root, Act::SetVoiceBusy { busy: false }).unwrap();
        act(&root, Act::Disarm).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn voice_mode_started_before_wake_loads_still_pauses_wake() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("early-voice");
        // Voice mode takes the mic before the wake listener exists.
        set_voice_busy_flag(true);
        let page = load(&root).unwrap();
        assert!(page.voice_busy);
        act(&root, Act::SetMicConsent { on: true }).unwrap();
        act(&root, Act::SetEnabled { on: true }).unwrap();
        act(
            &root,
            Act::SetPhrases {
                phrases: vec!["hey cabin".into()],
            },
        )
        .unwrap();
        act(&root, Act::Arm).unwrap();
        assert!(feed_local(&root, "hey cabin").is_err());
        set_voice_busy_flag(false);
        let hit = feed_local(&root, "hey cabin").unwrap();
        assert_eq!(hit.kind, "start_turn");
        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enable_without_mic_fails() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("nomic");
        let err = act(&root, Act::SetEnabled { on: true }).unwrap_err();
        assert!(err.contains("mic") || err.contains("Mic"));
        let _ = std::fs::remove_dir_all(&root);
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct FakePower(AtomicBool);

    impl PowerSource for FakePower {
        fn on_battery(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn shell_ring_buffer_vad_gate_respects_consent_busy_battery_and_stays_ram_only() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("vad-gate");
        let power = FakePower(AtomicBool::new(false));
        let speech: Vec<i16> = (0..12_800)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                let env = 0.1 + 0.9 * (2.0 * std::f32::consts::PI * 2.0 * t).sin().abs();
                (7000.0 * env * (2.0 * std::f32::consts::PI * 220.0 * t).sin()) as i16
            })
            .collect();

        // 1. Without consent.mic = true, audio is rejected and KWS never runs.
        let out = push_pcm_with_kws(&root, &speech, &power, |_| panic!("mic consent off"))
            .expect("outcome");
        assert_eq!(out.paused_reason, Some(WakePauseReason::MicConsentOff));
        assert!(!out.kws_ran);
        assert_eq!(out.ring_len, 0);

        // Arm wake listening with consent.mic = true.
        act(&root, Act::SetMicConsent { on: true }).unwrap();
        act(&root, Act::SetEnabled { on: true }).unwrap();
        act(&root, Act::Arm).unwrap();

        // 2. Silence skips KWS and populates the 500 ms RAM ring buffer (8,000 samples).
        let silence = vec![0i16; 16_000];
        let out = push_pcm_with_kws(&root, &silence, &power, |_| panic!("silence skips KWS"))
            .expect("silence");
        assert!(!out.kws_ran);
        assert_eq!(out.ring_len, nyx_core::voice_turn::PRE_ROLL_SAMPLES);

        // 3. On battery pauses capture, wipes RAM ring buffer, and skips KWS.
        power.0.store(true, Ordering::SeqCst);
        let out = push_pcm_with_kws(&root, &speech, &power, |_| panic!("paused on battery"))
            .expect("battery");
        assert_eq!(out.paused_reason, Some(WakePauseReason::OnBattery));
        assert_eq!(out.ring_len, 0);
        power.0.store(false, Ordering::SeqCst);

        // 4. voice_busy pauses capture, wipes RAM ring buffer, and skips KWS.
        act(&root, Act::SetVoiceBusy { busy: true }).unwrap();
        let out = push_pcm_with_kws(&root, &speech, &power, |_| {
            panic!("paused while voice busy")
        })
        .expect("busy");
        assert_eq!(out.paused_reason, Some(WakePauseReason::VoiceBusy));
        assert_eq!(out.ring_len, 0);
        act(&root, Act::SetVoiceBusy { busy: false }).unwrap();

        // 5. Quiet pre-roll + voiced onset preserves 500 ms pre-roll and triggers turn.
        let preroll = vec![12i16; nyx_core::voice_turn::PRE_ROLL_SAMPLES];
        let _ = push_pcm_with_kws(&root, &preroll, &power, |_| None).unwrap();
        let mut saw_preroll = false;
        let out = push_pcm_with_kws(&root, &speech, &power, |audio| {
            saw_preroll = audio.len() >= nyx_core::voice_turn::PRE_ROLL_SAMPLES
                && audio
                    .windows(preroll.len())
                    .any(|w| w == preroll.as_slice());
            Some("hey loadout".into())
        })
        .unwrap();
        assert!(out.kws_ran);
        assert!(saw_preroll, "500 ms pre-roll must reach KWS");
        assert_eq!(out.feed.kind, "start_turn");

        // 6. Strictly RAM-only: no audio/wav files written to config_dir.
        let entries: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["wake_word.json".to_string()]);

        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    struct FakeGame(AtomicBool);

    impl GameStateSource for FakeGame {
        fn game_active(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[derive(Debug, Clone)]
    struct NonCommercialKws;

    impl AcousticKwsEngine for NonCommercialKws {
        fn license(&self) -> &'static str {
            "CC-BY-NC-4.0"
        }

        fn spot(
            &mut self,
            _voiced_16k: &[i16],
            _phrases: &[String],
        ) -> Option<nyx_core::KwsCandidate> {
            None
        }

        fn verify(
            &mut self,
            _voiced_16k: &[i16],
            _candidate: &nyx_core::KwsCandidate,
        ) -> Option<nyx_core::KwsVerification> {
            None
        }

        fn clone_box(&self) -> Box<dyn AcousticKwsEngine> {
            Box::new(self.clone())
        }
    }

    #[test]
    fn shell_acoustic_kws_dual_gate_cooldown_and_game_mute() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("kws-guards");
        let power = FakePower(AtomicBool::new(false));
        let game = FakeGame(AtomicBool::new(false));

        // Reject non-permissive weights.
        assert!(set_kws_engine(Box::new(NonCommercialKws)).is_err());

        act(&root, Act::SetMicConsent { on: true }).unwrap();
        act(&root, Act::SetEnabled { on: true }).unwrap();
        act(
            &root,
            Act::SetPhrases {
                phrases: vec!["hey nyx".into()],
            },
        )
        .unwrap();
        act(&root, Act::Arm).unwrap();

        let speech: Vec<i16> = (0..4_000) // 250 ms
            .map(|i| {
                let t = i as f32 / 16_000.0;
                let env = 0.1 + 0.9 * (2.0 * std::f32::consts::PI * 2.0 * t).sin().abs();
                (7000.0 * env * (2.0 * std::f32::consts::PI * 220.0 * t).sin()) as i16
            })
            .collect();
        let mut engine = LocalAcousticKws::new();
        engine.register_template("hey nyx", &speech);
        let preroll = vec![10i16; nyx_core::voice_turn::PRE_ROLL_SAMPLES];

        // 1. game = true mutes trigger by default.
        game.0.store(true, Ordering::SeqCst);
        let out = push_pcm_acoustic_with(&root, &speech, 1_000, &power, &game, &mut engine)
            .expect("game mute");
        assert_eq!(out.paused_reason, Some(WakePauseReason::GameActive));
        assert_eq!(out.ring_len, 0);

        // 2. Game ends -> custom wake phrase triggers start_turn.
        game.0.store(false, Ordering::SeqCst);
        let _ = push_pcm_acoustic_with(&root, &preroll, 1_500, &power, &game, &mut engine)
            .expect("preroll");
        let out = push_pcm_acoustic_with(&root, &speech, 2_000, &power, &game, &mut engine)
            .expect("wake trigger");
        assert_eq!(out.feed.kind, "start_turn");
        assert_eq!(out.feed.phrase.as_deref(), Some("hey nyx"));

        // 3. Re-arm within 1.5 s cooldown (t=2_500) -> suppressed.
        act(&root, Act::Disarm).unwrap();
        act(&root, Act::Arm).unwrap();
        let out = push_pcm_acoustic_with(&root, &speech, 2_500, &power, &game, &mut engine)
            .expect("cooldown");
        assert_eq!(out.paused_reason, Some(WakePauseReason::Cooldown));

        // 4. Opt-in allow_in_games = true + after cooldown (t=3_600) -> triggers even with game = true.
        let page = act(&root, Act::SetAllowInGames { on: true }).unwrap();
        assert!(page.allow_in_games);
        game.0.store(true, Ordering::SeqCst);
        let _ = push_pcm_acoustic_with(&root, &preroll, 3_550, &power, &game, &mut engine)
            .expect("preroll 2");
        let out = push_pcm_acoustic_with(&root, &speech, 3_600, &power, &game, &mut engine)
            .expect("allowed in game");
        assert_eq!(out.feed.kind, "start_turn");
        assert_eq!(out.feed.phase, "in_turn");
        assert!(!snapshot_pre_roll().is_empty());

        let finished = end_turn(&root).unwrap();
        assert_eq!(finished.phase, "armed");

        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    fn save_listening_on(root: &std::path::Path) {
        act(root, Act::SetMicConsent { on: true }).unwrap();
        act(root, Act::SetEnabled { on: true }).unwrap();
        act(
            root,
            Act::SetPhrases {
                phrases: vec!["hey cabin".into()],
            },
        )
        .unwrap();
    }

    #[test]
    fn startup_arms_when_listening_was_left_on() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("startup-arm");
        save_listening_on(&root);
        reset_listener();
        let page = load(&root).unwrap();
        assert!(page.mic_consent);
        assert!(page.enabled);
        assert_eq!(page.phase, "armed");
        let hit = feed_local(&root, "hey cabin").unwrap();
        assert_eq!(hit.kind, "start_turn");
        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_listens_until_a_detector_is_installed() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("no-detector");
        save_listening_on(&root);
        assert!(!CAPTURE_RUNNING.load(Ordering::SeqCst));
        reset_listener();
        let page = load(&root).unwrap();
        assert!(page.mic_consent && page.enabled, "saved choices are kept");
        assert_eq!((page.available, page.listening_active), (false, false));
        assert!(!CAPTURE_RUNNING.load(Ordering::SeqCst));
        assert!(set_kws_engine(Box::new(NonCommercialKws)).is_err());
        assert!(!load(&root).unwrap().available);

        set_kws_hook(Some(Box::new(|_| None)));
        let page = load(&root).unwrap();
        let live = !OsPower.on_battery() && !OsGameState.game_active();
        assert_eq!((page.available, page.listening_active), (true, live));
        assert!(CAPTURE_RUNNING.load(Ordering::SeqCst));
        set_kws_hook(None);
        assert!(!load(&root).unwrap().available);
        assert!(!CAPTURE_RUNNING.load(Ordering::SeqCst));

        set_kws_engine(Box::new(LocalAcousticKws::new())).unwrap();
        assert!(load(&root).unwrap().available);
        assert!(CAPTURE_RUNNING.load(Ordering::SeqCst));
        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_stays_off_without_mic_consent() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("startup-nomic");
        let page = load(&root).unwrap();
        assert!(!page.mic_consent);
        assert!(!page.enabled);
        assert_eq!(page.phase, "off");
        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enabling_listen_arms_in_the_same_step() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("enable-arms");
        act(&root, Act::SetMicConsent { on: true }).unwrap();
        let page = act(&root, Act::SetEnabled { on: true }).unwrap();
        assert!(page.enabled);
        assert_eq!(page.phase, "armed");
        let hit = feed_local(&root, "hey loadout").unwrap();
        assert_eq!(hit.kind, "start_turn");
        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stop_arming_pauses_for_this_session_only() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("session-pause");
        act(&root, Act::SetMicConsent { on: true }).unwrap();
        let armed = act(&root, Act::SetEnabled { on: true }).unwrap();
        assert_eq!(armed.phase, "armed");
        let paused = act(&root, Act::Disarm).unwrap();
        assert!(paused.enabled);
        assert_eq!(paused.phase, "off");
        let still_paused = load(&root).unwrap();
        assert_eq!(still_paused.phase, "off");
        reset_listener();
        let restarted = load(&root).unwrap();
        assert_eq!(restarted.phase, "armed");
        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn turning_listen_off_disarms_and_wipes_ram_audio() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_listener();
        let root = temp_config("disable-wipe");
        act(&root, Act::SetMicConsent { on: true }).unwrap();
        let armed = act(&root, Act::SetEnabled { on: true }).unwrap();
        assert_eq!(armed.phase, "armed");
        let speech: Vec<i16> = (0..8_000).map(|i| ((i % 200) as i16) - 100).collect();
        let power = FakePower(AtomicBool::new(false));
        let _ = push_pcm_with_kws(&root, &speech, &power, |_| None).unwrap();
        assert!(vad_gate().ring_len() > 0);
        let off = act(&root, Act::SetEnabled { on: false }).unwrap();
        assert!(!off.enabled);
        assert_eq!(off.phase, "off");
        assert_eq!(vad_gate().ring_len(), 0);
        reset_listener();
        let _ = std::fs::remove_dir_all(&root);
    }
}
