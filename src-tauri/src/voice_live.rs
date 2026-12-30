//! Voice mode: one open mic for the whole session and spoken replies.
//!
//! The page keeps the mic open and sends 16 kHz mono blocks here; the core's
//! [`OpenMic`] finds each turn. While they talk, each block also goes to
//! xAI's streaming speech-to-text ([`crate::stt_stream`]): its Smart Turn
//! can end a clearly finished turn before the mic's silence does, and when
//! the mic ends it the words are usually already there. A turn the stream
//! can't hear goes up once as a recording ([`crate::voice::transcribe`]). The reply's text streams
//! back through [`ReplyVoice`], which cuts it into pieces; each piece is
//! spoken by the engine the shared voice router picks for its chat: Kokoro
//! on this PC for a chat that runs here (no stream to xAI either), else xAI
//! speech in the chat's voice. The page plays the pieces in order and stops
//! them when someone talks over them.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nyx_agent::harness as hx;
use nyx_agent::route::voice_route::{
    self, SpeechSource, StageKind, StagePlan, VoiceEnv, VoiceRouteConfig,
};
use nyx_core::voice_engine as ve;
use nyx_core::voice_live::{Heard, OpenMic, ReplyVoice};
use nyx_core::voice_turn::{s16le, wav, RATE};
#[cfg(test)]
use nyx_core::voice_turn::{SileroVadBackend, TurnDetector, VadStats};
use serde::Serialize;

use crate::stt_stream::{SttLink, SttNews};

/// Points speak at a local mock TTS server, for tests only (same loopback
/// rule as speech-to-text).
pub const TEST_TTS_ENV: &str = "GROKHUB_SHELL_TTS_URL";
/// Catalog id for the on-device voice auto-downloaded when needed.
pub const TTS_MODEL_ID: &str = "kokoro-82m-multi-lang-v1_0";
/// One block from the page: at most this many bytes of samples (a second).
pub const BLOCK_MAX: usize = RATE as usize * 2;
/// Spoken audio past this is not a piece of speech.
const AUDIO_MAX: u64 = 16 * 1024 * 1024;
const TTS_TIMEOUT: Duration = Duration::from_secs(30);
/// The on-device voice gets this long per piece.
const ON_DEVICE_TIMEOUT: Duration = Duration::from_secs(30);

pub const NOT_ON: &str = "Voice mode isn't on.";
pub const NO_VOICE: &str =
    "Spoken replies need Grok sign-in or an xAI API key in Settings → Account, or Local AI enabled in Settings → Local AI.";
pub const BAD_BLOCK: &str = "That audio block isn't 16-bit samples.";

/// What the open mic heard, for the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LiveEvent {
    /// Someone started talking (over a reply: stop it).
    Started,
    /// A turn ended; `voice_live_hear` turns it into words.
    Turn { ms: u32 },
    /// A tap before any words.
    Nothing,
    /// Quiet for a while; still listening.
    CheckIn,
    /// Quiet for a minute; voice mode pauses.
    Pause,
    /// Everything heard so far in this turn, while they talk.
    Caption { text: String },
}

/// A turn waiting to be turned into words.
#[derive(Debug)]
pub enum Pending {
    /// Smart Turn ended it: its words, nothing to upload.
    Words(String),
    /// The mic ended it: the audio, and the stream's news when one ran.
    Audio {
        samples: Vec<i16>,
        news: Option<Receiver<SttNews>>,
    },
}

/// Opens a stream for one listen; `None` when it can't.
pub type Opener = Box<dyn FnMut() -> Option<SttLink> + Send>;

/// One voice session.
#[derive(Default)]
pub struct Live {
    mic: OpenMic,
    reply: Option<ReplyVoice>,
    /// The last turn heard, waiting to be turned into words.
    turn: Option<Pending>,
    /// This listen's stream, while it runs.
    stt: Option<SttLink>,
    open: Option<Opener>,
    /// Samples heard while listening, for the length of a Smart Turn turn.
    heard: usize,
    /// The page shows a caption from this listen's stream.
    captioned: bool,
    /// The mic heard someone start talking in this listen. Audio goes to
    /// the stream only from then on, and Smart Turn's words count only
    /// then: without it they are someone in the room the mic took for
    /// background.
    spoke: bool,
    /// The last [`RECENT_MS`] of blocks heard while listening. When the mic
    /// hears a start they go to the stream first, so it gets the turn's
    /// lead-in the mic keeps too, even from before the stream opened.
    recent: std::collections::VecDeque<Vec<i16>>,
    /// A reply is playing: no stream (its echo could end a turn nobody
    /// spoke).
    playing: bool,
    /// The stream closed while nobody talked and the listen still waits:
    /// open a new one.
    reopen: bool,
    /// The chat voice mode is in now; the opener reads it for each stream.
    chat: Arc<Mutex<String>>,
    /// Bumped each time voice mode moves to a chat that may not stream.
    moved: u64,
    /// [`Live::moved`] when the opener was lent: a stream it opens after a
    /// move like that was opened for the chat before it, and goes.
    lent_at: u64,
    /// This session among all voice sessions since launch: an opener lent
    /// by an earlier one never comes back into this one, nor its stream.
    epoch: u64,
    /// A move dropped the stream while its caption showed: the next push
    /// clears it.
    uncaption: bool,
}

/// The last [`Live::epoch`] handed out.
static EPOCHS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How much audio before a start the stream gets: the detector's pre-roll
/// plus its longest onset window (talking over the end of a reply).
const RECENT_MS: u32 = nyx_core::voice_turn::PRE_ROLL_MS + nyx_core::voice_turn::BARGE_IN_WINDOW_MS;

impl Live {
    /// [`Live::new_for`] in no chat, for tests.
    #[cfg(test)]
    pub fn new(open: Option<Opener>) -> Self {
        Self::new_for(open, Arc::default())
    }

    /// A session in `chat` listening for its first turn. `open` gives each
    /// listen not over a reply its stream; without it every turn is
    /// uploaded. The opener shares `chat`, set before the first listen, so
    /// its stream already follows the chat's need.
    pub fn new_for(open: Option<Opener>, chat: Arc<Mutex<String>>) -> Self {
        let mut live = Self {
            open,
            chat,
            epoch: EPOCHS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
            ..Self::default()
        };
        live.listen(false);
        live
    }

    /// A session configured with an explicit Silero VAD v5 backend on its
    /// [`TurnDetector`].
    #[cfg(test)]
    pub fn with_vad_backend(
        open: Option<Opener>,
        chat: Arc<Mutex<String>>,
        backend: Box<dyn SileroVadBackend>,
    ) -> Self {
        let mut live = Self {
            mic: OpenMic::with_detector(TurnDetector::with_silero_backend(backend)),
            open,
            chat,
            epoch: EPOCHS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
            ..Self::default()
        };
        live.listen(false);
        live
    }

    /// Start a hands-free [`Live`] session directly from a wake-word
    /// [`WakePhase::InTurn`](nyx_core::wake_word::WakePhase::InTurn) handoff,
    /// splicing up to [`PRE_ROLL_MS`](nyx_core::voice_turn::PRE_ROLL_MS)
    /// (`500 ms`) of captured pre-roll 16 kHz audio at the front of the turn.
    #[cfg(test)]
    pub fn from_wake_turn(
        open: Option<Opener>,
        chat: Arc<Mutex<String>>,
        pre_roll_16k: &[i16],
        backend: Option<Box<dyn SileroVadBackend>>,
    ) -> Self {
        let mut live = match backend {
            Some(b) => Self::with_vad_backend(open, chat, b),
            None => Self::new_for(open, chat),
        };
        live.splice_pre_roll(pre_roll_16k);
        live
    }

    /// Splice `500 ms` (`PRE_ROLL_MS`) of wake-word pre-roll PCM into both the
    /// open-mic [`TurnDetector`] and the streaming `recent` queue so neither
    /// local STT (`Parakeet`) nor streaming STT drops initial syllables.
    #[cfg(test)]
    pub fn splice_pre_roll(&mut self, pre_roll_16k: &[i16]) {
        self.mic.seed_pre_roll(pre_roll_16k);
        self.recent.clear();
        self.heard = 0;
        self.spoke = false;
        let max_samples = (RATE * nyx_core::voice_turn::PRE_ROLL_MS / 1000) as usize;
        let tail = if pre_roll_16k.len() > max_samples {
            &pre_roll_16k[pre_roll_16k.len() - max_samples..]
        } else {
            pre_roll_16k
        };
        for chunk in tail.chunks(1600) {
            self.hold_recent(chunk.to_vec());
        }
    }

    #[cfg(test)]
    pub fn last_vad_prob(&self) -> f32 {
        self.mic.last_vad_prob()
    }

    #[cfg(test)]
    pub fn vad_stats(&self) -> VadStats {
        self.mic.vad_stats()
    }

    #[cfg(test)]
    pub fn pre_roll_samples(&self) -> Vec<i16> {
        self.mic.detector().pre_roll_samples()
    }

    /// Voice mode moved to `id`. A stream a chat that runs here may not have
    /// goes now, so no more of the turn reaches xAI. One the opener is
    /// opening now, lent out, goes too when it comes back.
    pub fn set_chat(&mut self, id: &str, stream_ok: bool) {
        *self.chat.lock().unwrap_or_else(|e| e.into_inner()) = id.to_string();
        if !stream_ok {
            self.stt = None;
            self.moved += 1;
            self.uncaption |= std::mem::take(&mut self.captioned);
        }
    }

    /// One block of 16 kHz mono s16le from the page.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<LiveEvent>, String> {
        if bytes.len() > BLOCK_MAX || !bytes.len().is_multiple_of(2) {
            return Err(BAD_BLOCK.into());
        }
        let block = s16le(bytes);
        let armed = self.mic.armed();
        let heard = self.mic.push(&block);
        if armed {
            self.heard += block.len();
            self.hold_recent(block);
            let started = heard.iter().any(|h| matches!(h, Heard::Started));
            self.stream_block(started);
        }
        let mut events: Vec<LiveEvent> = heard
            .into_iter()
            .map(|h| match h {
                Heard::Started => LiveEvent::Started,
                Heard::Turn(turn) => {
                    // Dropping the stream's audio asks it for the last words.
                    // A stream the server never got ready for has none: the
                    // turn uploads at once.
                    let news = self
                        .stt
                        .take()
                        .filter(SttLink::is_ready)
                        .map(|link| link.news);
                    let ms = ms_of(turn.len());
                    self.turn = Some(Pending::Audio {
                        samples: turn,
                        news,
                    });
                    LiveEvent::Turn { ms }
                }
                Heard::Nothing => {
                    self.stt = None;
                    LiveEvent::Nothing
                }
                Heard::CheckIn => LiveEvent::CheckIn,
                Heard::Pause => {
                    self.stt = None;
                    LiveEvent::Pause
                }
            })
            .collect();
        // A start the mic took back (a hum that stayed steady is never a
        // turn): nobody is talking after all. The stream heard the hum, so it
        // goes, and the page listens again as after noise, with a new one.
        let over = events.iter().any(|e| {
            matches!(
                e,
                LiveEvent::Turn { .. } | LiveEvent::Nothing | LiveEvent::Pause
            )
        });
        if self.spoke && !over && self.mic.armed() && !self.mic.talking() {
            self.spoke = false;
            self.stt = None;
            self.captioned = false;
            events.push(LiveEvent::Nothing);
        }
        let streaming = self.stt.is_some();
        let (caption, words) = self.stream_news();
        if let Some(words) = words {
            self.mic.stop();
            self.stt = None;
            self.captioned = false;
            self.turn = Some(Pending::Words(words));
            events.push(LiveEvent::Turn {
                ms: ms_of(self.heard),
            });
        } else if (streaming && self.stt.is_none()) || self.uncaption {
            // The stream went away mid-listen (or a move dropped it): its
            // caption would stand still while they talk on, so it goes.
            if std::mem::take(&mut self.captioned) | std::mem::take(&mut self.uncaption) {
                events.push(LiveEvent::Caption {
                    text: String::new(),
                });
            }
        } else if let Some(text) = caption.filter(|_| self.spoke) {
            // Only once the mic heard a start: before that it is someone
            // else in the room, or the TV.
            self.captioned = true;
            events.push(LiveEvent::Caption { text });
        }
        Ok(events)
    }

    fn hold_recent(&mut self, block: Vec<i16>) {
        let keep = (RATE * RECENT_MS / 1000) as usize;
        self.recent.push_back(block);
        let mut total: usize = self.recent.iter().map(Vec::len).sum();
        while self.recent.len() > 1 && total - self.recent[0].len() >= keep {
            total -= self.recent[0].len();
            self.recent.pop_front();
        }
    }

    /// Audio to the stream once someone started talking: everything held at
    /// the start, then each block. Before that, room sound stays here. A
    /// stream that already ended can't take audio; its news still waits in
    /// the channel, so the link stays until that is read.
    fn stream_block(&mut self, started: bool) {
        let first = started && !self.spoke;
        self.spoke |= started;
        let Some(link) = &self.stt else { return };
        if first {
            for block in &self.recent {
                let _ = link.audio.send(block.clone());
            }
        } else if self.spoke {
            if let Some(block) = self.recent.back() {
                let _ = link.audio.send(block.clone());
            }
        }
    }

    /// What the stream said since the last block: its newest caption, and
    /// its words when Smart Turn ended the turn. A stream that failed or
    /// went away is dropped, so the turn falls back to the upload; so is one
    /// that ended a turn the mic never heard start.
    fn stream_news(&mut self) -> (Option<String>, Option<String>) {
        let mut caption = None;
        let Some(link) = self.stt.as_ref() else {
            return (None, None);
        };
        loop {
            match link.news.try_recv() {
                Ok(SttNews::Caption(text)) => caption = Some(text),
                Ok(SttNews::Ended(words)) if !words.is_empty() && self.spoke => {
                    return (caption, Some(words))
                }
                Ok(SttNews::Ended(words)) if !words.is_empty() => {
                    self.stt = None;
                    return (caption, None);
                }
                Ok(SttNews::Ended(_)) => {}
                Ok(SttNews::Idle) => {
                    self.stt = None;
                    self.reopen = true;
                    return (caption, None);
                }
                Ok(SttNews::Failed(_)) | Err(TryRecvError::Disconnected) => {
                    self.stt = None;
                    return (caption, None);
                }
                Err(TryRecvError::Empty) => return (caption, None),
            }
        }
    }

    /// Listen for the next turn; `playing` while a reply still plays, so only
    /// talking over it starts one. A listen over a reply opens no stream: its
    /// echo could end a turn nobody spoke.
    pub fn listen(&mut self, playing: bool) {
        if self.restart(playing) {
            self.open_now();
        }
    }

    /// [`Live::listen`] without the stream: whether this listen wants one.
    fn restart(&mut self, playing: bool) -> bool {
        self.mic.set_playing(playing);
        self.mic.listen();
        self.heard = 0;
        self.captioned = false;
        self.spoke = false;
        self.recent.clear();
        self.stt = None;
        self.playing = playing;
        self.reopen = false;
        !playing
    }

    /// The reply started, stopped or finished playing: whether a stream is
    /// wanted now. Once it is over and nobody is mid-turn, the next turn gets
    /// one. A turn already under way (talking over the reply) keeps the
    /// upload: a stream opened now would miss its start.
    fn playing_changed(&mut self, playing: bool) -> bool {
        self.mic.set_playing(playing);
        self.playing = playing;
        self.reopen = false;
        if playing {
            self.stt = None;
            false
        } else if self.mic.armed() && !self.mic.talking() && self.stt.is_none() {
            self.heard = 0;
            self.spoke = false;
            self.captioned = false;
            true
        } else {
            false
        }
    }

    /// Whether this listen can take a stream now: armed, no reply playing,
    /// none open, and nobody started talking (a stream that missed the start
    /// would hear clipped words).
    fn wants_stream(&self) -> bool {
        !self.playing
            && self.stt.is_none()
            && self.mic.armed()
            && !self.mic.talking()
            && !self.spoke
    }

    /// Whether an idle stream closed under a listen that still wants one.
    fn take_reopen(&mut self) -> bool {
        std::mem::take(&mut self.reopen) && self.wants_stream()
    }

    fn open_now(&mut self) {
        self.stt = self.open.as_mut().and_then(|open| open());
    }

    /// The opener, lent out so a stream opens without the session locked
    /// (the key comes from the OS keychain).
    fn lend_opener(&mut self) -> Option<Opener> {
        self.lent_at = self.moved;
        self.open.take()
    }

    /// The opener back, and its stream if the listen on now still wants
    /// one. A stream nothing was sent to yet is as good for a later listen
    /// (one that asked while the opener was lent) as for the one it was
    /// opened for. One opened for a chat voice mode has since left for a
    /// chat that may not stream is never used.
    fn take_back(&mut self, open: Opener, link: Option<SttLink>) {
        if self.open.is_none() {
            self.open = Some(open);
        }
        if self.wants_stream() && self.moved == self.lent_at {
            self.stt = link;
        }
    }

    /// [`Live::take_back`], when this is the session (`epoch`) that lent
    /// the opener. One voice mode turned off and on meanwhile, maybe in a
    /// chat that runs here, gets neither the old opener nor its stream.
    fn take_back_from(&mut self, epoch: u64, open: Opener, link: Option<SttLink>) {
        if self.epoch == epoch {
            self.take_back(open, link);
        }
    }

    /// End the turn now (a tap while they talk).
    pub fn finish(&mut self) {
        self.mic.finish();
    }

    /// The last turn, once.
    pub fn take_turn(&mut self) -> Option<Pending> {
        self.turn.take()
    }

    /// More of the reply; the pieces ready to speak. A new reply starts on
    /// its first text.
    pub fn reply_feed(&mut self, delta: &str) -> Vec<String> {
        self.reply.get_or_insert_with(ReplyVoice::new).feed(delta)
    }

    /// The reply ended: the rest to speak. `whole` when nothing streamed.
    pub fn reply_finish(&mut self, whole: &str) -> Vec<String> {
        match self.reply.take() {
            Some(mut r) => r.finish(whole),
            None => reply_pieces(whole),
        }
    }

    /// Say no more of this reply.
    pub fn reply_hush(&mut self) {
        if let Some(r) = self.reply.as_mut() {
            r.hush();
        }
    }
}

/// A finished reply as the pieces to speak: no thoughts, code or markdown.
fn reply_pieces(whole: &str) -> Vec<String> {
    ReplyVoice::new().finish(&nyx_core::voice_tts_script(whole))
}

static SESSION: Mutex<Option<Live>> = Mutex::new(None);

fn ms_of(samples: usize) -> u32 {
    (samples as u64 * 1000 / u64::from(RATE)) as u32
}

/// Runs `f` on the session, or says voice mode is off.
fn with<T>(f: impl FnOnce(&mut Live) -> T) -> Result<T, String> {
    with_in(&SESSION, f)
}

fn with_in<T>(cell: &Mutex<Option<Live>>, f: impl FnOnce(&mut Live) -> T) -> Result<T, String> {
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f).ok_or_else(|| NOT_ON.to_string())
}

/// A piece of speech for the page to play.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Spoken {
    /// `audio/mpeg` from xAI, `audio/wav` from the on-device voice.
    pub mime: &'static str,
    /// Base64 of the audio.
    pub audio: String,
    /// The voice that spoke it and why, when that isn't plain xAI for a
    /// cloud chat.
    pub line: Option<String>,
}

/// Where speech goes and the bearer it carries.
struct TtsTarget {
    url: String,
    bearer: String,
}

/// The loopback mock in tests, else xAI with Grok sign-in or the saved API key.
fn tts_target() -> Option<TtsTarget> {
    let test = nyx_core::brand::env_var_compat("NYX_SHELL_TTS_URL", TEST_TTS_ENV);
    if let Some(url) = crate::voice::loopback_override(test.as_deref()) {
        return Some(TtsTarget {
            url,
            bearer: crate::credential::LOOPBACK_TEST_BEARER.into(),
        });
    }
    let bearer = crate::voice::stt_bearer().ok()?;
    Some(TtsTarget {
        url: nyx_core::tts_url(),
        bearer,
    })
}

/// The router's facts for speaking in `chat` (empty: no chat, reads as online).
fn tts_env(config_dir: &Path, models: &Path, chat: &str) -> VoiceEnv {
    let need = crate::voice::chat_need(chat);
    nyx_agent::route::host::sync(config_dir);
    nyx_agent::route::connectivity::sync_from_core();
    VoiceEnv {
        loopback_override: crate::voice::loopback_override(
            nyx_core::brand::env_var_compat("NYX_SHELL_TTS_URL", TEST_TTS_ENV).as_deref(),
        )
        .is_some(),
        offline_only: nyx_core::offline::enabled(),
        net: nyx_agent::route::connectivity::state(),
        local_enabled: nyx_agent::route::local::switched_on(),
        local_ai_capable: crate::voice::local_ai_capable(),
        local_ready: ve::tts_installed(config_dir) && ve::voice_model(models).is_some(),
        local_warm: nyx_agent::route::local::warm_runtime().is_some(),
        has_xai_auth: crate::voice::stt_bearer().is_ok(),
        xai_recently_failed: voice_route::xai_in_cooldown(StageKind::Tts, nyx_core::now_ms()),
        chat_here: need.here,
        chat_must_stay: need.must_stay,
    }
}

/// Speak `text` from `chat` in `voice` via the shared voice router, starting
/// automatic local voice download via `app` if local assets are needed and
/// missing.
pub fn speak_with(
    app: Option<&tauri::AppHandle>,
    config_dir: &Path,
    models_dir: &Path,
    chat: &str,
    voice: &str,
    text: &str,
    asked: u64,
) -> Result<Spoken, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Nothing to speak.".into());
    }
    let cfg = voice_route::read(config_dir);
    let env = tts_env(config_dir, models_dir, chat);
    speak_with_env(
        app, &cfg, &env, config_dir, models_dir, voice, text, asked, tts_target,
    )
}

#[allow(clippy::too_many_arguments)]
fn speak_with_env(
    app: Option<&tauri::AppHandle>,
    cfg: &VoiceRouteConfig,
    env: &VoiceEnv,
    config_dir: &Path,
    models_dir: &Path,
    voice: &str,
    text: &str,
    asked: u64,
    resolve_target: fn() -> Option<TtsTarget>,
) -> Result<Spoken, String> {
    match voice_route::plan_stage(cfg, StageKind::Tts, env) {
        StagePlan::Blocked(msg) => Err(msg),
        StagePlan::DownloadLocal => {
            if let Some(app) = app {
                let _ = crate::model_library::download(
                    app.clone(),
                    config_dir.to_path_buf(),
                    vec![TTS_MODEL_ID.to_string()],
                );
            }
            Err("Downloading the on-device voice (Kokoro). Spoken replies will start once it finishes.".into())
        }
        StagePlan::Try(sources) => {
            if let Some(app) = app.filter(|_| voice_route::wants_download(cfg, StageKind::Tts, env))
            {
                // xAI stands in for a chat that runs here only while this runs.
                let _ = crate::model_library::download(
                    app.clone(),
                    config_dir.to_path_buf(),
                    vec![TTS_MODEL_ID.to_string()],
                );
            }
            let mut last_err: Option<String> = None;
            for (idx, source) in sources.iter().enumerate() {
                let fell_back = last_err.is_some();
                let line = |model: &str| {
                    voice_route::stage_line(StageKind::Tts, cfg, env, *source, fell_back, model)
                };
                match source {
                    SpeechSource::GrokVoice3 => {
                        match resolve_target()
                            .ok_or_else(|| NO_VOICE.to_string())
                            .and_then(|to| speak_xai(config_dir, &to, voice, text))
                        {
                            Ok(spoken) => {
                                return Ok(Spoken {
                                    line: line(""),
                                    ..spoken
                                })
                            }
                            Err(err) => {
                                if !env.loopback_override && err != *nyx_core::offline::OFFLINE_MSG
                                {
                                    voice_route::note_xai_failure(
                                        StageKind::Tts,
                                        nyx_core::now_ms(),
                                    );
                                }
                                let has_local_after =
                                    sources[idx + 1..].contains(&SpeechSource::Local);
                                if !has_local_after
                                    && !env.local_ready
                                    && !env.offline_only
                                    && !env.net.prefer_local()
                                    && env.local_enabled
                                    && env.local_ai_capable
                                    && !env.loopback_override
                                    && let Some(app) = app
                                {
                                    let _ = crate::model_library::download(
                                        app.clone(),
                                        config_dir.to_path_buf(),
                                        vec![TTS_MODEL_ID.to_string()],
                                    );
                                }
                                last_err = Some(err);
                            }
                        }
                    }
                    SpeechSource::Local => {
                        match speak_on_device(config_dir, models_dir, voice, text, asked) {
                            Some(Ok(spoken)) => {
                                let model = ve::voice_model(models_dir).map_or("", |m| m.name);
                                return Ok(Spoken {
                                    line: line(model),
                                    ..spoken
                                });
                            }
                            Some(Err(err)) if err == HUSHED => return Err(err),
                            Some(Err(err)) => last_err = Some(err),
                            None => {}
                        }
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| NO_VOICE.to_string()))
        }
    }
}

fn speak_xai(config_dir: &Path, to: &TtsTarget, voice: &str, text: &str) -> Result<Spoken, String> {
    use base64::Engine as _;
    hx::guard_quiet(
        config_dir,
        &hx::EgressReq::new(&to.url, &[hx::DataClass::Chat]),
    )?;
    let body =
        serde_json::to_vec(&nyx_core::tts_request_body(text, voice)).map_err(|e| e.to_string())?;
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        overall: Some(TTS_TIMEOUT),
        redirects: 0,
        ..Default::default()
    });
    let resp = agent
        .post(&to.url)
        .header("authorization", &format!("Bearer {}", to.bearer))
        .header("content-type", "application/json")
        .header("user-agent", nyx_agent::USER_AGENT)
        .send_bytes(&body)
        .map_err(|err| match err {
            nyx_core::http::Error::Status { code: 401, .. }
            | nyx_core::http::Error::Status { code: 403, .. } => {
                "xAI didn't accept the Grok sign-in or API key. Check Settings → Account."
                    .to_string()
            }
            nyx_core::http::Error::Status { code, .. } => {
                format!("Text to speech failed (HTTP {code}).")
            }
            nyx_core::http::Error::Transport { .. } => {
                "Couldn't reach xAI for text to speech.".to_string()
            }
        })?;
    let mut audio = Vec::new();
    resp.into_reader()
        .take(AUDIO_MAX + 1)
        .read_to_end(&mut audio)
        .map_err(|_| "Couldn't read the spoken reply.".to_string())?;
    if audio.len() as u64 > AUDIO_MAX {
        return Err("The spoken reply was too large.".into());
    }
    if audio.len() < 32 {
        return Err("xAI sent back no speech.".into());
    }
    Ok(Spoken {
        mime: "audio/mpeg",
        audio: base64::engine::general_purpose::STANDARD.encode(audio),
        line: None,
    })
}

/// On-device pieces run one at a time.
static SPEAK_ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Bumped when the person talks over a reply: pieces of it still waiting
/// for [`SPEAK_ONE`] are dropped instead of spoken.
static HUSHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// What a piece of a hushed reply answers; the page has already let it go.
const HUSHED: &str = "That reply was stopped.";

/// Hushes so far; a piece notes this when the page asks for it.
pub(crate) fn hushes() -> u64 {
    HUSHES.load(std::sync::atomic::Ordering::SeqCst)
}

/// Bump the global reply hush counter and return the new generation.
#[cfg(test)]
pub fn hush_now() -> u64 {
    HUSHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// Result of one hands-free wake-word to `Live` voice turn to STT/TTS pipeline,
/// including barge-in interruption and `WakeConfig.stop_phrases` cancellation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(test)]
pub struct HandsFreeTurnOutcome {
    pub profile_id: String,
    pub turn_samples: usize,
    pub transcript: String,
    pub stopped_by_phrase: bool,
    pub spoken_chunks: usize,
    pub barge_in_triggered: bool,
    pub final_phase: nyx_core::wake_word::WakePhase,
}

/// Execute a hands-free voice turn seeded from `WakePhase::InTurn` (`pre_roll_16k`
/// together with `speech_blocks`), transcribe offline via `stt_wav` (e.g. `Parakeet`),
/// honor `WakeConfig.stop_phrases`, stream TTS via `tts_chunk` (e.g. `Kokoro-82M`),
/// and hush immediately on [`BARGE_IN_MS`](nyx_core::voice_turn::BARGE_IN_MS)
/// barge-in audio (`playback_blocks`).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn run_hands_free_turn_with(
    listen: &mut nyx_core::wake_word::WakeListener,
    profile_id: String,
    pre_roll_16k: &[i16],
    speech_blocks: &[&[i16]],
    reply_text: &str,
    playback_blocks: &[&[i16]],
    stt_wav: impl FnOnce(&[u8]) -> Result<String, String>,
    mut tts_chunk: impl FnMut(&str, u64) -> Result<Spoken, String>,
) -> Result<HandsFreeTurnOutcome, String> {
    use nyx_core::wake_word::WakeAction;

    listen.mark_in_turn();
    let mut live = Live::from_wake_turn(None, Arc::default(), pre_roll_16k, None);
    let mut turn_samples = 0usize;

    for block in speech_blocks {
        let bytes: Vec<u8> = block.iter().flat_map(|s| s.to_le_bytes()).collect();
        for ev in live.push(&bytes)? {
            if let LiveEvent::Turn { .. } = ev {
                break;
            }
        }
    }
    let pending = live.take_turn().or_else(|| {
        live.mic.finish();
        let _ = live.push(&[]);
        live.take_turn()
    });
    if let Some(Pending::Audio { ref samples, .. }) = pending {
        turn_samples = samples.len();
    }
    let transcript = hear(pending, stt_wav)?;
    if matches!(listen.feed_local(&transcript), Ok(WakeAction::Stop)) {
        live.reply_hush();
        let _ = hush_now();
        listen.finish_turn();
        return Ok(HandsFreeTurnOutcome {
            profile_id,
            turn_samples,
            transcript,
            stopped_by_phrase: true,
            spoken_chunks: 0,
            barge_in_triggered: false,
            final_phase: listen.phase(),
        });
    }

    let chunks = live.reply_finish(reply_text);
    let asked = hushes();
    let mut spoken_chunks = 0usize;
    let mut barge_in_triggered = false;

    if !chunks.is_empty() {
        live.listen(true);
        let mut cursor = 0usize;
        for chunk in chunks {
            if let Some(block) = playback_blocks.get(cursor) {
                cursor += 1;
                let bytes: Vec<u8> = block.iter().flat_map(|s| s.to_le_bytes()).collect();
                let events = live.push(&bytes)?;
                if events.iter().any(|ev| matches!(ev, LiveEvent::Started)) {
                    barge_in_triggered = true;
                    live.reply_hush();
                    let _ = hush_now();
                    break;
                }
            }
            if hushes() != asked {
                barge_in_triggered = true;
                break;
            }
            match tts_chunk(&chunk, asked) {
                Ok(_) => spoken_chunks += 1,
                Err(e) if e == HUSHED => {
                    barge_in_triggered = true;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        if !barge_in_triggered {
            for block in playback_blocks.iter().skip(cursor) {
                let bytes: Vec<u8> = block.iter().flat_map(|s| s.to_le_bytes()).collect();
                let events = live.push(&bytes)?;
                if events.iter().any(|ev| matches!(ev, LiveEvent::Started)) {
                    barge_in_triggered = true;
                    live.reply_hush();
                    let _ = hush_now();
                    break;
                }
            }
        }
    }

    listen.finish_turn();
    Ok(HandsFreeTurnOutcome {
        profile_id,
        turn_samples,
        transcript,
        stopped_by_phrase: false,
        spoken_chunks,
        barge_in_triggered,
        final_phase: listen.phase(),
    })
}

/// Said when the on-device voice, needing `mb`, doesn't fit in free memory now.
fn no_room_to_speak(mb: u64) -> String {
    format!(
        "The on-device voice needs about {} GB of free memory, and this computer doesn't have it right now.",
        mb.div_ceil(1024)
    )
}

/// Kokoro in the on-device speech engine. None when the engine or a voice
/// isn't downloaded.
fn speak_on_device(
    config_dir: &Path,
    models_dir: &Path,
    voice: &str,
    text: &str,
    asked: u64,
) -> Option<Result<Spoken, String>> {
    use base64::Engine as _;
    if !ve::tts_installed(config_dir) {
        return None;
    }
    let model = ve::voice_model(models_dir)?;
    // One piece at a time on this computer: the page asks for every piece of
    // a reply at once, and each run loads the whole voice model.
    let _one = SPEAK_ONE.lock().unwrap_or_else(|e| e.into_inner());
    if hushes() != asked {
        return Some(Err(HUSHED.into()));
    }
    // The voice doesn't unload the chat model: that would reload it on every
    // turn. Without room beside it, the piece isn't spoken.
    let Ok(_speaking) = nyx_agent::route::local_resident::reserve(
        nyx_agent::route::local_resident::Kind::Speech,
        nyx_agent::route::local_resident::Mem::ram(model.run_mb),
        false,
    ) else {
        return Some(Err(no_room_to_speak(model.run_mb)));
    };
    // Each piece writes its own new file.
    let out = match ve::claim_speak_file(&std::env::temp_dir()) {
        Ok(out) => out,
        Err(_) => return Some(Err("The on-device voice had nowhere to write.".into())),
    };
    let Some(args) = ve::speak_args(models_dir, model, voice, text, &out) else {
        let _ = std::fs::remove_file(&out);
        return None;
    };
    let mut cmd = nyx_core::proc_util::command(ve::tts_path(config_dir));
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashes up per piece.
        cmd.creation_flags(0x0800_0000);
    }
    let done = run_for(cmd, ON_DEVICE_TIMEOUT).and_then(|()| {
        std::fs::read(&out).map_err(|_| "The on-device voice wrote no audio.".to_string())
    });
    let _ = std::fs::remove_file(&out);
    Some(done.map(|bytes| Spoken {
        mime: "audio/wav",
        audio: base64::engine::general_purpose::STANDARD.encode(bytes),
        line: None,
    }))
}

/// Runs `cmd` to the end, killing it past `limit`.
fn run_for(mut cmd: Command, limit: Duration) -> Result<(), String> {
    let mut child = cmd
        .spawn()
        .map_err(|_| "The on-device voice didn't start.".to_string())?;
    let by = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err("The on-device voice couldn't speak that.".into()),
            Ok(None) if Instant::now() < by => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("The on-device voice timed out.".into());
            }
        }
    }
}

/// Words for the last turn; empty when nothing worth sending was said.
/// The stream's words when it has them within
/// [`crate::stt_stream::HEAR_WAIT`], else one `upload` of the recording.
pub fn hear(
    turn: Option<Pending>,
    upload: impl FnOnce(&[u8]) -> Result<String, String>,
) -> Result<String, String> {
    let (samples, news) = match turn {
        None => return Ok(String::new()),
        Some(Pending::Words(words)) => return Ok(words),
        Some(Pending::Audio { samples, news }) => (samples, news),
    };
    let streamed =
        news.and_then(|n| crate::stt_stream::final_words(&n, crate::stt_stream::HEAR_WAIT));
    if let Some(words) = streamed {
        return Ok(words);
    }
    match upload(&wav(&samples, RATE)) {
        Ok(words) => Ok(words),
        // A cough or a door: listen again.
        Err(e) if e == crate::voice::EMPTY => Ok(String::new()),
        Err(e) => Err(e),
    }
}

fn models_dir(config_dir: &Path) -> std::path::PathBuf {
    crate::local_ai::models_dir().unwrap_or_else(|| config_dir.join("models"))
}

/// Each listen's stream, for the chat voice mode is in then, when `target`
/// (the shared voice router) puts Grok Voice 3 first for it: a chat that runs
/// here keeps the open mic on this computer. Each listen re-checks auth and
/// routing: a key or mode changed while voice mode is on takes effect on the
/// next listen.
fn opener(
    dir: std::path::PathBuf,
    chat: Arc<Mutex<String>>,
    target: fn(&Path, &str) -> Option<crate::stt_stream::StreamTarget>,
) -> Opener {
    Box::new(move || {
        let id = chat.lock().unwrap_or_else(|e| e.into_inner()).clone();
        target(&dir, &id).and_then(|to| crate::stt_stream::open(&dir, &to))
    })
}

/// Off the main thread: reads config/keychain, marks the voice session active
/// for reply routing, starts any needed local voice asset download, and opens
/// the first STT stream if Grok Voice 3 is planned first for
/// `conversation_id`.
#[tauri::command]
pub(crate) async fn voice_live_start(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::ShellState>,
    conversation_id: Option<String>,
) -> Result<(), String> {
    crate::capabilities::needs(crate::capabilities::current().voice, "Voice")?;
    let dir = state.config_dir.clone();
    let id = conversation_id.unwrap_or_default();
    crate::off_main(move || {
        voice_route::set_session_active(true);
        // Open-mic owns the mic: pause always-listen wake matching.
        crate::wake_word::set_voice_busy_flag(true);
        let cfg = voice_route::read(&dir);
        let models = models_dir(&dir);
        let mut missing = Vec::new();
        // Also while xAI stands in for a chat that runs here.
        if voice_route::wants_download(
            &cfg,
            StageKind::Stt,
            &crate::voice::stt_env(&dir, &models, &id),
        ) {
            missing.push(crate::voice::STT_MODEL_ID.to_string());
        }
        if voice_route::wants_download(&cfg, StageKind::Tts, &tts_env(&dir, &models, &id)) {
            missing.push(TTS_MODEL_ID.to_string());
        }
        if !missing.is_empty() {
            let _ = crate::model_library::download(app, dir.clone(), missing);
        }
        let chat = Arc::new(Mutex::new(id));
        let open = opener(dir, chat.clone(), crate::stt_stream::target_for);
        let live = Live::new_for(Some(open), chat);
        *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(live);
    })
    .await
}

/// Voice mode moved to `conversation_id`: later streams follow its need, and
/// one a chat that runs here may not have goes now.
#[tauri::command]
pub(crate) async fn voice_live_chat(conversation_id: Option<String>) -> Result<(), String> {
    let id = conversation_id.unwrap_or_default();
    crate::off_main(move || {
        // Only the chat's own need, no keychain read: a stream it may not
        // have goes before more of the turn reaches xAI. The next listen
        // plans the rest.
        let stream_ok = crate::voice::chat_may_stream(&id);
        with(|live| live.set_chat(&id, stream_ok))
    })
    .await?
}

/// Voice mode off: any turn under way is dropped.
#[tauri::command]
pub(crate) fn voice_live_stop() {
    voice_route::set_session_active(false);
    SESSION.lock().unwrap_or_else(|e| e.into_inner()).take();
    crate::wake_word::set_voice_busy_flag(false);
}

/// Route a 16 kHz mono s16le block to the always-on wake ring buffer when
/// voice mode does not own the mic. Returns `Ok(None)` while voice mode is active.
pub(crate) fn push_to_wake_if_idle(
    config_dir: &Path,
    bytes: &[u8],
) -> Result<Option<crate::wake_word::WakeAudioOutcome>, String> {
    if crate::wake_word::is_voice_busy()
        || SESSION.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    {
        return Ok(None);
    }
    crate::wake_word::push_pcm_bytes(config_dir, bytes).map(Some)
}

/// One block of the open mic (base64 of 16 kHz mono s16le).
#[tauri::command]
pub(crate) fn voice_live_push(block: String) -> Result<Vec<LiveEvent>, String> {
    use base64::Engine as _;
    if block.len() / 4 * 3 > BLOCK_MAX + 3 {
        return Err(BAD_BLOCK.into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(block.trim())
        .map_err(|_| BAD_BLOCK.to_string())?;
    let (events, reopen) = with(|live| (live.push(&bytes), live.take_reopen()))?;
    if reopen {
        // Off the main thread: opening reads the OS keychain.
        tauri::async_runtime::spawn_blocking(|| then_open(&SESSION, |live| live.wants_stream()));
    }
    events
}

/// `change` under the session lock, then the stream it wants opened with
/// the lock let go: the opener reads the OS keychain, and the page's mic
/// blocks (on the main thread) must not wait for that.
fn then_open(
    cell: &Mutex<Option<Live>>,
    change: impl FnOnce(&mut Live) -> bool,
) -> Result<(), String> {
    let lent = with_in(cell, |live| {
        if change(live) {
            live.lend_opener().map(|open| (live.epoch, open))
        } else {
            None
        }
    })?;
    if let Some((epoch, mut open)) = lent {
        let link = open();
        // Voice mode turned off meanwhile (and maybe on again): the stream
        // just goes.
        let _ = with_in(cell, |live| live.take_back_from(epoch, open, link));
    }
    Ok(())
}

/// Off the main thread: a listen may open a stream.
#[tauri::command]
pub(crate) async fn voice_live_listen(playing: bool) -> Result<(), String> {
    crate::off_main(move || then_open(&SESSION, |live| live.restart(playing))).await?
}

/// Off the main thread: the end of a reply may open a stream.
#[tauri::command]
pub(crate) async fn voice_live_playing(playing: bool) -> Result<(), String> {
    crate::off_main(move || then_open(&SESSION, |live| live.playing_changed(playing))).await?
}

#[tauri::command]
pub(crate) fn voice_live_finish() -> Result<(), String> {
    with(Live::finish)
}

/// The last turn's words in `conversation_id` (empty: listen again), with
/// the line naming the engine that heard them. Streamed words carry none:
/// streams only open for chats that run online.
#[tauri::command]
pub(crate) async fn voice_live_hear(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::ShellState>,
    conversation_id: Option<String>,
) -> Result<crate::voice::Transcript, String> {
    let turn = with(Live::take_turn)?;
    let dir = state.config_dir.clone();
    let chat = conversation_id.unwrap_or_default();
    crate::off_main(move || {
        let line = std::cell::Cell::new(None);
        let words = hear(turn, |wav| {
            crate::voice::transcribe_with(Some(&app), &dir, &chat, wav).map(|heard| {
                line.set(heard.line);
                heard.words
            })
        })?;
        Ok(crate::voice::Transcript {
            words,
            line: line.take(),
        })
    })
    .await?
}

#[tauri::command]
pub(crate) fn voice_reply_feed(delta: String) -> Result<Vec<String>, String> {
    with(|live| live.reply_feed(&delta))
}

#[tauri::command]
pub(crate) fn voice_reply_finish(whole: String) -> Result<Vec<String>, String> {
    with(|live| live.reply_finish(&whole))
}

/// A reply already in the chat as pieces for [`voice_speak`], for its Listen
/// button. Voice mode need not be on.
#[tauri::command]
pub(crate) async fn voice_pieces(text: String) -> Result<Vec<String>, String> {
    crate::off_main(move || reply_pieces(&text)).await
}

#[tauri::command]
pub(crate) fn voice_reply_hush() -> Result<(), String> {
    HUSHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    with(Live::reply_hush)
}

/// One piece of a reply from `conversation_id` as speech, in the chat's
/// voice: a reply that ends after a chat switch is still spoken by its own
/// chat's need.
#[tauri::command]
pub(crate) async fn voice_speak(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::ShellState>,
    text: String,
    conversation_id: Option<String>,
) -> Result<Spoken, String> {
    crate::capabilities::needs(crate::capabilities::current().voice, "Voice")?;
    let dir = state.config_dir.clone();
    let voice = crate::personality::speech_voice();
    // Taken as the page asks, so a hush that comes later drops this piece.
    let asked = hushes();
    let chat = conversation_id.unwrap_or_default();
    crate::off_main(move || {
        speak_with(
            Some(&app),
            &dir,
            &models_dir(&dir),
            &chat,
            voice,
            &text,
            asked,
        )
    })
    .await?
}

#[tauri::command]
pub(crate) async fn get_voice_route(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<VoiceRouteConfig, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || crate::voice::voice_route_config(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_voice_route(
    state: tauri::State<'_, crate::ShellState>,
    config: VoiceRouteConfig,
) -> Result<VoiceRouteConfig, String> {
    let dir = state.config_dir.clone();
    crate::off_main_in_turn(move || voice_route::write(&dir, config)).await?
}

#[cfg(test)]
#[path = "voice_live_tests.rs"]
mod tests;
