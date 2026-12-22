//! Always-listening on-device wake word (Order 970).
//!
//! Mic stay opt-in. Matching runs on local transcripts only — no cloud wake
//! listening. Complements push-to-talk and open-mic; does not replace them.

use serde::{Deserialize, Serialize};

use crate::voice_engine::is_permissive_kws_license;
use crate::voice_turn::{
    dbfs, PcmRingBuffer, SileroVadBackend, TurnDetector, TurnEvent, VadStats, PRE_ROLL_SAMPLES,
    RATE,
};

/// Refuse enable / feed until the person allows the mic for wake word.
pub const MIC_OFF: &str =
    "Wake word mic is off. Allow the mic for wake word in Settings → Local AI, then try again.";
/// Refuse enable when the feature toggle is off.
pub const LISTEN_OFF: &str = "Wake word listening is off.";
/// Refuse feed while push-to-talk or open-mic owns the mic.
pub const VOICE_BUSY: &str = "Wake word is paused while voice mode or push-to-talk owns the mic.";
/// Pause always-on capture while running on battery.
pub const BATTERY_PAUSED: &str = "Wake word listening is paused while running on battery.";
/// Mute always-on wake trigger while a game or exclusive fullscreen app runs.
pub const GAME_MUTED: &str = "Wake word listening is muted while a game is running.";
/// Refractory cooldown after a wake trigger (1.5 seconds).
pub const WAKE_COOLDOWN_MS: u64 = 1_500;
/// Stage-1 acoustic keyword-spotter confidence threshold.
pub const KWS_STAGE1_THRESHOLD: f32 = 0.60;
/// Stage-2 post-VAD verification confidence threshold.
pub const KWS_STAGE2_THRESHOLD: f32 = 0.70;
/// Empty phrase list after normalize.
pub const NO_PHRASES: &str = "Add at least one wake phrase.";

/// Cap on open-vocabulary wake phrases.
pub const MAX_PHRASES: usize = 32;
/// Cap on profile routes.
pub const MAX_ROUTES: usize = 32;
/// Cap on hands-free stop phrases.
pub const MAX_STOP: usize = 16;
/// Max UTF-8 bytes kept per phrase after trim.
pub const PHRASE_MAX: usize = 64;

/// Built-in wake phrases when the saved list is empty.
pub const DEFAULT_PHRASES: &[&str] = &["hey loadout", "hey grok"];
/// Built-in hands-free stop phrases.
pub const DEFAULT_STOP: &[&str] = &["stop listening", "that's enough", "cancel"];

/// Explicit mic grant for always-listen. Starts off; only a user click turns it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WakeConsent {
    #[serde(default)]
    pub mic: bool,
}

/// One open-vocabulary phrase → personality / voice profile id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeRoute {
    pub phrase: String,
    /// Always empty: Nyx is the only voice. A personality id an older build
    /// saved reads as empty, and the next save writes it that way.
    #[serde(default, skip_deserializing)]
    pub profile_id: String,
}

/// Saved wake-word preferences under the cabin config dir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WakeConfig {
    #[serde(default)]
    pub consent: WakeConsent,
    /// Always-listen toggle. Needs [`WakeConsent::mic`] before it can arm.
    #[serde(default)]
    pub enabled: bool,
    /// Open-vocabulary wake phrases. Empty means the built-in defaults.
    #[serde(default)]
    pub phrases: Vec<String>,
    /// Phrase → profile routes. Unmatched wakes use [`WakeConfig::default_profile`].
    #[serde(default)]
    pub routes: Vec<WakeRoute>,
    /// Hands-free stop phrases while a wake-started turn is live.
    #[serde(default)]
    pub stop_phrases: Vec<String>,
    /// Always empty (Nyx), like [`WakeRoute::profile_id`].
    #[serde(default, skip_deserializing)]
    pub default_profile: String,
    /// Opt-in to keep wake listening active while a game / fullscreen app runs.
    /// Defaults to false (auto-muted in games).
    #[serde(default)]
    pub allow_in_games: bool,
}

/// What feeding a local transcript did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeAction {
    None,
    /// A wake phrase matched; start a turn without a button press.
    StartTurn {
        phrase: String,
        profile_id: String,
    },
    /// A stop phrase matched during a wake-started turn.
    Stop,
}

/// Listener phase. Pure — the shell owns the mic and on-device STT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WakePhase {
    #[default]
    Off,
    /// Consent + enabled; waiting for a wake phrase on local transcripts.
    Armed,
    /// A wake started a turn; listening for hands-free stop.
    InTurn,
}

/// On-device wake listener. The shell feeds **local** transcript snippets only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeListener {
    pub config: WakeConfig,
    phase: WakePhase,
    /// Push-to-talk or open-mic currently owns the mic.
    voice_busy: bool,
}

impl Default for WakeListener {
    fn default() -> Self {
        Self::new(WakeConfig::default())
    }
}

impl WakeListener {
    pub fn new(config: WakeConfig) -> Self {
        Self {
            config,
            phase: WakePhase::Off,
            voice_busy: false,
        }
    }

    pub fn phase(&self) -> WakePhase {
        self.phase
    }

    pub fn voice_busy(&self) -> bool {
        self.voice_busy
    }

    /// Mark whether open-mic / push-to-talk owns the mic. Wake pauses while busy.
    pub fn set_voice_busy(&mut self, busy: bool) {
        self.voice_busy = busy;
        if busy && self.phase == WakePhase::Armed {
            // Stay enabled in config; just stop matching until voice releases.
        }
    }

    /// Arm always-listen. Needs mic consent and the enabled toggle.
    pub fn arm(&mut self) -> Result<(), &'static str> {
        if !self.config.consent.mic {
            return Err(MIC_OFF);
        }
        if !self.config.enabled {
            return Err(LISTEN_OFF);
        }
        if effective_phrases(&self.config).is_empty() {
            return Err(NO_PHRASES);
        }
        self.phase = WakePhase::Armed;
        Ok(())
    }

    /// Disarm without clearing consent or phrases.
    pub fn disarm(&mut self) {
        self.phase = WakePhase::Off;
    }

    /// After a StartTurn was acted on, mark the turn live for stop phrases.
    pub fn mark_in_turn(&mut self) {
        if self.phase == WakePhase::Armed || self.phase == WakePhase::InTurn {
            self.phase = WakePhase::InTurn;
        }
    }

    /// Return from [`WakePhase::InTurn`] back to [`WakePhase::Armed`] once the
    /// hands-free turn finishes or is cancelled, provided mic consent and
    /// listening remain enabled.
    pub fn finish_turn(&mut self) {
        if self.phase == WakePhase::InTurn {
            if self.config.consent.mic
                && self.config.enabled
                && !effective_phrases(&self.config).is_empty()
            {
                self.phase = WakePhase::Armed;
            } else {
                self.phase = WakePhase::Off;
            }
        }
    }

    /// Feed one **on-device** transcript snippet. Cloud STT must never call this.
    pub fn feed(&mut self, text: &str) -> Result<WakeAction, &'static str> {
        self.feed_local(text)
    }

    /// Feed one **on-device** transcript snippet. Cloud STT must never call this.
    pub fn feed_local(&mut self, text: &str) -> Result<WakeAction, &'static str> {
        if !self.config.consent.mic {
            return Err(MIC_OFF);
        }
        if !self.config.enabled {
            return Err(LISTEN_OFF);
        }
        if self.voice_busy {
            return Err(VOICE_BUSY);
        }
        match self.phase {
            WakePhase::Off => Ok(WakeAction::None),
            WakePhase::Armed => {
                if let Some(phrase) = match_phrase(text, &effective_phrases(&self.config)) {
                    let profile_id = route_profile(&self.config, &phrase);
                    self.phase = WakePhase::InTurn;
                    Ok(WakeAction::StartTurn { phrase, profile_id })
                } else {
                    Ok(WakeAction::None)
                }
            }
            WakePhase::InTurn => {
                if match_phrase(text, &effective_stop(&self.config)).is_some() {
                    self.phase = WakePhase::Armed;
                    Ok(WakeAction::Stop)
                } else {
                    Ok(WakeAction::None)
                }
            }
        }
    }
}

/// Why continuous always-on wake capture is paused right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakePauseReason {
    MicConsentOff,
    ListenOff,
    NotArmed,
    VoiceBusy,
    OnBattery,
    GameActive,
    Cooldown,
}

/// Stage-1 acoustic keyword spotting candidate (pre-verification).
#[derive(Debug, Clone, PartialEq)]
pub struct KwsCandidate {
    pub phrase: String,
    pub acoustic_score: f32,
    pub transcript: Option<String>,
    pub license: &'static str,
}

/// Stage-2 post-VAD verification outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct KwsVerification {
    pub verify_score: f32,
    pub transcript: String,
    pub license: &'static str,
}

/// Dual-gate confidence thresholds & refractory cooldown settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DualGateConfig {
    pub stage1_threshold: f32,
    pub stage2_threshold: f32,
    pub cooldown_ms: u64,
}

impl Default for DualGateConfig {
    fn default() -> Self {
        Self {
            stage1_threshold: KWS_STAGE1_THRESHOLD,
            stage2_threshold: KWS_STAGE2_THRESHOLD,
            cooldown_ms: WAKE_COOLDOWN_MS,
        }
    }
}

/// Pluggable on-device acoustic keyword-spotting + post-VAD verification engine.
/// Every implementation must declare a permissive redistributable license
/// validated via [`is_permissive_kws_license`].
pub trait AcousticKwsEngine: Send + std::fmt::Debug {
    fn license(&self) -> &'static str;
    fn spot(&mut self, voiced_16k: &[i16], phrases: &[String]) -> Option<KwsCandidate>;
    fn verify(&mut self, voiced_16k: &[i16], candidate: &KwsCandidate) -> Option<KwsVerification>;
    fn clone_box(&self) -> Box<dyn AcousticKwsEngine>;
}

impl Clone for Box<dyn AcousticKwsEngine> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

/// Pure-Rust permissive (`MIT`) acoustic envelope + ZCR template spotter/verifier
/// for custom phrases when external `sherpa-onnx` KWS/Parakeet assets aren't
/// installed. Rejects steady fans and unmatched background speech.
#[derive(Debug, Clone, Default)]
pub struct LocalAcousticKws {
    templates: Vec<(String, Vec<f32>)>,
}

impl LocalAcousticKws {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enroll a custom wake/stop phrase template from 16 kHz mono audio.
    pub fn register_template(&mut self, phrase: &str, samples_16k: &[i16]) {
        let norm = normalize_phrase(phrase);
        if norm.is_empty() {
            return;
        }
        let feat = acoustic_envelope(samples_16k);
        if feat.is_empty() {
            return;
        }
        if let Some(slot) = self.templates.iter_mut().find(|(p, _)| p == &norm) {
            slot.1 = feat;
        } else {
            self.templates.push((norm, feat));
        }
    }

    fn best_match(&self, voiced_16k: &[i16], phrases: &[String]) -> Option<(String, f32)> {
        if voiced_16k.len() < (RATE as usize / 10) {
            return None;
        }
        // Reject steady machine hum / fan noise (flat temporal modulation).
        let (mod_score, zcr) = modulation_and_zcr(voiced_16k);
        if mod_score < 0.15 || zcr > 0.35 {
            return None;
        }
        let feat = acoustic_envelope(voiced_16k);
        if feat.is_empty() {
            return None;
        }
        let mut best: Option<(String, f32)> = None;
        for target in phrases {
            let norm = normalize_phrase(target);
            if let Some((_, tmpl)) = self.templates.iter().find(|(p, _)| p == &norm) {
                let sim = envelope_similarity(&feat, tmpl);
                if best.as_ref().is_none_or(|(_, s)| sim > *s) {
                    best = Some((norm, sim));
                }
            }
        }
        best
    }
}

impl AcousticKwsEngine for LocalAcousticKws {
    fn license(&self) -> &'static str {
        "MIT"
    }

    fn spot(&mut self, voiced_16k: &[i16], phrases: &[String]) -> Option<KwsCandidate> {
        let (phrase, score) = self.best_match(voiced_16k, phrases)?;
        Some(KwsCandidate {
            phrase: phrase.clone(),
            acoustic_score: score,
            transcript: Some(phrase),
            license: "MIT",
        })
    }

    fn verify(&mut self, voiced_16k: &[i16], candidate: &KwsCandidate) -> Option<KwsVerification> {
        // Post-VAD second-stage check verifies active speech modulation, non-noise ZCR,
        // and sustained similarity above Stage-2 threshold.
        let (mod_score, zcr) = modulation_and_zcr(voiced_16k);
        if mod_score < 0.18 || zcr > 0.32 {
            return None;
        }
        let feat = acoustic_envelope(voiced_16k);
        let tmpl = self
            .templates
            .iter()
            .find(|(p, _)| p == &candidate.phrase)
            .map(|(_, t)| t)?;
        let sim = envelope_similarity(&feat, tmpl);
        let verify_score = (0.7 * sim + 0.3 * mod_score.min(1.0)).clamp(0.0, 1.0);
        Some(KwsVerification {
            verify_score,
            transcript: candidate
                .transcript
                .clone()
                .unwrap_or_else(|| candidate.phrase.clone()),
            license: "MIT",
        })
    }

    fn clone_box(&self) -> Box<dyn AcousticKwsEngine> {
        Box::new(self.clone())
    }
}

fn acoustic_envelope(samples: &[i16]) -> Vec<f32> {
    let win = (RATE as usize * 20) / 1000; // 20 ms frames
    let mut env = Vec::new();
    for chunk in samples.chunks_exact(win) {
        let db = dbfs(chunk);
        // Only keep frames above background floor so leading pre-roll silence
        // does not dominate template shape.
        if db >= -55.0 {
            env.push(((db + 60.0) / 60.0).clamp(0.0, 1.0));
        }
    }
    if env.is_empty() {
        return env;
    }
    let norm = env.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for x in &mut env {
            *x /= norm;
        }
    }
    env
}

fn envelope_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    // Resample `a` to `b.len()` with linear interpolation and compute cosine similarity.
    let n = b.len();
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (i, &bv) in b.iter().enumerate() {
        let pos = if n <= 1 {
            0.0
        } else {
            i as f32 * (a.len().saturating_sub(1) as f32) / (n - 1) as f32
        };
        let lo = (pos as usize).min(a.len() - 1);
        let hi = (lo + 1).min(a.len() - 1);
        let frac = pos - lo as f32;
        let av = a[lo] + (a[hi] - a[lo]) * frac;
        dot += av * bv;
        na += av * av;
        nb += bv * bv;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= 1e-6 {
        0.0
    } else {
        (dot / denom).clamp(0.0, 1.0)
    }
}

fn modulation_and_zcr(samples: &[i16]) -> (f32, f32) {
    let win = (RATE as usize * 20) / 1000;
    let mut dbs = Vec::new();
    for chunk in samples.chunks_exact(win) {
        let db = dbfs(chunk);
        if db >= -55.0 {
            dbs.push(db);
        }
    }
    let mod_score = if dbs.len() < 2 {
        0.0
    } else {
        let min_db = dbs.iter().copied().fold(f32::INFINITY, f32::min);
        let max_db = dbs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        ((max_db - min_db) / 15.0).clamp(0.0, 1.0)
    };
    let mut zc = 0usize;
    for pair in samples.windows(2) {
        if (pair[0] >= 0) != (pair[1] >= 0) {
            zc += 1;
        }
    }
    let zcr = zc as f32 / samples.len().max(1) as f32;
    (mod_score, zcr)
}

/// Result of pushing one 16 kHz mono audio block into [`WakeVadGate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeGateStep {
    /// Capture is paused; RAM ring buffer was wiped and KWS did not run.
    Paused(WakePauseReason),
    /// Non-speech / waiting or un-matched voiced audio (no wake action yet).
    Listening { kws_ran: bool },
    /// Downstream local KWS + wake matcher produced a turn transition.
    Action {
        action: WakeAction,
        /// Number of 16 kHz pre-roll + utterance samples delivered to KWS.
        audio_len: usize,
    },
}

/// Strictly RAM-only continuous 16 kHz mono ring buffer + Silero VAD v5 gate
/// for always-on wake listening.
///
/// Guarantees:
/// - Keeps up to [`crate::voice_turn::PRE_ROLL_MS`] (500 ms = 8,000 samples)
///   of 16 kHz mono audio in RAM only (zero disk writes, zero network I/O).
/// - Skips downstream KWS whenever Silero VAD / [`TurnDetector`] reports
///   silence or non-speech noise.
/// - Immediately wipes the RAM ring buffer and pauses capture whenever
///   `consent.mic == false`, `enabled == false`, `phase == Off`, `voice_busy`,
///   or `on_battery == true`.
#[derive(Debug, Clone)]
pub struct WakeVadGate {
    ring: PcmRingBuffer,
    detector: TurnDetector,
    on_battery: bool,
    game_active: bool,
    turn_matched: bool,
    kws_invocations: u64,
    samples_seen: u64,
    voiced_events: u64,
    last_trigger_ms: Option<u64>,
    false_wake_rejections: u64,
    cooldown_rejections: u64,
    dual_gate: DualGateConfig,
}

impl Default for WakeVadGate {
    fn default() -> Self {
        Self::new()
    }
}

impl WakeVadGate {
    pub fn new() -> Self {
        Self {
            ring: PcmRingBuffer::pre_roll(),
            detector: TurnDetector::new(),
            on_battery: false,
            game_active: false,
            turn_matched: false,
            kws_invocations: 0,
            samples_seen: 0,
            voiced_events: 0,
            last_trigger_ms: None,
            false_wake_rejections: 0,
            cooldown_rejections: 0,
            dual_gate: DualGateConfig::default(),
        }
    }

    /// Construct with an explicit Silero VAD v5 inference backend.
    pub fn with_silero_backend(backend: Box<dyn SileroVadBackend>) -> Self {
        Self {
            detector: TurnDetector::with_silero_backend(backend),
            ..Self::new()
        }
    }

    pub fn set_silero_backend(&mut self, backend: Option<Box<dyn SileroVadBackend>>) {
        self.detector.set_silero_backend(backend);
    }

    pub fn on_battery(&self) -> bool {
        self.on_battery
    }

    /// Update battery state. Entering battery mode wipes any buffered audio.
    pub fn set_on_battery(&mut self, on_battery: bool) {
        self.on_battery = on_battery;
        if on_battery {
            self.clear_audio();
        }
    }

    pub fn game_active(&self) -> bool {
        self.game_active
    }

    /// Update foreground/running game state (`local_governor` / `game_watch`).
    pub fn set_game_active(&mut self, active: bool) {
        self.game_active = active;
    }

    pub fn dual_gate(&self) -> DualGateConfig {
        self.dual_gate
    }

    pub fn set_dual_gate(&mut self, cfg: DualGateConfig) {
        self.dual_gate = cfg;
    }

    pub fn last_trigger_ms(&self) -> Option<u64> {
        self.last_trigger_ms
    }

    pub fn false_wake_rejections(&self) -> u64 {
        self.false_wake_rejections
    }

    pub fn cooldown_rejections(&self) -> u64 {
        self.cooldown_rejections
    }

    pub fn in_cooldown(&self, now_ms: u64) -> bool {
        self.last_trigger_ms
            .is_some_and(|t| now_ms.saturating_sub(t) < self.dual_gate.cooldown_ms)
    }

    /// Return the exact reason capture is paused, or `None` when active.
    pub fn pause_reason(&self, listen: &WakeListener) -> Option<WakePauseReason> {
        if !listen.config.consent.mic {
            return Some(WakePauseReason::MicConsentOff);
        }
        if !listen.config.enabled {
            return Some(WakePauseReason::ListenOff);
        }
        if listen.phase() == WakePhase::Off {
            return Some(WakePauseReason::NotArmed);
        }
        if listen.voice_busy() {
            return Some(WakePauseReason::VoiceBusy);
        }
        if self.on_battery {
            return Some(WakePauseReason::OnBattery);
        }
        if self.game_active && !listen.config.allow_in_games {
            return Some(WakePauseReason::GameActive);
        }
        None
    }

    pub fn can_capture(&self, listen: &WakeListener) -> bool {
        self.pause_reason(listen).is_none()
    }

    /// Wipe all buffered audio in RAM and reset VAD/turn state.
    pub fn clear_audio(&mut self) {
        self.ring.clear();
        self.detector.clear();
        self.turn_matched = false;
    }

    pub fn ring_len(&self) -> usize {
        self.ring.len()
    }

    pub fn ring_capacity(&self) -> usize {
        self.ring.capacity()
    }

    pub fn ring_snapshot(&self) -> Vec<i16> {
        self.ring.snapshot()
    }

    pub fn kws_invocations(&self) -> u64 {
        self.kws_invocations
    }

    pub fn samples_seen(&self) -> u64 {
        self.samples_seen
    }

    pub fn voiced_events(&self) -> u64 {
        self.voiced_events
    }

    pub fn vad_stats(&self) -> VadStats {
        self.detector.vad_stats()
    }

    pub fn last_vad_prob(&self) -> f32 {
        self.detector.last_vad_prob()
    }

    /// Snapshot of the RAM-only 500 ms pre-roll ring buffer.
    pub fn pre_roll_samples(&self) -> Vec<i16> {
        self.ring.snapshot()
    }

    /// Best-available pre-roll + speech snapshot for wake-to-turn splicing.
    pub fn turn_or_pre_roll(&self) -> Vec<i16> {
        let turn = self.detector.turn_audio_snapshot();
        if turn.len() >= PRE_ROLL_SAMPLES {
            turn
        } else {
            self.ring.snapshot()
        }
    }

    /// Push a block of 16 kHz mono PCM samples. Downstream `run_kws` is invoked
    /// **only** on voiced onset / voiced utterance frames (with the 500 ms
    /// pre-roll preserved at the front of the slice).
    pub fn push_16k_mono<F>(
        &mut self,
        listen: &mut WakeListener,
        samples: &[i16],
        mut run_kws: F,
    ) -> WakeGateStep
    where
        F: FnMut(&[i16]) -> Option<String>,
    {
        if let Some(reason) = self.pause_reason(listen) {
            self.clear_audio();
            return WakeGateStep::Paused(reason);
        }
        if samples.is_empty() {
            return WakeGateStep::Listening { kws_ran: false };
        }
        self.samples_seen = self.samples_seen.saturating_add(samples.len() as u64);
        self.ring.push(samples);

        let events = self.detector.push(samples);
        let mut kws_ran = false;
        let mut speech_started = false;
        let mut ended_turn: Option<Vec<i16>> = None;

        for ev in events {
            match ev {
                TurnEvent::SpeechStarted => {
                    speech_started = true;
                    self.voiced_events = self.voiced_events.saturating_add(1);
                    self.turn_matched = false;
                }
                TurnEvent::TurnEnded(turn) => {
                    ended_turn = Some(turn);
                }
                TurnEvent::CheckIn | TurnEvent::AutoPause => {}
            }
        }

        // Helper closure to run local KWS on voiced audio (pre-roll included).
        let mut try_kws = |audio: &[i16]| -> Option<WakeAction> {
            self.kws_invocations = self.kws_invocations.saturating_add(1);
            kws_ran = true;
            let text = run_kws(audio)?;
            match listen.feed_local(&text) {
                Ok(action) if action != WakeAction::None => Some(action),
                _ => None,
            }
        };

        if speech_started && !self.turn_matched {
            let mut audio = self.detector.turn_audio_snapshot();
            if audio.len() < PRE_ROLL_SAMPLES && !self.ring.is_empty() {
                audio = self.ring.snapshot();
            }
            if let Some(action) = try_kws(&audio) {
                self.turn_matched = true;
                return WakeGateStep::Action {
                    action,
                    audio_len: audio.len(),
                };
            }
        }

        if let Some(turn) = ended_turn {
            let was_matched = std::mem::take(&mut self.turn_matched);
            if !was_matched {
                if let Some(action) = try_kws(&turn) {
                    return WakeGateStep::Action {
                        action,
                        audio_len: turn.len(),
                    };
                }
            }
        }

        WakeGateStep::Listening { kws_ran }
    }

    /// Push 16 kHz mono PCM through the VAD gate, then run two-stage
    /// permissive acoustic KWS (`spot` -> `verify`), dual-gate threshold check,
    /// `1.5 s` refractory cooldown, and [`WakeListener::feed`].
    pub fn push_acoustic_at(
        &mut self,
        listen: &mut WakeListener,
        samples: &[i16],
        now_ms: u64,
        engine: &mut dyn AcousticKwsEngine,
    ) -> WakeGateStep {
        if let Some(reason) = self.pause_reason(listen) {
            self.clear_audio();
            return WakeGateStep::Paused(reason);
        }
        if !is_permissive_kws_license(engine.license()) {
            self.clear_audio();
            return WakeGateStep::Listening { kws_ran: false };
        }
        if self.in_cooldown(now_ms) {
            self.cooldown_rejections = self.cooldown_rejections.saturating_add(1);
            self.clear_audio();
            return WakeGateStep::Paused(WakePauseReason::Cooldown);
        }
        if samples.is_empty() {
            return WakeGateStep::Listening { kws_ran: false };
        }

        let targets = match listen.phase() {
            WakePhase::Armed => effective_phrases(&listen.config),
            WakePhase::InTurn => effective_stop(&listen.config),
            WakePhase::Off => return WakeGateStep::Paused(WakePauseReason::NotArmed),
        };
        let dual_gate = self.dual_gate;
        let mut rejected_false_wake = false;
        let mut triggered = false;

        let step = self.push_16k_mono(listen, samples, |audio| {
            let cand = engine.spot(audio, &targets)?;
            if !is_permissive_kws_license(cand.license)
                || cand.acoustic_score < dual_gate.stage1_threshold
            {
                rejected_false_wake = true;
                return None;
            }
            let ver = engine.verify(audio, &cand)?;
            if !is_permissive_kws_license(ver.license)
                || ver.verify_score < dual_gate.stage2_threshold
                || match_phrase(&ver.transcript, &targets).is_none()
            {
                rejected_false_wake = true;
                return None;
            }
            triggered = true;
            Some(ver.transcript)
        });

        if rejected_false_wake {
            self.false_wake_rejections = self.false_wake_rejections.saturating_add(1);
        }
        if matches!(step, WakeGateStep::Action { .. }) || triggered {
            self.last_trigger_ms = Some(now_ms);
        }
        step
    }
}

/// Toggle whether always-listen stays active while a game or fullscreen app runs.
pub fn set_allow_in_games(cfg: &mut WakeConfig, on: bool) {
    cfg.allow_in_games = on;
}

/// Turn mic consent on or off. Call only from a user click path.
pub fn set_mic_consent(cfg: &mut WakeConfig, on: bool) {
    cfg.consent.mic = on;
    if !on {
        cfg.enabled = false;
    }
}

/// Turn always-listen on or off. Needs mic consent to enable.
pub fn set_enabled(cfg: &mut WakeConfig, on: bool) -> Result<(), &'static str> {
    if on && !cfg.consent.mic {
        return Err(MIC_OFF);
    }
    cfg.enabled = on;
    Ok(())
}

/// Replace the open-vocabulary wake phrase list (normalized, capped).
pub fn set_phrases(cfg: &mut WakeConfig, phrases: &[String]) {
    cfg.phrases = normalize_list(phrases, MAX_PHRASES);
}

/// Replace hands-free stop phrases (normalized, capped).
pub fn set_stop_phrases(cfg: &mut WakeConfig, phrases: &[String]) {
    cfg.stop_phrases = normalize_list(phrases, MAX_STOP);
}

/// Replace phrase routes (normalized triggers, capped). Every route speaks as
/// Nyx, so a profile id is dropped.
pub fn set_routes(cfg: &mut WakeConfig, routes: &[WakeRoute]) {
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for route in routes {
        let phrase = normalize_phrase(&route.phrase);
        if phrase.is_empty() || phrase.len() > PHRASE_MAX {
            continue;
        }
        if seen.iter().any(|s: &String| s == &phrase) {
            continue;
        }
        seen.push(phrase.clone());
        out.push(WakeRoute {
            phrase,
            profile_id: String::new(),
        });
        if out.len() >= MAX_ROUTES {
            break;
        }
    }
    cfg.routes = out;
}

/// Nyx answers every wake, so a default profile pick is cleared.
pub fn set_default_profile(cfg: &mut WakeConfig, _profile_id: &str) {
    cfg.default_profile.clear();
}

/// Phrases used for matching: saved list, or built-in defaults when empty.
pub fn effective_phrases(cfg: &WakeConfig) -> Vec<String> {
    if cfg.phrases.is_empty() {
        DEFAULT_PHRASES.iter().map(|s| (*s).to_string()).collect()
    } else {
        cfg.phrases.clone()
    }
}

/// Stop phrases used for matching: saved list, or built-in defaults when empty.
pub fn effective_stop(cfg: &WakeConfig) -> Vec<String> {
    if cfg.stop_phrases.is_empty() {
        DEFAULT_STOP.iter().map(|s| (*s).to_string()).collect()
    } else {
        cfg.stop_phrases.clone()
    }
}

/// Lowercase, strip leading/trailing punctuation per word, collapse spaces.
pub fn normalize_phrase(raw: &str) -> String {
    let mut words = Vec::new();
    for part in raw.split_whitespace() {
        let trimmed: String = part
            .chars()
            .map(|c| c.to_ascii_lowercase())
            .collect::<String>()
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_string();
        if !trimmed.is_empty() {
            words.push(trimmed);
        }
    }
    words.join(" ")
}

fn normalize_list(phrases: &[String], cap: usize) -> Vec<String> {
    let mut out = Vec::new();
    for raw in phrases {
        let n = normalize_phrase(raw);
        if n.is_empty() || n.len() > PHRASE_MAX {
            continue;
        }
        if out.iter().any(|s: &String| s == &n) {
            continue;
        }
        out.push(n);
        if out.len() >= cap {
            break;
        }
    }
    out
}

/// True when `hay` contains the normalized `needle` as a whole-phrase run
/// (start, end, or bounded by spaces).
pub fn phrase_in_text(hay: &str, needle: &str) -> bool {
    let hay = normalize_phrase(hay);
    let needle = normalize_phrase(needle);
    if needle.is_empty() {
        return false;
    }
    if hay == needle {
        return true;
    }
    if hay.starts_with(&format!("{needle} ")) {
        return true;
    }
    if hay.ends_with(&format!(" {needle}")) {
        return true;
    }
    hay.contains(&format!(" {needle} "))
}

/// First matching phrase in `candidates`, or None.
pub fn match_phrase(text: &str, candidates: &[String]) -> Option<String> {
    candidates.iter().find(|p| phrase_in_text(text, p)).cloned()
}

/// Profile for a matched wake phrase.
pub fn route_profile(cfg: &WakeConfig, phrase: &str) -> String {
    let key = normalize_phrase(phrase);
    for route in &cfg.routes {
        if normalize_phrase(&route.phrase) == key {
            return route.profile_id.clone();
        }
    }
    cfg.default_profile.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_wake_personality_reads_as_nyx_and_saves_empty() {
        let old = r#"{"routes":[{"phrase":"hey pirate","profileId":"pirate"}],"defaultProfile":"butler"}"#;
        let cfg: WakeConfig = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.routes[0].phrase, "hey pirate");
        assert_eq!(cfg.routes[0].profile_id, "");
        assert_eq!(cfg.default_profile, "");
        assert_eq!(route_profile(&cfg, "hey pirate"), "");
        assert_eq!(route_profile(&cfg, "hey cabin"), "");
        let saved = serde_json::to_string(&cfg).unwrap();
        assert!(!saved.contains("butler"), "{saved}");
        assert!(saved.contains("\"profileId\":\"\""), "{saved}");
    }

    #[test]
    fn mic_consent_required_to_enable_and_arm() {
        let mut cfg = WakeConfig::default();
        assert_eq!(set_enabled(&mut cfg, true), Err(MIC_OFF));
        set_mic_consent(&mut cfg, true);
        set_enabled(&mut cfg, true).unwrap();
        assert!(cfg.enabled);

        let mut listen = WakeListener::new(cfg);
        listen.arm().unwrap();
        assert_eq!(listen.phase(), WakePhase::Armed);

        set_mic_consent(&mut listen.config, false);
        assert!(!listen.config.enabled);
        assert_eq!(listen.arm(), Err(MIC_OFF));
    }

    #[test]
    fn open_vocabulary_wake_starts_turn_with_profile_route() {
        let mut cfg = WakeConfig::default();
        set_mic_consent(&mut cfg, true);
        set_enabled(&mut cfg, true).unwrap();
        set_phrases(
            &mut cfg,
            &[
                "hey cabin".into(),
                "ok loadout".into(),
                "Hey, Cabin!!".into(), // duplicate after normalize
            ],
        );
        assert_eq!(cfg.phrases, vec!["hey cabin", "ok loadout"]);
        set_routes(
            &mut cfg,
            &[WakeRoute {
                phrase: "hey cabin".into(),
                profile_id: "nyx".into(),
            }],
        );
        set_default_profile(&mut cfg, "neutral");

        let mut listen = WakeListener::new(cfg);
        listen.arm().unwrap();
        assert_eq!(listen.feed_local("noise only").unwrap(), WakeAction::None);
        match listen
            .feed_local("…Hey, Cabin!! what is the weather")
            .unwrap()
        {
            WakeAction::StartTurn { phrase, profile_id } => {
                assert_eq!(phrase, "hey cabin");
                assert_eq!(profile_id, "", "every wake speaks as Nyx");
            }
            other => panic!("expected StartTurn, got {other:?}"),
        }
        assert_eq!(listen.phase(), WakePhase::InTurn);

        // An unmatched phrase speaks as Nyx too: the default pick was cleared.
        listen.disarm();
        listen.arm().unwrap();
        match listen.feed_local("ok loadout tell me a joke").unwrap() {
            WakeAction::StartTurn { profile_id, .. } => {
                assert_eq!(profile_id, "");
            }
            other => panic!("expected StartTurn, got {other:?}"),
        }
    }

    #[test]
    fn hands_free_stop_returns_to_armed() {
        let mut cfg = WakeConfig::default();
        set_mic_consent(&mut cfg, true);
        set_enabled(&mut cfg, true).unwrap();
        let mut listen = WakeListener::new(cfg);
        listen.arm().unwrap();
        listen.feed_local("hey loadout").unwrap();
        assert_eq!(listen.phase(), WakePhase::InTurn);
        assert_eq!(
            listen.feed_local("please stop listening now").unwrap(),
            WakeAction::Stop
        );
        assert_eq!(listen.phase(), WakePhase::Armed);
    }

    #[test]
    fn pauses_while_voice_busy_no_regression_path() {
        let mut cfg = WakeConfig::default();
        set_mic_consent(&mut cfg, true);
        set_enabled(&mut cfg, true).unwrap();
        let mut listen = WakeListener::new(cfg);
        listen.arm().unwrap();
        listen.set_voice_busy(true);
        assert_eq!(listen.feed_local("hey loadout").unwrap_err(), VOICE_BUSY);
        listen.set_voice_busy(false);
        match listen.feed_local("hey loadout").unwrap() {
            WakeAction::StartTurn { .. } => {}
            other => panic!("expected StartTurn, got {other:?}"),
        }
    }

    #[test]
    fn default_phrases_when_list_empty() {
        let cfg = WakeConfig::default();
        assert_eq!(
            effective_phrases(&cfg),
            vec!["hey loadout".to_string(), "hey grok".to_string()]
        );
        assert!(phrase_in_text("Hey Grok, status?", "hey grok"));
        assert!(!phrase_in_text("heyloadout", "hey loadout"));
    }

    #[test]
    fn clearing_mic_consent_disables_listen() {
        let mut cfg = WakeConfig::default();
        set_mic_consent(&mut cfg, true);
        set_enabled(&mut cfg, true).unwrap();
        set_mic_consent(&mut cfg, false);
        assert!(!cfg.enabled);
        assert!(!cfg.consent.mic);
    }

    fn armed_listener() -> WakeListener {
        let mut cfg = WakeConfig::default();
        set_mic_consent(&mut cfg, true);
        set_enabled(&mut cfg, true).unwrap();
        set_routes(
            &mut cfg,
            &[WakeRoute {
                phrase: "hey loadout".into(),
                profile_id: "nyx".into(),
            }],
        );
        let mut listen = WakeListener::new(cfg);
        listen.arm().unwrap();
        listen
    }

    fn synth_speech(ms: u32) -> Vec<i16> {
        let n = (crate::voice_turn::RATE * ms / 1000) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / crate::voice_turn::RATE as f32;
                let env = 0.1 + 0.9 * (2.0 * std::f32::consts::PI * 2.0 * t).sin().abs();
                (7000.0 * env * (2.0 * std::f32::consts::PI * 220.0 * t).sin()) as i16
            })
            .collect()
    }

    fn synth_noise(ms: u32, amp: i16) -> Vec<i16> {
        let n = (crate::voice_turn::RATE * ms / 1000) as usize;
        let mut seed = 1337u32;
        (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let u = ((seed >> 16) & 0x7fff) as i32 - 16384;
                ((u * i32::from(amp)) / 16384) as i16
            })
            .collect()
    }

    #[test]
    fn wake_vad_gate_skips_kws_on_silence_and_noise() {
        let mut listen = armed_listener();
        let mut gate = WakeVadGate::new();

        let silence = vec![0i16; 16_000 * 5];
        for block in silence.chunks(1600) {
            let step = gate.push_16k_mono(&mut listen, block, |_| {
                panic!("KWS must not run on silence")
            });
            assert_eq!(step, WakeGateStep::Listening { kws_ran: false });
        }

        let noise = synth_noise(4_000, 30);
        for block in noise.chunks(1600) {
            let step = gate.push_16k_mono(&mut listen, block, |_| {
                panic!("KWS must not run on room noise")
            });
            assert_eq!(step, WakeGateStep::Listening { kws_ran: false });
        }
        assert_eq!(gate.kws_invocations(), 0);
        assert_eq!(gate.voiced_events(), 0);
        assert_eq!(gate.ring_len(), PRE_ROLL_SAMPLES);
    }

    #[test]
    fn wake_vad_gate_preserves_500ms_preroll_on_voiced_onset() {
        let mut listen = armed_listener();
        let mut gate = WakeVadGate::new();

        // 700 ms of quiet tagged samples (below speech floor) before onset.
        let mut preroll = Vec::with_capacity(16_000 * 700 / 1000);
        for i in 0..(16_000 * 700 / 1000) {
            preroll.push(((i % 17) as i16) - 8);
        }
        let expected_500ms = preroll[preroll.len() - PRE_ROLL_SAMPLES..].to_vec();
        for block in preroll.chunks(1600) {
            let step = gate.push_16k_mono(&mut listen, block, |_| None);
            assert_eq!(step, WakeGateStep::Listening { kws_ran: false });
        }

        // Now speak for 600 ms: KWS runs only after voiced onset, and receives the 500 ms pre-roll.
        let speech = synth_speech(600);
        let mut captured: Option<Vec<i16>> = None;
        let mut action = None;
        for block in speech.chunks(1600) {
            if let WakeGateStep::Action {
                action: a,
                audio_len,
            } = gate.push_16k_mono(&mut listen, block, |audio| {
                captured = Some(audio.to_vec());
                Some("hey loadout".to_string())
            }) {
                assert!(audio_len >= PRE_ROLL_SAMPLES);
                action = Some(a);
                break;
            }
        }
        let captured = captured.expect("KWS ran on voiced onset");
        assert!(captured.len() >= PRE_ROLL_SAMPLES);
        assert!(
            captured
                .windows(expected_500ms.len())
                .any(|w| w == expected_500ms.as_slice()),
            "500 ms pre-roll before voiced onset must reach KWS"
        );
        assert_eq!(
            action,
            Some(WakeAction::StartTurn {
                phrase: "hey loadout".into(),
                profile_id: String::new(),
            })
        );
    }

    #[test]
    fn wake_vad_gate_honors_mic_consent_voice_busy_and_battery_pause() {
        let mut listen = armed_listener();
        let mut gate = WakeVadGate::new();
        let speech = synth_speech(800);

        // Warm ring buffer first.
        gate.push_16k_mono(&mut listen, &synth_noise(600, 20), |_| None);
        assert!(gate.ring_len() > 0);

        // 1. Battery pause wipes RAM ring buffer and blocks KWS.
        gate.set_on_battery(true);
        assert_eq!(gate.ring_len(), 0);
        assert_eq!(
            gate.push_16k_mono(&mut listen, &speech, |_| panic!("paused on battery")),
            WakeGateStep::Paused(WakePauseReason::OnBattery)
        );
        gate.set_on_battery(false);

        // 2. voice_busy wipes RAM ring buffer and blocks KWS.
        gate.push_16k_mono(&mut listen, &synth_noise(600, 20), |_| None);
        assert!(gate.ring_len() > 0);
        listen.set_voice_busy(true);
        assert_eq!(
            gate.push_16k_mono(&mut listen, &speech, |_| panic!("paused while voice busy")),
            WakeGateStep::Paused(WakePauseReason::VoiceBusy)
        );
        assert_eq!(gate.ring_len(), 0);
        listen.set_voice_busy(false);

        // 3. consent.mic = false wipes RAM ring buffer and blocks KWS.
        gate.push_16k_mono(&mut listen, &synth_noise(600, 20), |_| None);
        set_mic_consent(&mut listen.config, false);
        assert_eq!(
            gate.push_16k_mono(&mut listen, &speech, |_| panic!(
                "blocked without mic consent"
            )),
            WakeGateStep::Paused(WakePauseReason::MicConsentOff)
        );
        assert_eq!(gate.ring_len(), 0);
    }

    #[test]
    fn wake_vad_gate_stays_cpu_light_on_30s_silence_and_noise() {
        let mut listen = armed_listener();
        let mut gate = WakeVadGate::new();
        let mut audio = vec![0i16; 16_000 * 15];
        audio.extend(synth_noise(15_000, 25));

        let start = std::time::Instant::now();
        for block in audio.chunks(320) {
            let step = gate.push_16k_mono(&mut listen, block, |_| {
                panic!("KWS must not run on silence/noise")
            });
            assert_eq!(step, WakeGateStep::Listening { kws_ran: false });
        }
        let elapsed = start.elapsed();
        assert_eq!(gate.kws_invocations(), 0);
        assert!(
            elapsed < std::time::Duration::from_millis(900),
            "30s silence/noise exceeded 3% CPU budget: {elapsed:?}"
        );
    }

    #[test]
    fn custom_wake_phrase_triggers_start_turn_under_250ms() {
        let mut cfg = WakeConfig::default();
        set_mic_consent(&mut cfg, true);
        set_enabled(&mut cfg, true).unwrap();
        set_phrases(&mut cfg, &["hey nyx".into()]);
        set_routes(
            &mut cfg,
            &[WakeRoute {
                phrase: "hey nyx".into(),
                profile_id: "nyx-companion".into(),
            }],
        );
        let mut listen = WakeListener::new(cfg);
        listen.arm().unwrap();

        let speech_clip = synth_speech(240);
        let mut engine = LocalAcousticKws::new();
        engine.register_template("hey nyx", &speech_clip);
        let mut gate = WakeVadGate::new();

        // Warm 500 ms pre-roll.
        let preroll = vec![10i16; PRE_ROLL_SAMPLES];
        let step = gate.push_acoustic_at(&mut listen, &preroll, 1_000, &mut engine);
        assert_eq!(step, WakeGateStep::Listening { kws_ran: false });

        // Feed 240 ms (< 250 ms) of custom wake phrase and verify compute + audio latency < 250 ms.
        let started_at = std::time::Instant::now();
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 1_240, &mut engine);
        let wall_elapsed = started_at.elapsed();
        assert!(
            wall_elapsed < std::time::Duration::from_millis(250),
            "KWS exceeded 250 ms latency budget: {wall_elapsed:?}"
        );
        match step {
            WakeGateStep::Action {
                action: WakeAction::StartTurn { phrase, profile_id },
                audio_len,
            } => {
                assert_eq!(phrase, "hey nyx");
                assert_eq!(profile_id, "");
                assert!(audio_len >= PRE_ROLL_SAMPLES);
            }
            other => panic!("expected StartTurn under 250 ms, got {other:?}"),
        }
    }

    #[derive(Debug, Clone)]
    struct BorderlineTvKws {
        license: &'static str,
        stage1: f32,
        stage2: f32,
        transcript: &'static str,
    }

    impl AcousticKwsEngine for BorderlineTvKws {
        fn license(&self) -> &'static str {
            self.license
        }

        fn spot(&mut self, _voiced_16k: &[i16], phrases: &[String]) -> Option<KwsCandidate> {
            Some(KwsCandidate {
                phrase: phrases.first()?.clone(),
                acoustic_score: self.stage1,
                transcript: Some(self.transcript.to_string()),
                license: self.license,
            })
        }

        fn verify(
            &mut self,
            _voiced_16k: &[i16],
            _candidate: &KwsCandidate,
        ) -> Option<KwsVerification> {
            Some(KwsVerification {
                verify_score: self.stage2,
                transcript: self.transcript.to_string(),
                license: self.license,
            })
        }

        fn clone_box(&self) -> Box<dyn AcousticKwsEngine> {
            Box::new(self.clone())
        }
    }

    #[test]
    fn background_tv_and_fan_stay_below_threshold_with_1500ms_cooldown() {
        let mut listen = armed_listener();
        let speech_clip = synth_speech(300);
        let mut real_engine = LocalAcousticKws::new();
        real_engine.register_template("hey loadout", &speech_clip);
        let mut gate = WakeVadGate::new();

        // 1. Steady fan clip (modulated flat hum) never crosses false-wake threshold.
        let fan_hum: Vec<i16> = (0..16_000 * 2)
            .map(|i| {
                (5000.0 * (2.0 * std::f32::consts::PI * 120.0 * i as f32 / 16_000.0).sin()) as i16
            })
            .collect();
        let step = gate.push_acoustic_at(&mut listen, &fan_hum, 2_000, &mut real_engine);
        assert!(matches!(step, WakeGateStep::Listening { .. }));
        assert_eq!(listen.phase(), WakePhase::Armed);

        // 2. Background TV clip: Stage-1 borderline hit (0.65) fails Stage-2 verification (0.40 < 0.70).
        let mut gate = WakeVadGate::new();
        let preroll = vec![10i16; PRE_ROLL_SAMPLES];
        let mut tv_engine = BorderlineTvKws {
            license: "Apache-2.0",
            stage1: 0.65,
            stage2: 0.40,
            transcript: "weather report tonight",
        };
        let _ = gate.push_acoustic_at(&mut listen, &preroll, 3_500, &mut tv_engine);
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 4_000, &mut tv_engine);
        assert!(matches!(step, WakeGateStep::Listening { .. }));
        assert_eq!(listen.phase(), WakePhase::Armed);
        assert!(gate.false_wake_rejections() >= 1);

        // 3. Valid trigger at t=10_000 ms starts turn and arms 1.5s cooldown.
        gate.clear_audio();
        let _ = gate.push_acoustic_at(&mut listen, &preroll, 9_500, &mut real_engine);
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 10_000, &mut real_engine);
        assert!(matches!(
            step,
            WakeGateStep::Action {
                action: WakeAction::StartTurn { .. },
                ..
            }
        ));
        // Re-arm and try again within 1,500 ms (at 11_000 ms) -> suppressed by cooldown.
        listen.disarm();
        listen.arm().unwrap();
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 11_000, &mut real_engine);
        assert_eq!(step, WakeGateStep::Paused(WakePauseReason::Cooldown));
        assert_eq!(gate.cooldown_rejections(), 1);

        // After 1,500 ms (at 11_500 ms) -> allowed again.
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 11_500, &mut real_engine);
        assert!(matches!(
            step,
            WakeGateStep::Action {
                action: WakeAction::StartTurn { .. },
                ..
            }
        ));
    }

    #[test]
    fn non_permissive_license_fails_closed_and_game_true_mutes_unless_opted_in() {
        let mut listen = armed_listener();
        let speech_clip = synth_speech(300);
        let mut gate = WakeVadGate::new();

        // Non-commercial weights are refused fail-closed.
        let mut nc_engine = BorderlineTvKws {
            license: "CC-BY-NC-4.0",
            stage1: 0.99,
            stage2: 0.99,
            transcript: "hey loadout",
        };
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 1_000, &mut nc_engine);
        assert_eq!(step, WakeGateStep::Listening { kws_ran: false });
        assert_eq!(listen.phase(), WakePhase::Armed);

        // game = true mutes trigger and wipes RAM ring buffer by default.
        let mut real_engine = LocalAcousticKws::new();
        real_engine.register_template("hey loadout", &speech_clip);
        gate.push_acoustic_at(&mut listen, &vec![5i16; 4000], 2_000, &mut real_engine);
        assert!(gate.ring_len() > 0);
        gate.set_game_active(true);
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 3_000, &mut real_engine);
        assert_eq!(step, WakeGateStep::Paused(WakePauseReason::GameActive));
        assert_eq!(gate.ring_len(), 0);
        assert_eq!(listen.phase(), WakePhase::Armed);

        // User opt-in (allow_in_games = true) permits trigger while game = true.
        set_allow_in_games(&mut listen.config, true);
        let step = gate.push_acoustic_at(&mut listen, &speech_clip, 4_000, &mut real_engine);
        assert!(matches!(
            step,
            WakeGateStep::Action {
                action: WakeAction::StartTurn { .. },
                ..
            }
        ));
    }
}
