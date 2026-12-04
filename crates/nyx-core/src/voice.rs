use serde_json::{json, Value};

use crate::attach::TEXT_FILE_CAP;
use crate::chat::XAI_BASE;
use crate::chat_view::assistant_prose;
use crate::stream::StreamTokenKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceState {
    Idle,
    Ready,
    Listening,
    /// The turn was heard; the reply is on its way.
    Thinking,
    Speaking,
    Hands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscribeRoute {
    Xai,
    Local,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeyGrokAction {
    Start,
    BargeIn,
    Halt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeyGrokRoute {
    Realtime,
    PushToTalk,
    None,
}

pub const DEFAULT_VOICE_MODEL: &str = "grok-voice-3.0";
/// xAI realtime `session.voice` and TTS `voice_id`. Cabin voice mode is Ara.
pub const DEFAULT_VOICE: &str = "ara";
/// TTS voices a personality's `voice_hint` can pick.
pub const TTS_VOICES: &[&str] = &["ara", "eve", "leo", "rex", "sal"];

/// The TTS voice for a personality's hint: a listed voice id (any case), else the default.
pub fn tts_voice(hint: Option<&str>) -> &'static str {
    let hint = hint
        .map(|h| h.trim().to_ascii_lowercase())
        .unwrap_or_default();
    TTS_VOICES
        .iter()
        .copied()
        .find(|v| *v == hint)
        .unwrap_or(DEFAULT_VOICE)
}

/// Hide the voice strip this long after Ready. Listening / Speaking stay up.
pub const VOICE_READY_HIDE_MS: u64 = 1000;

pub fn voice_mode_active(state: VoiceState, sock_live: bool) -> bool {
    sock_live || !matches!(state, VoiceState::Idle)
}

pub fn voice_mode_label(state: VoiceState) -> &'static str {
    match state {
        VoiceState::Idle | VoiceState::Ready | VoiceState::Hands => "Ready",
        VoiceState::Listening => "Listening",
        VoiceState::Thinking => "Thinking",
        VoiceState::Speaking => "Speaking",
    }
}

/// Strip stays up while live. Ready auto-hides after [`VOICE_READY_HIDE_MS`].
pub fn voice_strip_visible(state: VoiceState, ready_elapsed_ms: u64) -> bool {
    match state {
        VoiceState::Listening | VoiceState::Thinking | VoiceState::Speaking | VoiceState::Hands => {
            true
        }
        VoiceState::Ready => ready_elapsed_ms < VOICE_READY_HIDE_MS,
        VoiceState::Idle => false,
    }
}

/// Failed STT must not stay Listening. Hold → Ready so the strip can hide.
pub fn voice_state_after_ptt_stt(voice_on: bool, stt_ok: bool) -> VoiceState {
    match ptt_after_stt(voice_on, stt_ok) {
        PttLine::Leave => VoiceState::Idle,
        PttLine::Hold => VoiceState::Ready,
        PttLine::Listen => VoiceState::Listening,
        PttLine::Chat => VoiceState::Thinking,
    }
}

pub fn dedicated_voice_model(user: &str) -> String {
    let u = user.trim();
    if u.contains("voice") || u.contains("realtime") {
        u.to_string()
    } else {
        DEFAULT_VOICE_MODEL.to_string()
    }
}

pub fn voice_session_url(model: &str) -> String {
    format!(
        "wss://api.x.ai/v1/realtime?model={}",
        dedicated_voice_model(model)
    )
}

/// A quiet minute with nobody talking: voice mode pauses itself.
pub const VOICE_PAUSED: &str =
    "VOICE_RECEIPT: Voice paused after a quiet minute. Tap the mic to talk again.";

pub fn is_voice_error(s: &str) -> bool {
    s.starts_with("VOICE_RECEIPT:")
}

pub const RECORDERS: &[&str] = &["arecord", "ffmpeg", "sox", "rec"];
pub const TRANSCRIBERS: &[&str] = &["whisper", "whisper-cli", "whisper.cpp", "faster-whisper"];

pub fn hey_grok_on_press(voice: VoiceState, hands_on: bool) -> HeyGrokAction {
    if hands_on {
        return HeyGrokAction::Halt;
    }
    match voice {
        VoiceState::Idle | VoiceState::Ready => HeyGrokAction::Start,
        VoiceState::Listening | VoiceState::Thinking | VoiceState::Speaking => {
            HeyGrokAction::BargeIn
        }
        VoiceState::Hands => HeyGrokAction::Halt,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceEvent {
    Start,
    Open,
    Close,
    Error(String),
    Transcript {
        text: String,
        final_: bool,
        role: VoiceRole,
        replace: bool,
    },
    AudioOut {
        pcm_b64: String,
    },
    AudioEnd,
    BargeIn,
    Hands,
    Halt,
    Fallback,
}

pub fn reduce_voice_state(state: VoiceState, event: &VoiceEvent) -> VoiceState {
    match event {
        VoiceEvent::Start | VoiceEvent::Open => {
            if state == VoiceState::Hands {
                VoiceState::Hands
            } else {
                VoiceState::Listening
            }
        }
        VoiceEvent::Transcript { role, .. } => match role {
            VoiceRole::User => VoiceState::Listening,
            VoiceRole::Assistant => {
                if state == VoiceState::Hands {
                    VoiceState::Hands
                } else if state == VoiceState::Speaking {
                    VoiceState::Speaking
                } else {
                    VoiceState::Listening
                }
            }
        },
        VoiceEvent::AudioOut { .. } => {
            if state == VoiceState::Hands {
                VoiceState::Hands
            } else {
                VoiceState::Speaking
            }
        }
        VoiceEvent::AudioEnd => {
            if state == VoiceState::Hands {
                VoiceState::Hands
            } else {
                VoiceState::Listening
            }
        }
        VoiceEvent::BargeIn => VoiceState::Listening,
        VoiceEvent::Hands => VoiceState::Hands,
        VoiceEvent::Halt | VoiceEvent::Close => VoiceState::Idle,
        VoiceEvent::Error(_) | VoiceEvent::Fallback => VoiceState::Idle,
    }
}

pub fn should_mute_speaker(quiet_hours: bool) -> bool {
    quiet_hours
}

pub fn voice_can_connect(bearer: &str) -> bool {
    !bearer.trim().is_empty()
}

pub fn speech_can_connect(bearer: &str) -> bool {
    voice_can_connect(bearer)
}

pub fn realtime_can_connect(api_key: &str, access_token: &str) -> bool {
    crate::oauth::has_auth(api_key, access_token)
}

pub fn hey_grok_route(has_api_key: bool, has_speech_auth: bool, has_local: bool) -> HeyGrokRoute {
    if has_speech_auth || has_local || has_api_key {
        HeyGrokRoute::PushToTalk
    } else {
        HeyGrokRoute::None
    }
}

/// Rides in front of a turn whose reply will be spoken aloud.
pub const VOICE_TALK_STYLE: &str = "This reply will be spoken aloud. Open with one short \
sentence that answers. Keep it brief and conversational, like talking across the room. \
No lists, tables, headings, code, markdown or links; say numbers and times plainly.";

/// TTS script for a chat complete. Thinking / `THINKING:` / protocol stay off the speaker.
pub fn voice_tts_script(complete: &str) -> String {
    assistant_prose(complete)
}

pub fn parse_realtime_event(v: &Value) -> Option<VoiceEvent> {
    let t = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
    match t {
        "session.created" | "session.updated" => Some(VoiceEvent::Open),
        "input_audio_buffer.speech_started" => Some(VoiceEvent::BargeIn),
        "input_audio_buffer.speech_stopped" => Some(VoiceEvent::AudioEnd),
        "response.audio.delta" | "response.output_audio.delta" => Some(VoiceEvent::AudioOut {
            pcm_b64: v
                .get("delta")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
        }),
        "response.audio.done" | "response.output_audio.done" | "response.done" => {
            Some(VoiceEvent::AudioEnd)
        }
        "response.audio_transcript.delta"
        | "response.output_audio_transcript.delta"
        | "response.text.delta"
        | "response.output_text.delta"
        | "conversation.item.input_audio_transcription.delta" => Some(VoiceEvent::Transcript {
            text: parse_voice_event_text(v).unwrap_or_default(),
            final_: false,
            role: if t.starts_with("response.") {
                VoiceRole::Assistant
            } else {
                VoiceRole::User
            },
            replace: false,
        }),
        "conversation.item.input_audio_transcription.updated" => Some(VoiceEvent::Transcript {
            text: parse_voice_event_text(v).unwrap_or_default(),
            final_: false,
            role: VoiceRole::User,
            replace: true,
        }),
        "response.audio_transcript.done"
        | "response.output_audio_transcript.done"
        | "response.text.done"
        | "response.output_text.done"
        | "conversation.item.input_audio_transcription.completed" => Some(VoiceEvent::Transcript {
            text: parse_voice_event_text(v).unwrap_or_default(),
            final_: true,
            role: if t.starts_with("response.") {
                VoiceRole::Assistant
            } else {
                VoiceRole::User
            },
            replace: true,
        }),
        "error" => Some(VoiceEvent::Error(
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("voice error")
                .to_string(),
        )),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CabinEyesState {
    Off,
    Armed,
    Seeing,
    EmptyChair,
}

pub fn should_attach_cabin_frame(state: CabinEyesState, user_opt_in: bool) -> bool {
    user_opt_in && matches!(state, CabinEyesState::Seeing)
}

pub fn should_capture_before_chat(triggered: bool) -> bool {
    triggered
}

pub fn cabin_eyes_for_turn(user_opt_in: bool, triggered: bool, has_frame: bool) -> CabinEyesState {
    if !user_opt_in {
        CabinEyesState::Off
    } else if triggered && has_frame {
        CabinEyesState::Seeing
    } else {
        CabinEyesState::Armed
    }
}

pub fn voice_transcript_sends_chat(live_duplex: bool) -> bool {
    !live_duplex
}

pub fn hey_grok_starts_ptt(sock_live: bool, running: bool) -> bool {
    !sock_live && !running
}

/// What a finished PTT listen should do. The line stays up until the user leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PttLine {
    Leave,
    Listen,
    Chat,
    /// Stay live and surface the receipt. Do not spawn listen (instant STT fail would tight-loop).
    Hold,
}

/// After STT: chat on success. On failure stay live but do not immediately listen again.
pub fn ptt_after_stt(voice_on: bool, stt_ok: bool) -> PttLine {
    if !voice_on {
        PttLine::Leave
    } else if stt_ok {
        PttLine::Chat
    } else {
        PttLine::Hold
    }
}

/// After TTS (or a skipped speak), listen again unless they turned voice off.
pub fn ptt_after_speak(voice_on: bool) -> bool {
    voice_on
}

pub fn live_pcm_argv(bin: &str) -> Option<&'static [&'static str]> {
    match bin {
        "arecord" => Some(&["-q", "-t", "raw", "-f", "S16_LE", "-r", "24000", "-c", "1"]),
        "ffmpeg" => Some(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "pulse",
            "-i",
            "default",
            "-ac",
            "1",
            "-ar",
            "24000",
            "-f",
            "s16le",
            "pipe:1",
        ]),
        _ => None,
    }
}

/// 100 ms of s16le mono at 24 kHz.
pub fn live_pcm_frame_bytes() -> usize {
    24000 / 10 * 2
}

pub fn voice_log_role(ev: &VoiceEvent) -> Option<(&'static str, &str)> {
    match ev {
        VoiceEvent::Transcript {
            text,
            final_: true,
            role,
            ..
        } if !text.trim().is_empty() => {
            let role = match role {
                VoiceRole::User => "user",
                VoiceRole::Assistant => "assistant",
            };
            Some((role, text.as_str()))
        }
        _ => None,
    }
}

pub fn voice_stream_token(ev: &VoiceEvent) -> Option<(&'static str, &str, StreamTokenKind)> {
    match ev {
        VoiceEvent::Transcript {
            text,
            final_,
            role,
            replace,
        } if !text.trim().is_empty() => {
            let role = match role {
                VoiceRole::User => "user",
                VoiceRole::Assistant => "assistant",
            };
            let kind = if *final_ || *replace {
                StreamTokenKind::Replace
            } else {
                StreamTokenKind::Delta
            };
            Some((role, text.as_str(), kind))
        }
        _ => None,
    }
}

/// Strip a WAV container so realtime appends get raw PCM.
pub fn pcm_from_capture(bytes: &[u8]) -> &[u8] {
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        let mut i = 12usize;
        while i + 8 <= bytes.len() {
            let id = &bytes[i..i + 4];
            let sz = u32::from_le_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]])
                as usize;
            i += 8;
            if id == b"data" {
                let end = (i + sz).min(bytes.len());
                return bytes.get(i..end).unwrap_or(&[]);
            }
            i = i.saturating_add(sz);
        }
        return bytes.get(44..).unwrap_or(&[]);
    }
    bytes
}

pub fn stt_url() -> String {
    format!("{XAI_BASE}/stt")
}

pub fn tts_url() -> String {
    format!("{XAI_BASE}/tts")
}

pub fn tts_request_body(text: &str, voice: &str) -> Value {
    let mut end = TEXT_FILE_CAP.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    json!({
        "text": text,
        "voice_id": voice,
        "language": "en",
    })
}

/// Optional PII redaction on `/v1/stt`. An empty `redact` sends nothing extra
/// (the default). With redaction on, the returned `text` already carries the
/// tags in place of the personal data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SttRedact {
    pub redact: Vec<String>,
}

impl SttRedact {
    /// The Redact PII switch: personal data (`pii`), card details (`pci`),
    /// and the bank account and routing numbers that neither group covers.
    pub fn pii() -> Self {
        Self {
            redact: ["pii", "pci", "bank_account", "routing_number"]
                .map(String::from)
                .to_vec(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.redact.is_empty()
    }
}

/// The reply's `text`, trimmed; `None` when it is missing or blank.
pub fn parse_stt_text(body: &Value) -> Option<String> {
    body.get("text")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

pub fn transcribe_route(has_key: bool, has_local: bool) -> TranscribeRoute {
    if has_key {
        TranscribeRoute::Xai
    } else if has_local {
        TranscribeRoute::Local
    } else {
        TranscribeRoute::None
    }
}

pub fn parse_voice_event_text(body: &Value) -> Option<String> {
    if let Some(t) = body.get("transcript").and_then(|v| v.as_str()) {
        let t = t.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    body.get("delta")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn stt_field(out: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
    );
    out.extend_from_slice(value.as_bytes());
    out.extend_from_slice(b"\r\n");
}

/// `file` must be last in the multipart body. Repeated `redact` fields come
/// before it when `opts` is set.
pub fn stt_multipart(
    wav: &[u8],
    filename: &str,
    boundary: &str,
    opts: Option<&SttRedact>,
) -> Vec<u8> {
    let mut out = Vec::new();
    stt_field(&mut out, boundary, "language", "en");
    stt_field(&mut out, boundary, "format", "true");
    if let Some(opts) = opts.filter(|o| !o.is_empty()) {
        for group in &opts.redact {
            let group = group.trim();
            if !group.is_empty() {
                stt_field(&mut out, boundary, "redact", group);
            }
        }
    }
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(wav);
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{fold_stream_token, StreamTokenKind};

    #[test]
    fn tts_request_body_caps_text() {
        let huge = "a".repeat(TEXT_FILE_CAP + 8);
        let body = tts_request_body(&huge, DEFAULT_VOICE);
        let text = body.get("text").and_then(|v| v.as_str()).unwrap();
        assert!(
            text.len() <= TEXT_FILE_CAP,
            "TTS must not serialize an 8MB complete: {}",
            text.len()
        );
    }

    #[test]
    fn hey_and_url() {
        assert_eq!(
            dedicated_voice_model("grok-3-mini-fast"),
            DEFAULT_VOICE_MODEL
        );
        assert!(voice_session_url("").contains("grok-voice-3.0"));
        assert!(is_voice_error("VOICE_RECEIPT: arecord missing"));
        assert!(!is_voice_error("hey grok flash the pi"));
        assert_eq!(
            hey_grok_on_press(VoiceState::Idle, false),
            HeyGrokAction::Start
        );
        assert_eq!(
            hey_grok_on_press(VoiceState::Listening, false),
            HeyGrokAction::BargeIn
        );
        assert_eq!(
            hey_grok_on_press(VoiceState::Idle, true),
            HeyGrokAction::Halt
        );
        assert_eq!(
            hey_grok_on_press(VoiceState::Hands, false),
            HeyGrokAction::Halt
        );
        let ev = parse_realtime_event(&serde_json::json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": "hey grok"
        }))
        .unwrap();
        assert_eq!(
            ev,
            VoiceEvent::Transcript {
                text: "hey grok".into(),
                final_: true,
                role: VoiceRole::User,
                replace: true,
            }
        );
        assert_eq!(
            reduce_voice_state(VoiceState::Idle, &VoiceEvent::Start),
            VoiceState::Listening
        );
        assert!(voice_can_connect("xai-1"));
        assert!(!voice_can_connect(""));
        assert!(should_mute_speaker(true));
        assert_eq!(
            reduce_voice_state(
                VoiceState::Speaking,
                &VoiceEvent::Transcript {
                    text: "hello".into(),
                    final_: false,
                    role: VoiceRole::Assistant,
                    replace: false,
                }
            ),
            VoiceState::Speaking,
            "assistant transcript deltas must not demote Speaking"
        );
        assert_eq!(
            reduce_voice_state(
                VoiceState::Speaking,
                &VoiceEvent::Transcript {
                    text: "hey".into(),
                    final_: false,
                    role: VoiceRole::User,
                    replace: false,
                }
            ),
            VoiceState::Listening
        );
        assert!(should_attach_cabin_frame(CabinEyesState::Seeing, true));
        assert!(!should_attach_cabin_frame(CabinEyesState::Off, true));
        assert!(should_capture_before_chat(true));
        assert!(!should_capture_before_chat(false));
        assert_eq!(
            cabin_eyes_for_turn(true, true, true),
            CabinEyesState::Seeing
        );
        assert_eq!(
            cabin_eyes_for_turn(true, false, true),
            CabinEyesState::Armed
        );
        assert_eq!(
            cabin_eyes_for_turn(true, true, false),
            CabinEyesState::Armed
        );
        assert_eq!(cabin_eyes_for_turn(false, true, true), CabinEyesState::Off);
        assert!(should_attach_cabin_frame(
            cabin_eyes_for_turn(true, true, true),
            true
        ));
        assert!(!should_attach_cabin_frame(
            cabin_eyes_for_turn(true, false, true),
            true
        ));
        assert_eq!(stt_url(), "https://api.x.ai/v1/stt");
        assert_eq!(tts_url(), "https://api.x.ai/v1/tts");
        assert_eq!(
            parse_stt_text(&serde_json::json!({ "text": " flash the pi " })).as_deref(),
            Some("flash the pi")
        );
        assert_eq!(
            parse_stt_text(&serde_json::json!({
                "text": "ssn [SSN_1]",
                "redacted_text": "ssn 123-45-6789"
            }))
            .as_deref(),
            Some("ssn [SSN_1]")
        );
        assert_eq!(transcribe_route(true, false), TranscribeRoute::Xai);
        assert_eq!(transcribe_route(false, true), TranscribeRoute::Local);
        assert_eq!(transcribe_route(false, false), TranscribeRoute::None);
        let ev = serde_json::json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": "hey grok"
        });
        assert_eq!(parse_voice_event_text(&ev).as_deref(), Some("hey grok"));
        let tts = tts_request_body("hello", DEFAULT_VOICE);
        assert_eq!(tts["voice_id"], "ara");
        assert_eq!(tts["text"], "hello");
        assert_eq!(DEFAULT_VOICE, "ara");
        assert!(!voice_mode_active(VoiceState::Idle, false));
        assert!(voice_mode_active(VoiceState::Listening, false));
        assert!(voice_mode_active(VoiceState::Ready, false));
        assert!(voice_mode_active(VoiceState::Idle, true));
        assert_eq!(voice_mode_label(VoiceState::Listening), "Listening");
        assert_eq!(voice_mode_label(VoiceState::Speaking), "Speaking");
        assert_eq!(voice_mode_label(VoiceState::Ready), "Ready");
        assert_eq!(voice_mode_label(VoiceState::Thinking), "Thinking");
        assert!(voice_strip_visible(VoiceState::Thinking, 5_000));
        assert_eq!(
            voice_state_after_ptt_stt(true, true),
            VoiceState::Thinking,
            "a heard turn shows Thinking until the reply speaks"
        );
        assert!(is_voice_error(VOICE_PAUSED));
        assert_eq!(
            hey_grok_on_press(VoiceState::Ready, false),
            HeyGrokAction::Start
        );
        assert!(voice_strip_visible(VoiceState::Listening, 5_000));
        assert!(voice_strip_visible(VoiceState::Speaking, 5_000));
        assert!(voice_strip_visible(VoiceState::Ready, 0));
        assert!(voice_strip_visible(VoiceState::Ready, 999));
        assert!(!voice_strip_visible(VoiceState::Ready, VOICE_READY_HIDE_MS));
        assert!(!voice_strip_visible(VoiceState::Idle, 0));
        assert_eq!(voice_state_after_ptt_stt(true, false), VoiceState::Ready);
        assert_eq!(voice_state_after_ptt_stt(false, false), VoiceState::Idle);
        let form = stt_multipart(b"RIFF", "grokhub-voice.wav", "bound", None);
        let s = String::from_utf8_lossy(&form);
        assert!(s.find("name=\"language\"").unwrap() < s.find("name=\"file\"").unwrap());
        assert!(s.contains("filename=\"grokhub-voice.wav\""));
        assert!(!s.contains("name=\"redact\""));
        assert!(!s.contains("show_redacted_text"));
        let pii = stt_multipart(b"RIFF", "voice.wav", "b", Some(&SttRedact::pii()));
        let pii = String::from_utf8_lossy(&pii);
        assert!(
            pii.find("name=\"redact\"").unwrap() < pii.find("name=\"file\"").unwrap(),
            "{pii}"
        );
        assert!(pii.contains("name=\"redact\"\r\n\r\npii\r\n"));
        assert!(!pii.contains("show_redacted_text"), "{pii}");
        let pci = SttRedact {
            redact: vec!["pii".into(), "pci".into()],
        };
        let both_bytes = stt_multipart(b"x", "a.wav", "z", Some(&pci));
        let both = String::from_utf8_lossy(&both_bytes);
        assert_eq!(both.matches("name=\"redact\"").count(), 2, "{both}");
        assert!(!both.contains("show_redacted_text"));
    }

    #[test]
    fn pii_redaction_asks_for_the_tagged_text_only_and_reads_it() {
        let batch = stt_multipart(b"RIFF", "voice.wav", "b", Some(&SttRedact::pii()));
        let batch = String::from_utf8_lossy(&batch);
        assert_eq!(batch.matches("name=\"redact\"\r\n\r\npii\r\n").count(), 1);
        assert!(!batch.contains("show_redacted_text"), "{batch}");
        let stream = crate::stt_stream::stt_stream_url_with(&[], Some(&SttRedact::pii()));
        assert!(
            stream.ends_with(
                "&format=true&redact=pii&redact=pci&redact=bank_account&redact=routing_number"
            ),
            "{stream}"
        );
        let reply = serde_json::json!({
            "text": "my name is [NAME_1]",
            "redacted_text": "my name is Jane Doe"
        });
        assert_eq!(
            parse_stt_text(&reply).as_deref(),
            Some("my name is [NAME_1]")
        );
    }

    #[test]
    fn redact_pii_asks_xai_to_mask_card_bank_and_routing_numbers_too() {
        let batch = stt_multipart(b"RIFF", "voice.wav", "b", Some(&SttRedact::pii()));
        let batch = String::from_utf8_lossy(&batch);
        let groups: Vec<&str> = batch
            .split("name=\"redact\"\r\n\r\n")
            .skip(1)
            .map(|rest| rest.split("\r\n").next().unwrap_or(""))
            .collect();
        assert_eq!(groups, ["pii", "pci", "bank_account", "routing_number"]);
        let stream = crate::stt_stream::stt_stream_url_with(&[], Some(&SttRedact::pii()));
        assert!(
            stream.ends_with(
                "&format=true&redact=pii&redact=pci&redact=bank_account&redact=routing_number"
            ),
            "{stream}"
        );
    }

    #[test]
    fn oauth_speech_and_api_key_realtime() {
        assert_eq!(DEFAULT_VOICE_MODEL, "grok-voice-3.0");
        assert!(voice_session_url("").contains("grok-voice-3.0"));
        assert!(voice_session_url("grok-voice-latest").contains("grok-voice-latest"));
        assert_eq!(dedicated_voice_model(""), "grok-voice-3.0");
        assert_eq!(
            dedicated_voice_model("grok-voice-think-fast-2.0"),
            "grok-voice-think-fast-2.0",
            "an explicit older voice model is kept"
        );
        assert_eq!(hey_grok_route(true, true, false), HeyGrokRoute::PushToTalk);
        assert_eq!(hey_grok_route(true, false, false), HeyGrokRoute::PushToTalk);
        assert_eq!(hey_grok_route(false, true, false), HeyGrokRoute::PushToTalk);
        assert_eq!(hey_grok_route(false, false, true), HeyGrokRoute::PushToTalk);
        assert_eq!(hey_grok_route(false, false, false), HeyGrokRoute::None);
        assert_eq!(
            voice_tts_script("THINKING:\nplan the night\n\nI'll look."),
            "I'll look."
        );
        assert_eq!(voice_tts_script("<think>plan</think>\nHello."), "Hello.");
        assert!(voice_tts_script("THINKING:\nonly thought").is_empty());
        assert!(!voice_tts_script("I'll look.\nHOST_CMD: echo hi\nDone.").contains("HOST_CMD"));
        assert!(realtime_can_connect("xai-k", ""));
        assert!(realtime_can_connect("", "tok"));
        assert!(realtime_can_connect("xai-k", "tok"));
        assert!(!realtime_can_connect("", ""));
        assert!(speech_can_connect("tok"));
        assert!(speech_can_connect("xai-k"));
        assert!(!speech_can_connect(""));
        assert!(!voice_transcript_sends_chat(true));
        assert!(voice_transcript_sends_chat(false));
        assert!(!hey_grok_starts_ptt(true, false));
        assert!(hey_grok_starts_ptt(false, false));
        assert!(!hey_grok_starts_ptt(false, true));
        assert_eq!(ptt_after_stt(true, true), PttLine::Chat);
        assert_eq!(ptt_after_stt(true, false), PttLine::Hold);
        assert_eq!(ptt_after_stt(false, true), PttLine::Leave);
        assert_eq!(ptt_after_stt(false, false), PttLine::Leave);
        assert!(ptt_after_speak(true));
        assert!(!ptt_after_speak(false));
        let ev = parse_realtime_event(&serde_json::json!({
            "type": "response.output_audio.delta",
            "delta": "AAAA"
        }))
        .unwrap();
        match ev {
            VoiceEvent::AudioOut { pcm_b64 } => assert_eq!(pcm_b64, "AAAA"),
            other => panic!("{other:?}"),
        }
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&[36, 0, 0, 0]);
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&[16, 0, 0, 0]);
        wav.extend_from_slice(&[1, 0, 1, 0]);
        wav.extend_from_slice(&24000u32.to_le_bytes());
        wav.extend_from_slice(&48000u32.to_le_bytes());
        wav.extend_from_slice(&[2, 0, 16, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&4u32.to_le_bytes());
        wav.extend_from_slice(b"PCM!");
        assert_eq!(pcm_from_capture(&wav), b"PCM!");
        assert_eq!(pcm_from_capture(b"raw-pcm"), b"raw-pcm");
        assert_eq!(transcribe_route(true, false), TranscribeRoute::Xai);
        assert_eq!(transcribe_route(false, true), TranscribeRoute::Local);
    }

    #[test]
    fn duplex_pcm_and_transcript_roles() {
        let arecord = live_pcm_argv("arecord").expect("arecord argv");
        assert!(arecord.contains(&"raw"));
        assert!(!arecord.contains(&"wav"));
        assert!(arecord.contains(&"24000"));
        let ffmpeg = live_pcm_argv("ffmpeg").expect("ffmpeg argv");
        assert!(ffmpeg.contains(&"s16le"));
        assert!(ffmpeg.contains(&"pipe:1"));
        assert!(live_pcm_argv("sox").is_none());
        assert_eq!(live_pcm_frame_bytes(), 4800);
        let user = parse_realtime_event(&serde_json::json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": "hey grok"
        }))
        .unwrap();
        match &user {
            VoiceEvent::Transcript {
                role: VoiceRole::User,
                text,
                final_,
                ..
            } => {
                assert_eq!(text, "hey grok");
                assert!(final_);
            }
            other => panic!("{other:?}"),
        }
        let asst = parse_realtime_event(&serde_json::json!({
            "type": "response.audio_transcript.done",
            "transcript": "hello from grok"
        }))
        .unwrap();
        match &asst {
            VoiceEvent::Transcript {
                role: VoiceRole::Assistant,
                text,
                final_,
                ..
            } => {
                assert_eq!(text, "hello from grok");
                assert!(final_);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(voice_log_role(&user), Some(("user", "hey grok")));
        assert_eq!(
            voice_log_role(&asst),
            Some(("assistant", "hello from grok"))
        );
    }

    #[test]
    fn streaming_tokens_use_xai_event_names() {
        let live = parse_realtime_event(&serde_json::json!({
            "type": "conversation.item.input_audio_transcription.updated",
            "transcript": "hey gr"
        }))
        .unwrap();
        match &live {
            VoiceEvent::Transcript {
                role: VoiceRole::User,
                text,
                final_,
                replace,
            } => {
                assert_eq!(text, "hey gr");
                assert!(!*final_);
                assert!(*replace);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            voice_stream_token(&live),
            Some(("user", "hey gr", StreamTokenKind::Replace))
        );
        assert!(voice_log_role(&live).is_none());
        let token = parse_realtime_event(&serde_json::json!({
            "type": "response.output_text.delta",
            "delta": "Hel"
        }))
        .unwrap();
        assert_eq!(
            voice_stream_token(&token),
            Some(("assistant", "Hel", StreamTokenKind::Delta))
        );
        let audio_tok = parse_realtime_event(&serde_json::json!({
            "type": "response.output_audio_transcript.delta",
            "delta": "lo"
        }))
        .unwrap();
        assert_eq!(
            voice_stream_token(&audio_tok),
            Some(("assistant", "lo", StreamTokenKind::Delta))
        );
        let done = parse_realtime_event(&serde_json::json!({
            "type": "response.output_audio_transcript.done",
            "transcript": "Hello"
        }))
        .unwrap();
        assert_eq!(
            voice_stream_token(&done),
            Some(("assistant", "Hello", StreamTokenKind::Replace))
        );
        assert_eq!(voice_log_role(&done), Some(("assistant", "Hello")));
        let mut msgs = Vec::new();
        if let Some((role, text, kind)) = voice_stream_token(&token) {
            fold_stream_token(&mut msgs, role, text, kind);
        }
        if let Some((role, text, kind)) = voice_stream_token(&audio_tok) {
            fold_stream_token(&mut msgs, role, text, kind);
        }
        if let Some((role, text, kind)) = voice_stream_token(&done) {
            fold_stream_token(&mut msgs, role, text, kind);
        }
        assert_eq!(msgs, vec![("assistant".into(), "Hello".into())]);
    }

    #[test]
    fn hands_and_bad_wav() {
        assert_eq!(
            reduce_voice_state(VoiceState::Hands, &VoiceEvent::Start),
            VoiceState::Hands
        );
        assert_eq!(
            reduce_voice_state(
                VoiceState::Hands,
                &VoiceEvent::AudioOut {
                    pcm_b64: "AA".into()
                }
            ),
            VoiceState::Hands
        );
        assert_eq!(
            reduce_voice_state(VoiceState::Hands, &VoiceEvent::Halt),
            VoiceState::Idle
        );
        let ev = parse_realtime_event(&serde_json::json!({
            "type": "error",
            "error": { "message": "quota" }
        }))
        .unwrap();
        assert_eq!(ev, VoiceEvent::Error("quota".into()));
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&[12, 0, 0, 0]);
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(&[0u8; 40]);
        assert_eq!(pcm_from_capture(&wav), &wav[44..]);
        assert_eq!(pcm_from_capture(b"RIFF????"), b"RIFF????");
    }

    #[test]
    fn a_voice_hint_picks_a_listed_voice_or_falls_back_to_ara() {
        assert_eq!(tts_voice(Some("rex")), "rex");
        assert_eq!(tts_voice(Some(" Eve ")), "eve");
        assert_eq!(tts_voice(Some("deep and gravelly")), DEFAULT_VOICE);
        assert_eq!(tts_voice(Some("")), DEFAULT_VOICE);
        assert_eq!(tts_voice(None), DEFAULT_VOICE);
        assert_eq!(
            tts_request_body("hi", tts_voice(Some("sal")))["voice_id"],
            "sal"
        );
    }
}
