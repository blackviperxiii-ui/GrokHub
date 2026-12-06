//! Always-listening on-device wake word (Order 970).
//!
//! Mic stay opt-in. Matching runs on local transcripts only — no cloud wake
//! listening. Complements push-to-talk and open-mic; does not replace them.

use serde::{Deserialize, Serialize};

use crate::voice_turn::{
    PcmRingBuffer, SileroVadBackend, TurnDetector, TurnEvent, VadStats, PRE_ROLL_SAMPLES,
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
    /// Personality id (or empty for the cabin default / current profile).
    #[serde(default)]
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
    /// Profile used when no route matches. Empty = current / default personality.
    #[serde(default)]
    pub default_profile: String,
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
    turn_matched: bool,
    kws_invocations: u64,
    samples_seen: u64,
    voiced_events: u64,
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
            turn_matched: false,
            kws_invocations: 0,
            samples_seen: 0,
            voiced_events: 0,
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

/// Replace phrase → profile routes (normalized triggers, capped).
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
            profile_id: route.profile_id.trim().to_string(),
        });
        if out.len() >= MAX_ROUTES {
            break;
        }
    }
    cfg.routes = out;
}

/// Set the default profile id for unmatched wakes.
pub fn set_default_profile(cfg: &mut WakeConfig, profile_id: &str) {
    cfg.default_profile = profile_id.trim().to_string();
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
                assert_eq!(profile_id, "nyx");
            }
            other => panic!("expected StartTurn, got {other:?}"),
        }
        assert_eq!(listen.phase(), WakePhase::InTurn);

        // Unmatched phrase uses default profile.
        listen.disarm();
        listen.arm().unwrap();
        match listen.feed_local("ok loadout tell me a joke").unwrap() {
            WakeAction::StartTurn { profile_id, .. } => {
                assert_eq!(profile_id, "neutral");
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
            match gate.push_16k_mono(&mut listen, block, |audio| {
                captured = Some(audio.to_vec());
                Some("hey loadout".to_string())
            }) {
                WakeGateStep::Action {
                    action: a,
                    audio_len,
                } => {
                    assert!(audio_len >= PRE_ROLL_SAMPLES);
                    action = Some(a);
                    break;
                }
                _ => {}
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
                profile_id: "nyx".into(),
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
}
