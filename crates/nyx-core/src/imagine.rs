use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_IMAGINE_MODEL: &str = "grok-imagine-image-2.0";
pub const DEFAULT_VIDEO_MODEL: &str = "grok-imagine-video-1.5";
/// OAuth / older console keys often allow these when the 2.0 / 1.5 ids 404.
pub const FALLBACK_IMAGINE_MODEL: &str = "grok-imagine-image";
pub const FALLBACK_VIDEO_MODEL: &str = "grok-imagine-video";

/// xAI retired grok-2-image / grok-2-image-1212 (EOL 2026-02-28).
pub fn retired_imagine_model(user: &str) -> bool {
    let u = user.trim().to_ascii_lowercase();
    u == "grok-2-image" || u.starts_with("grok-2-image-") || u == RETIRED_QUALITY_IMAGE_MODEL
}

/// xAI retired this on Nov 2, 2026 and serves it with grok-imagine-image-2.0
/// at `quality: low`, so a request for it goes out as exactly that.
const RETIRED_QUALITY_IMAGE_MODEL: &str = "grok-imagine-image-quality";

/// Imagine never shares the chat model. Only a live *image* model wins.
pub fn dedicated_imagine_model(user: &str) -> String {
    let u = user.trim();
    if u.contains("image") && !retired_imagine_model(u) {
        u.to_string()
    } else {
        DEFAULT_IMAGINE_MODEL.to_string()
    }
}

/// Video never shares the chat or still-image model.
pub fn dedicated_video_model(user: &str) -> String {
    let u = user.trim();
    if u.contains("video") {
        u.to_string()
    } else {
        DEFAULT_VIDEO_MODEL.to_string()
    }
}

pub fn imagine_request_body(prompt: &str, model: &str) -> Value {
    imagine_image_body(prompt, model, None, None)
}

pub fn imagine_image_body(
    prompt: &str,
    model: &str,
    aspect: Option<&str>,
    resolution: Option<&str>,
) -> Value {
    imagine_image_shaped(prompt, model, aspect, resolution, None)
}

/// `quality` is only valid on grok-imagine-image-2.0 (`low` / `medium`).
pub fn imagine_image_shaped(
    prompt: &str,
    model: &str,
    aspect: Option<&str>,
    resolution: Option<&str>,
    quality: Option<&str>,
) -> Value {
    let model = dedicated_imagine_model(model);
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "response_format": "url",
    });
    if let Some(a) = aspect.map(str::trim).filter(|s| !s.is_empty()) {
        body["aspect_ratio"] = json!(a);
    }
    if let Some(r) = resolution.map(str::trim).filter(|s| !s.is_empty()) {
        body["resolution"] = json!(r);
    }
    let q = quality
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .or_else(|| match resolution.map(str::trim) {
            Some("1k") => Some("low".into()),
            Some("2k") => Some("medium".into()),
            _ => None,
        });
    if model.contains("2.0") {
        if let Some(q) = q {
            if q == "low" || q == "medium" {
                body["quality"] = json!(q);
            }
        }
    }
    body
}

pub fn imagine_image_quality(quality: bool) -> &'static str {
    if quality {
        "medium"
    } else {
        "low"
    }
}

pub fn imagine_image_fallback_model(model: &str) -> Option<&'static str> {
    let m = dedicated_imagine_model(model);
    if m == FALLBACK_IMAGINE_MODEL {
        None
    } else {
        Some(FALLBACK_IMAGINE_MODEL)
    }
}

pub fn imagine_video_fallback_model(model: &str) -> Option<&'static str> {
    let m = dedicated_video_model(model);
    if m == FALLBACK_VIDEO_MODEL {
        None
    } else {
        Some(FALLBACK_VIDEO_MODEL)
    }
}

/// Windows WSAETIMEDOUT (10060) and other connect/read stalls from ureq.
pub fn imagine_is_network_stall(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    e.contains("timeout")
        || e.contains("timed out")
        || e.contains("timedout")
        || e.contains("10060")
        || e.contains("wsaetimedout")
        || e.contains("connection attempt failed")
        || e.contains("failed to respond")
        || (e.contains("network error") && !e.contains("http "))
}

/// Retry the cheaper Imagine alias when 2.0 / 1.5 is missing, slow, or times out.
pub fn imagine_should_retry_model(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    if e.contains("bad credentials") || e.contains("unauthenticated") || e.contains("http 401") {
        return false;
    }
    imagine_is_network_stall(err)
        || e.contains("model")
        || e.contains("not found")
        || e.contains("does not exist")
        || e.contains("unknown")
        || e.contains("invalid_argument")
        || e.contains("empty imagine")
        || e.contains("empty video")
        || e.contains("http 404")
        || e.contains("http 400")
        || e.contains("http 403")
        || e.contains("http 429")
        || e.contains("http 5")
}

/// Rewrite raw ureq / WinSock text so Imagine shows a next step, not `os error 10060`.
pub fn imagine_network_hint(err: &str) -> String {
    let e = err.to_ascii_lowercase();
    if e.contains("http 401") || e.contains("bad credentials") || e.contains("unauthenticated") {
        return "Imagine auth failed (HTTP 401). Sign in with Grok in Settings → AI models, or add an xAI console API key.".into();
    }
    if e.contains("http 403") {
        return format!(
            "Imagine was denied (HTTP 403). Check the console key's image access. {}",
            err.chars().take(160).collect::<String>()
        );
    }
    if imagine_is_network_stall(err) {
        return "Imagine could not reach api.x.ai (network timeout). Check VPN, firewall, or HTTPS_PROXY, then retry. Chat login / console key is reused — no extra token.".into();
    }
    err.to_string()
}

pub fn imagine_image_resolution(quality: bool) -> &'static str {
    if quality {
        "2k"
    } else {
        "1k"
    }
}

pub fn imagine_video_duration_secs(label: &str) -> u32 {
    label
        .trim()
        .trim_end_matches(['s', 'S'])
        .parse::<u32>()
        .unwrap_or(6)
        .clamp(1, 15)
}

pub fn imagine_video_resolution(label: &str) -> &'static str {
    match label.trim() {
        "720p" => "720p",
        "1080p" => "1080p",
        _ => "480p",
    }
}

pub fn video_request_body(
    prompt: &str,
    model: &str,
    duration: u32,
    aspect: &str,
    resolution: &str,
) -> Value {
    json!({
        "model": dedicated_video_model(model),
        "prompt": prompt,
        "duration": duration.clamp(1, 15),
        "aspect_ratio": aspect.trim(),
        "resolution": imagine_video_resolution(resolution),
    })
}

fn nonempty_json_str(v: Option<&Value>) -> Option<String> {
    v.and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

pub fn parse_video_request_id(body: &Value) -> Option<String> {
    nonempty_json_str(body.get("request_id")).or_else(|| nonempty_json_str(body.get("id")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoJobStatus {
    Pending,
    Done,
    Failed,
    Expired,
}

pub fn parse_video_job_status(status: &str) -> VideoJobStatus {
    match status.trim().to_ascii_lowercase().as_str() {
        "done" => VideoJobStatus::Done,
        "failed" => VideoJobStatus::Failed,
        "expired" => VideoJobStatus::Expired,
        "pending" | "" => VideoJobStatus::Pending,
        _ => VideoJobStatus::Pending,
    }
}

pub fn parse_video_url(body: &Value) -> Option<String> {
    let video = body.get("video")?;
    nonempty_json_str(video.get("url")).or_else(|| {
        video
            .get("file_output")
            .and_then(|f| nonempty_json_str(f.get("public_url")))
    })
}

pub fn video_moderation_blocked(body: &Value) -> bool {
    body.get("video")
        .and_then(|v| v.get("respect_moderation"))
        .and_then(|b| b.as_bool())
        == Some(false)
}

pub fn imagine_is_video_path(path: &str) -> bool {
    let ext = path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "mp4" | "webm" | "mov")
}

/// Clicking a finished Imagine result. Videos play; stills expand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagineMediaClick {
    Expand,
    Play,
}

pub fn imagine_media_click(path: &str) -> ImagineMediaClick {
    if imagine_is_video_path(path) {
        ImagineMediaClick::Play
    } else {
        ImagineMediaClick::Expand
    }
}

/// Sidecar JPEG for the first video frame. Not the `.mp4` itself.
pub fn imagine_video_poster_path(video: &str) -> String {
    std::path::Path::new(video)
        .with_extension("poster.jpg")
        .display()
        .to_string()
}

/// `ffmpeg` argv to pull one still off a saved Imagine clip. Not for the UI thread.
pub fn imagine_video_poster_args(src: &str, dest: &str) -> Vec<String> {
    vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-ss".into(),
        "0.2".into(),
        "-i".into(),
        src.into(),
        "-frames:v".into(),
        "1".into(),
        "-q:v".into(),
        "3".into(),
        dest.into(),
    ]
}

pub fn imagine_slug(prompt: &str) -> String {
    let s: String = prompt
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() {
        "imagine".into()
    } else {
        s
    }
}

fn imagine_item_url(data: &Value) -> Option<String> {
    nonempty_json_str(data.get("url"))
        .or_else(|| nonempty_json_str(data.get("image_url")))
        .or_else(|| {
            data.get("image")
                .and_then(|img| nonempty_json_str(img.get("url")).or_else(|| imagine_item_url(img)))
        })
        .or_else(|| {
            nonempty_json_str(data.get("b64_json")).map(|s| {
                if s.starts_with("data:") {
                    s
                } else {
                    format!("data:image/png;base64,{s}")
                }
            })
        })
        .or_else(|| {
            data.get("file_output")
                .and_then(|f| nonempty_json_str(f.get("public_url")))
        })
}

fn first_array_item<'a>(body: &'a Value, key: &str) -> Option<&'a Value> {
    body.get(key)
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
}

pub fn parse_imagine_url(body: &Value) -> Option<String> {
    for key in ["data", "images"] {
        if let Some(data) = first_array_item(body, key) {
            if let Some(u) = imagine_item_url(data) {
                return Some(u);
            }
        }
    }
    if let Some(img) = body.get("image") {
        if let Some(u) = imagine_item_url(img) {
            return Some(u);
        }
    }
    nonempty_json_str(body.get("url")).or_else(|| nonempty_json_str(body.get("image_url")))
}

/// Empty URL after moderation must not look like a parse bug.
pub fn imagine_moderation_blocked(body: &Value) -> bool {
    let blocked = |v: &Value| v.get("respect_moderation").and_then(|b| b.as_bool()) == Some(false);
    if blocked(body) {
        return true;
    }
    if let Some(img) = body.get("image") {
        if blocked(img) {
            return true;
        }
    }
    for key in ["data", "images"] {
        if let Some(item) = first_array_item(body, key) {
            if blocked(item) {
                return true;
            }
        }
    }
    false
}

/// Short body hint when Imagine returns JSON without a usable URL.
pub fn imagine_empty_reply_hint(body: &Value) -> String {
    if imagine_moderation_blocked(body) {
        return "image blocked by moderation".into();
    }
    let keys: Vec<&str> = body
        .as_object()
        .map(|o| o.keys().take(8).map(|s| s.as_str()).collect())
        .unwrap_or_default();
    if keys.is_empty() {
        "empty Imagine reply".into()
    } else {
        format!("empty Imagine reply (keys: {})", keys.join(","))
    }
}

/// File extension from magic bytes so a jpeg/webp still is not saved as `.png`.
pub fn media_ext_from_bytes<'a>(buf: &'a [u8], fallback: &'a str) -> &'a str {
    if buf.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if buf.len() >= 3 && buf[0] == 0xFF && buf[1] == 0xD8 && buf[2] == 0xFF {
        "jpg"
    } else if buf.len() >= 12 && &buf[0..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
        "webp"
    } else if buf.len() >= 8 && &buf[4..8] == b"ftyp" {
        "mp4"
    } else if buf.len() >= 4 && buf[0] == 0x1A && buf[1] == 0x45 && buf[2] == 0xDF && buf[3] == 0xA3
    {
        "webm"
    } else {
        fallback
    }
}

/// grok.com/imagine Aspect Ratio menu, measured 2026-08-15.
pub const IMAGINE_ASPECTS: &[(&str, &str)] = &[
    ("2:3", "Tall"),
    ("3:2", "Wide"),
    ("1:1", "Square"),
    ("9:16", "Vertical"),
    ("16:9", "Widescreen"),
];

/// Style Auto menu. Cabin stills only — each label becomes a prompt suffix.
pub const IMAGINE_STYLES: &[&str] = &[
    "Auto",
    "Cinematic",
    "Anime",
    "Comic",
    "Photo",
    "Illustration",
];

/// grok.com/imagine Video-mode chips, measured 2026-08-15.
pub const IMAGINE_VIDEO_RES: &[&str] = &["480p", "720p"];
pub const IMAGINE_VIDEO_DURS: &[&str] = &["6s", "10s", "15s"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagineKind {
    Image,
    Video,
    Agent,
}

pub struct ImagineSpec<'a> {
    pub prompt: &'a str,
    pub kind: ImagineKind,
    pub quality: bool,
    pub style: &'a str,
    pub aspect: &'a str,
    pub video_res: &'a str,
    pub video_dur: &'a str,
    pub video_audio: bool,
}

pub fn imagine_aspect_label(i: u8) -> &'static str {
    IMAGINE_ASPECTS[(i as usize) % IMAGINE_ASPECTS.len()].0
}

pub fn imagine_aspect_name(i: u8) -> &'static str {
    IMAGINE_ASPECTS[(i as usize) % IMAGINE_ASPECTS.len()].1
}

pub fn imagine_style_label(i: u8) -> &'static str {
    IMAGINE_STYLES[(i as usize) % IMAGINE_STYLES.len()]
}

pub fn imagine_video_res_label(i: u8) -> &'static str {
    IMAGINE_VIDEO_RES[(i as usize) % IMAGINE_VIDEO_RES.len()]
}

pub fn imagine_video_dur_label(i: u8) -> &'static str {
    IMAGINE_VIDEO_DURS[(i as usize) % IMAGINE_VIDEO_DURS.len()]
}

/// Image/Agent selectors suffix the still prompt. Video duration/res go to the video API.
pub fn compose_imagine_prompt(spec: &ImagineSpec<'_>) -> String {
    let prompt = spec.prompt.trim();
    let mut parts = Vec::new();
    if !prompt.is_empty() {
        parts.push(prompt.to_string());
    }
    let aspect = spec.aspect.trim();
    match spec.kind {
        ImagineKind::Video => {}
        ImagineKind::Image | ImagineKind::Agent => {
            if !aspect.is_empty() && !prompt.contains(aspect) {
                parts.push(format!("{aspect} still"));
            } else if !prompt.to_ascii_lowercase().contains("still") {
                parts.push("still".into());
            }
        }
    }
    match spec.kind {
        ImagineKind::Image => {
            if spec.quality {
                parts.push("high detail, quality v2.0".into());
            } else {
                parts.push("speed draft".into());
            }
        }
        ImagineKind::Video => {
            if spec.video_audio {
                parts.push("with diegetic sound".into());
            } else {
                parts.push("silent, no speech".into());
            }
        }
        ImagineKind::Agent => {
            parts.push("character sprite still, living agent pose".into());
            if spec.quality {
                parts.push("high detail, quality v2.0".into());
            } else {
                parts.push("speed draft".into());
            }
        }
    }
    let style = spec.style.trim();
    if !style.is_empty() && !style.eq_ignore_ascii_case("auto") {
        parts.push(format!("{style} style"));
    }
    parts.join(", ")
}

/// Assistant verb that kicks Imagine. Distinct from `IMAGINE: <url>` receipts.
pub fn extract_imagine_prompt(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("IMAGINE_PROMPT:") else {
            continue;
        };
        let p = rest.trim();
        if !p.is_empty() {
            return Some(p.chars().take(400).collect());
        }
    }
    None
}

/// Filesystem path (or URL) from an `IMAGINE: …` receipt. Not a prompt verb.
pub fn imagine_receipt_path(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("IMAGINE:") else {
            continue;
        };
        let p = rest.trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    None
}

/// Last generated still in a thread. Newer receipts win.
pub fn last_imagine_receipt<'a, I>(messages: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut last = None;
    for text in messages {
        if let Some(path) = imagine_receipt_path(text) {
            last = Some(path);
        }
    }
    last
}

/// Gap above the pane floor when the Imagine toolbox docks to the bottom.
pub const IMAGINE_TOOLBOX_PAD: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagineToolboxDock {
    Middle,
    Bottom,
}

pub fn imagine_toolbox_dock(
    _prompt_filled: bool,
    has_result: bool,
    working: bool,
) -> ImagineToolboxDock {
    if working || has_result {
        ImagineToolboxDock::Bottom
    } else {
        ImagineToolboxDock::Middle
    }
}

/// Generating / finished still sits above the docked chat box.
pub fn imagine_stage_visible(working: bool, has_result: bool) -> bool {
    working || has_result
}

fn imagine_aspect_wh(aspect: &str) -> (f32, f32) {
    match aspect.trim() {
        "3:2" => (3.0, 2.0),
        "1:1" => (1.0, 1.0),
        "9:16" => (9.0, 16.0),
        "16:9" => (16.0, 9.0),
        _ => (2.0, 3.0),
    }
}

/// Height of the generating/result card in leftover space above the chat box.
pub fn imagine_stage_h(avail_above: f32, aspect: &str, bar_w: f32) -> f32 {
    let (w, h) = imagine_aspect_wh(aspect);
    let want = bar_w.max(1.0) * (h / w.max(0.01));
    let cap = (avail_above * 0.88).max(0.0);
    if cap < 48.0 {
        cap
    } else {
        want.min(cap).max(48.0)
    }
}

pub fn imagine_toolbox_shows_title(dock: ImagineToolboxDock) -> bool {
    match dock {
        ImagineToolboxDock::Middle => true,
        ImagineToolboxDock::Bottom => false,
    }
}

pub fn imagine_toolbox_top(
    content_top: f32,
    content_h: f32,
    box_h: f32,
    dock: ImagineToolboxDock,
) -> f32 {
    match dock {
        ImagineToolboxDock::Middle => content_top + ((content_h - box_h) * 0.5).max(0.0),
        ImagineToolboxDock::Bottom => {
            (content_top + content_h - box_h - IMAGINE_TOOLBOX_PAD).max(content_top)
        }
    }
}

/// Gap between the Imagine chat box and the photogif wall.
pub const IMAGINE_WALL_GAP: f32 = IMAGINE_TOOLBOX_PAD;

/// Top and height of the photogif wall.
/// Idle: under the chat box. Generating: under the stage, above the docked box.
pub fn imagine_wall_bounds(
    content_top: f32,
    content_h: f32,
    toolbox_top: f32,
    toolbox_h: f32,
    dock: ImagineToolboxDock,
    stage_h: f32,
) -> (f32, f32) {
    let content_bottom = content_top + content_h;
    match dock {
        ImagineToolboxDock::Middle => {
            let top = toolbox_top + toolbox_h + IMAGINE_WALL_GAP;
            (top, (content_bottom - top).max(0.0))
        }
        ImagineToolboxDock::Bottom => {
            let band_bottom = (toolbox_top - IMAGINE_WALL_GAP).max(content_top);
            let top = if stage_h > 0.0 {
                content_top + stage_h + IMAGINE_WALL_GAP
            } else {
                content_top
            };
            (top, (band_bottom - top).max(0.0))
        }
    }
}

pub fn imagine_wall_overlaps_toolbox(
    wall_top: f32,
    wall_h: f32,
    toolbox_top: f32,
    toolbox_h: f32,
) -> bool {
    let wall_bottom = wall_top + wall_h;
    let toolbox_bottom = toolbox_top + toolbox_h;
    wall_top < toolbox_bottom && toolbox_top < wall_bottom
}

/// Letterbox a still inside the wall so the full generated image sits above the chat box.
pub fn imagine_result_fit(
    wall_x: f32,
    wall_y: f32,
    wall_w: f32,
    wall_h: f32,
    img_w: f32,
    img_h: f32,
) -> (f32, f32, f32, f32) {
    let iw = img_w.max(1.0);
    let ih = img_h.max(1.0);
    let ww = wall_w.max(0.0);
    let wh = wall_h.max(0.0);
    if ww <= 0.0 || wh <= 0.0 {
        return (wall_x, wall_y, 0.0, 0.0);
    }
    let ia = iw / ih;
    let da = ww / wh;
    if ia > da {
        let h = ww / ia;
        let y = wall_y + (wh - h) * 0.5;
        (wall_x, y, ww, h)
    } else {
        let w = wh * ia;
        let x = wall_x + (ww - w) * 0.5;
        (wall_x.max(x), wall_y, w, wh)
    }
}

/// Twenty live covers. Oldest leaves first. Saved Creations don't count.
pub const WALL_GIF_MAX: usize = 20;
/// A new cover every few hours.
pub const WALL_GIF_EVERY_MS: u64 = 3 * 60 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagineWall {
    #[serde(default)]
    pub last_ms: u64,
    #[serde(default)]
    pub gifs: Vec<WallGif>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WallGif {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub created_ms: u64,
    pub path_a: String,
    pub path_b: String,
    pub tall: bool,
    /// Made or saved by the user (a Make, or chat media saved to Library),
    /// not an automatic living wall cover. Never rotated out.
    #[serde(default)]
    pub saved: bool,
}

/// Pin a still or video the user made or saved onto the Imagine wall.
pub fn wall_gif_from_generation(
    path: &str,
    prompt: &str,
    created_ms: u64,
    aspect: &str,
) -> WallGif {
    let path = path.trim().to_string();
    let title = imagine_slug(prompt).replace('-', " ");
    let tall = matches!(aspect.trim(), "2:3" | "9:16");
    WallGif {
        id: format!("gen-{created_ms:x}"),
        title,
        prompt: prompt.trim().chars().take(400).collect(),
        created_ms,
        path_a: path.clone(),
        path_b: path,
        tall,
        saved: true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WallSeed {
    pub title: &'static str,
    pub prompt: &'static str,
    pub prompt_b: &'static str,
    pub tall: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallSlot {
    Stock(usize),
    Gif(usize),
}

/// Cabin-real stills the night can paint. No video, no faces, no photo-edit verbs.
pub const WALL_SEEDS: &[WallSeed] = &[
    WallSeed {
        title: "Ember night",
        prompt: "still of dying embers in a dark timber cabin stove, no people, no text",
        prompt_b: "still of the same cabin stove a breath later, closer on the grate, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Snow porch",
        prompt: "still of a cabin porch at night, snow on the rail, one lantern, no people, no text",
        prompt_b: "still of the same snow porch, wider, pines beyond the rail, no people, no text",
        tall: false,
    },
    WallSeed {
        title: "Kettle steam",
        prompt: "still of a black kettle on a wood stove, faint steam, dark cabin, no people, no text",
        prompt_b: "still of the same kettle, closer, steam catching lamplight, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Bound ledger",
        prompt: "still of a bound ledger on a worn desk, cabin lamp, no people, no readable text",
        prompt_b: "still of the same ledger, pages half turned, no people, no readable text",
        tall: false,
    },
    WallSeed {
        title: "Frost pane",
        prompt: "still of frost on a cabin window at dawn, dark room, no people, no text",
        prompt_b: "still of the same frosted pane, closer crystals, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Tool wall",
        prompt: "still of hand tools hung on dark cabin wood, warm lamp, no people, no text",
        prompt_b: "still of the same tool wall, tighter crop, no people, no text",
        tall: false,
    },
    WallSeed {
        title: "Creek ice",
        prompt: "still of a frozen creek below pines at night, no people, no text",
        prompt_b: "still of the same creek, closer on the ice edge, no people, no text",
        tall: false,
    },
    WallSeed {
        title: "Oil lamp",
        prompt: "still of an oil lamp on a cabin table, dark room, no people, no text",
        prompt_b: "still of the same lamp, glass glowing, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Split wood",
        prompt: "still of split firewood stacked by a cabin door, night, no people, no text",
        prompt_b: "still of the same woodpile, closer bark and frost, no people, no text",
        tall: false,
    },
    WallSeed {
        title: "Empty mug",
        prompt: "still of an empty enamel mug on a windowsill, cabin night, no people, no text",
        prompt_b: "still of the same mug, frost on the pane behind it, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Ridge wind",
        prompt: "still of a wind-cut pine ridge above a dark valley, no people, no text",
        prompt_b: "still of the same ridge, clouds moving in, no people, no text",
        tall: false,
    },
    WallSeed {
        title: "Wool blanket",
        prompt: "still of a folded wool blanket on a wooden chair, cabin lamp, no people, no text",
        prompt_b: "still of the same chair, blanket slightly shifted, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Host glow",
        prompt: "still of a Linux workstation in a dark cabin, monitor glow, no people, no faces, no text",
        prompt_b: "still of the same desk, closer on the dark wood and keys, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Night path",
        prompt: "still of a snow path to a cabin, one window lit, no people, no text",
        prompt_b: "still of the same path, a few steps closer, no people, no text",
        tall: false,
    },
    WallSeed {
        title: "Iron latch",
        prompt: "still of an iron latch on a heavy cabin door, lamplight, no people, no text",
        prompt_b: "still of the same latch, closer metal grain, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Quiet shelf",
        prompt: "still of a cabin shelf of blank notebooks, warm lamp, no people, no readable text",
        prompt_b: "still of the same shelf, one book pulled forward, no people, no readable text",
        tall: false,
    },
    WallSeed {
        title: "Ash bucket",
        prompt: "still of an ash bucket beside a wood stove, dark cabin, no people, no text",
        prompt_b: "still of the same bucket, embers reflecting, no people, no text",
        tall: true,
    },
    WallSeed {
        title: "Pine table",
        prompt: "still of a bare pine table, one lamp, empty cabin, no people, no text",
        prompt_b: "still of the same table, wider, chairs in shadow, no people, no text",
        tall: false,
    },
];

pub fn wall_due(last_ms: u64, now_ms: u64, interval_ms: u64) -> bool {
    if last_ms == 0 {
        return true;
    }
    now_ms.saturating_sub(last_ms) >= interval_ms
}

pub fn wall_can_paint(
    has_key: bool,
    wall_on: bool,
    wall_busy: bool,
    running: bool,
    quiet: bool,
    last_ms: u64,
    now_ms: u64,
) -> bool {
    if !has_key || !wall_on || wall_busy || running {
        return false;
    }
    if last_ms == 0 {
        return true;
    }
    if quiet {
        return false;
    }
    wall_due(last_ms, now_ms, WALL_GIF_EVERY_MS)
}

/// Drops the oldest automatic covers past `max`, oldest first. Saved
/// Creations neither count toward `max` nor leave. Both lists come back
/// oldest first.
pub fn wall_evict(mut gifs: Vec<WallGif>, max: usize) -> (Vec<WallGif>, Vec<WallGif>) {
    gifs.sort_by(|a, b| {
        a.created_ms
            .cmp(&b.created_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    let covers = gifs.iter().filter(|g| !g.saved).count();
    let mut drop_n = covers.saturating_sub(max);
    gifs.into_iter().partition(|g| {
        let drop = drop_n > 0 && !g.saved;
        drop_n -= usize::from(drop);
        !drop
    })
}

/// Rows written before [`WallGif::saved`] existed carry no mark. A living
/// wall cover is always titled after one of [`WALL_SEEDS`], so any other
/// unmarked row is something the user made or saved: mark it saved rather
/// than let the rotation delete it.
pub fn wall_mark_legacy_saved(gifs: &mut [WallGif]) {
    for g in gifs.iter_mut().filter(|g| !g.saved) {
        let title = g.title.trim();
        g.saved = !WALL_SEEDS
            .iter()
            .any(|s| s.title.eq_ignore_ascii_case(title));
    }
}

pub fn pick_fresh_seed(roll: u64, taken: &[&str]) -> &'static WallSeed {
    let n = WALL_SEEDS.len().max(1);
    for i in 0..n {
        let s = &WALL_SEEDS[((roll as usize) + i) % n];
        if !taken.iter().any(|t| t.eq_ignore_ascii_case(s.title)) {
            return s;
        }
    }
    &WALL_SEEDS[(roll as usize) % n]
}

fn lcg(seed: u64) -> u64 {
    seed.wrapping_mul(6364136223846793005).wrapping_add(1)
}

pub fn curate_wall(stock_n: usize, gif_n: usize, seed: u64) -> Vec<WallSlot> {
    let mut slots: Vec<WallSlot> = (0..stock_n).map(WallSlot::Stock).collect();
    let mut order: Vec<usize> = (0..gif_n).collect();
    let mut s = seed | 1;
    if gif_n > 1 {
        for i in (1..order.len()).rev() {
            s = lcg(s);
            let j = (s as usize) % (i + 1);
            order.swap(i, j);
        }
    }
    for (k, gi) in order.into_iter().enumerate() {
        s = lcg(s);
        let at = (s as usize) % (stock_n + k + 1);
        slots.insert(at.min(slots.len()), WallSlot::Gif(gi));
    }
    slots
}

pub fn wall_curate_seed(gifs: &[WallGif]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for g in gifs {
        for b in g.id.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= g.created_ms;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn imagine_dest(project: Option<&str>) -> String {
    match project.filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}/imagine"),
        None => format!("{}/imagine", crate::brand::WORK_DIR_NAME),
    }
}

/// Image models the Imagine page offers. Default is 2.0.
pub const IMAGINE_IMAGE_MODELS: &[&str] = &["grok-imagine-image-2.0", "grok-imagine-image"];

/// Video models the Imagine page offers. Default is 1.5.
pub const IMAGINE_VIDEO_MODELS: &[&str] = &["grok-imagine-video-1.5", "grok-imagine-video"];

/// Aspect ratios the image and text-to-video APIs accept. `auto` is omitted, not sent.
pub const IMAGINE_API_ASPECTS: &[&str] = &[
    "1:1", "16:9", "9:16", "4:3", "3:4", "3:2", "2:3", "2:1", "1:2", "19.5:9", "9:19.5", "20:9",
    "9:20", "21:9", "5:2",
];

/// Quality values on `grok-imagine-image-2.0` only.
pub const IMAGINE_QUALITIES: &[&str] = &["auto", "low", "medium"];

/// Appended when a mask field is rejected and the mask goes in as another reference.
pub const MASK_PROMPT_NOTE: &str = "Use the last image as an edit mask.";

pub fn imagine_image_model_id(model: &str) -> String {
    let u = model.trim();
    if IMAGINE_IMAGE_MODELS.contains(&u) {
        u.to_string()
    } else {
        dedicated_imagine_model(u)
    }
}

pub fn imagine_video_model_id(model: &str) -> String {
    let u = model.trim();
    if IMAGINE_VIDEO_MODELS.contains(&u) {
        u.to_string()
    } else {
        dedicated_video_model(u)
    }
}

/// `None` for empty, `auto`, or a ratio outside the API list.
pub fn imagine_api_aspect(aspect: &str) -> Option<&'static str> {
    let a = aspect.trim();
    if a.is_empty() || a.eq_ignore_ascii_case("auto") {
        return None;
    }
    IMAGINE_API_ASPECTS.iter().copied().find(|s| *s == a)
}

/// Quality is sent only for grok-imagine-image-2.0, and only for auto/low/medium.
/// Resolution does not invent a quality value.
pub fn imagine_quality_field(model: &str, quality: &str) -> Option<&'static str> {
    if !model.contains("grok-imagine-image-2.0") {
        return None;
    }
    match quality.trim().to_ascii_lowercase().as_str() {
        "auto" => Some("auto"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        _ => None,
    }
}

fn clamp_image_n(n: u32) -> u32 {
    n.clamp(1, 10)
}

fn clamp_image_resolution(resolution: &str) -> &'static str {
    if resolution.trim().eq_ignore_ascii_case("2k") {
        "2k"
    } else {
        "1k"
    }
}

fn response_format_field(fmt: &str) -> &'static str {
    if fmt.trim() == "b64_json" {
        "b64_json"
    } else {
        "url"
    }
}

/// Maximum number of keyframes supported by `grok-imagine-video-1.5`.
pub const MAX_VIDEO_KEYFRAMES: usize = 4;

/// Optional xAI storage retention policy for generated media and Files API outputs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persist: Option<bool>,
}

impl StorageOptions {
    /// Wire JSON representation, or `None` when no storage options are set.
    pub fn to_json(&self) -> Option<Value> {
        let mut map = serde_json::Map::new();
        if let Some(ttl) = self.ttl_seconds {
            map.insert("ttl_seconds".into(), json!(ttl));
        }
        if let Some(persist) = self.persist {
            map.insert("persist".into(), json!(persist));
        }
        (!map.is_empty()).then_some(Value::Object(map))
    }
}

/// Reference to an image, video, or mask by remote/data URL or Files API `file_id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSourceRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
}

impl MediaSourceRef {
    pub fn url(url: impl Into<String>) -> Self {
        Self {
            url: Some(url.into()),
            file_id: None,
        }
    }

    pub fn file_id(file_id: impl Into<String>) -> Self {
        Self {
            url: None,
            file_id: Some(file_id.into()),
        }
    }

    /// Serialize as `{"file_id": ...}` or `{"url": ...}` (preferring non-empty `file_id`).
    pub fn to_json(&self) -> Option<Value> {
        if let Some(id) = self
            .file_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(json!({ "file_id": id }));
        }
        if let Some(url) = self.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(json!({ "url": url }));
        }
        None
    }
}

/// Keyframe pin for `grok-imagine-video-1.5` generation (up to 4 keyframes).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoKeyframe {
    pub timestamp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
}

impl VideoKeyframe {
    /// Wire JSON representation, or `None` if neither `image_url` nor `file_id` is set.
    pub fn to_json(&self) -> Option<Value> {
        let image = MediaSourceRef {
            url: self.image_url.clone(),
            file_id: self.file_id.clone(),
        }
        .to_json()?;
        Some(json!({
            "timestamp": self.timestamp,
            "image": image,
        }))
    }
}

/// Reference audio input for `grok-imagine-video-1.5` generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceAudio {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
}

impl ReferenceAudio {
    pub fn to_json(&self) -> Option<Value> {
        MediaSourceRef {
            url: self.url.clone(),
            file_id: self.file_id.clone(),
        }
        .to_json()
    }
}

/// Validate `grok-imagine-video-1.5` keyframes: at most 4 entries, finite
/// non-negative timestamp within optional duration, and exactly one media source.
pub fn validate_video_keyframes(
    keyframes: &[VideoKeyframe],
    duration_secs: Option<u32>,
) -> Result<(), String> {
    if keyframes.len() > MAX_VIDEO_KEYFRAMES {
        return Err(format!(
            "keyframes may contain at most {MAX_VIDEO_KEYFRAMES} entries"
        ));
    }
    for (idx, kf) in keyframes.iter().enumerate() {
        if !kf.timestamp.is_finite() || kf.timestamp < 0.0 {
            return Err(format!(
                "keyframe[{idx}] timestamp must be a finite non-negative number"
            ));
        }
        if duration_secs.is_some_and(|d| d > 0 && kf.timestamp > d as f64) {
            return Err(format!("keyframe[{idx}] timestamp exceeds duration"));
        }
        let has_url = kf
            .image_url
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let has_file = kf
            .file_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        match (has_url, has_file) {
            (false, false) => {
                return Err(format!(
                    "keyframe[{idx}] requires either image_url or file_id"
                ));
            }
            (true, true) => {
                return Err(format!(
                    "keyframe[{idx}] cannot set both image_url and file_id"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Request builder inputs for `POST /v1/images/generations` including `file_id`
/// and `storage_options`.
pub struct ImageGenerationReq<'a> {
    pub prompt: &'a str,
    pub model: &'a str,
    pub n: u32,
    pub resolution: &'a str,
    pub aspect: &'a str,
    pub quality: &'a str,
    pub response_format: &'a str,
    pub file_id: Option<&'a str>,
    pub storage_options: Option<StorageOptions>,
}

/// Build `POST /v1/images/generations` JSON with optional `file_id` and `storage_options`.
pub fn imagine_generation_req_body(req: &ImageGenerationReq<'_>) -> Value {
    let mut body = imagine_generation_body(
        req.prompt,
        req.model,
        req.n,
        req.resolution,
        req.aspect,
        req.quality,
        req.response_format,
    );
    if let Some(id) = req.file_id.map(str::trim).filter(|s| !s.is_empty()) {
        body["file_id"] = json!(id);
    }
    if let Some(opts) = req
        .storage_options
        .as_ref()
        .and_then(StorageOptions::to_json)
    {
        body["storage_options"] = opts;
    }
    body
}

/// Request builder inputs for `POST /v1/images/edits` with `MediaSourceRef`
/// (`url` or `file_id`), `quality`, and `storage_options`.
pub struct ImageEditReq<'a> {
    pub prompt: &'a str,
    pub model: &'a str,
    pub sources: &'a [MediaSourceRef],
    pub mask: Option<MediaSourceRef>,
    pub n: u32,
    pub resolution: &'a str,
    pub aspect: &'a str,
    pub quality: &'a str,
    pub response_format: &'a str,
    pub storage_options: Option<StorageOptions>,
}

/// Build `POST /v1/images/edits` JSON supporting Files API `file_id` sources,
/// `grok-imagine-image-2.0` `quality`, and `storage_options`.
pub fn imagine_edit_req_body(req: &ImageEditReq<'_>) -> Value {
    let model = imagine_image_model_id(req.model);
    let source_vals: Vec<Value> = req
        .sources
        .iter()
        .filter_map(MediaSourceRef::to_json)
        .take(3)
        .collect();
    let mut body = json!({
        "model": model,
        "prompt": req.prompt,
        "n": clamp_image_n(req.n),
        "resolution": clamp_image_resolution(req.resolution),
        "response_format": response_format_field(req.response_format),
    });
    if source_vals.len() <= 1 {
        body["image"] = source_vals
            .into_iter()
            .next()
            .unwrap_or_else(|| json!({ "url": "" }));
    } else {
        body["images"] = json!(source_vals);
    }
    if let Some(a) = imagine_api_aspect(req.aspect) {
        body["aspect_ratio"] = json!(a);
    }
    if let Some(q) = imagine_quality_field(&model, req.quality) {
        body["quality"] = json!(q);
    }
    if let Some(mask) = req.mask.as_ref().and_then(MediaSourceRef::to_json) {
        body["mask"] = mask;
    }
    if let Some(opts) = req
        .storage_options
        .as_ref()
        .and_then(StorageOptions::to_json)
    {
        body["storage_options"] = opts;
    }
    body
}

/// `POST /v1/images/generations`. `n` is 1–10. Unknown aspects are omitted.
pub fn imagine_generation_body(
    prompt: &str,
    model: &str,
    n: u32,
    resolution: &str,
    aspect: &str,
    quality: &str,
    response_format: &str,
) -> Value {
    let quality = if model
        .trim()
        .eq_ignore_ascii_case(RETIRED_QUALITY_IMAGE_MODEL)
    {
        "low"
    } else {
        quality
    };
    let model = imagine_image_model_id(model);
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": clamp_image_n(n),
        "resolution": clamp_image_resolution(resolution),
        "response_format": response_format_field(response_format),
    });
    if let Some(a) = imagine_api_aspect(aspect) {
        body["aspect_ratio"] = json!(a);
    }
    if let Some(q) = imagine_quality_field(&model, quality) {
        body["quality"] = json!(q);
    }
    body
}

fn edit_sources<'a>(sources: &'a [&'a str]) -> Vec<&'a str> {
    sources
        .iter()
        .copied()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(3)
        .collect()
}

fn put_image_refs(body: &mut Value, sources: &[&str]) {
    if sources.len() <= 1 {
        let url = sources.first().copied().unwrap_or("");
        body["image"] = json!({ "url": url });
    } else {
        let images: Vec<Value> = sources.iter().map(|u| json!({ "url": u })).collect();
        body["images"] = json!(images);
    }
}

/// `POST /v1/images/edits`. One source is `image`; two or three are `images`.
pub fn imagine_edit_body(
    prompt: &str,
    model: &str,
    sources: &[&str],
    mask: Option<&str>,
    n: u32,
    resolution: &str,
    aspect: &str,
    response_format: &str,
) -> Value {
    let model = imagine_image_model_id(model);
    let sources = edit_sources(sources);
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": clamp_image_n(n),
        "resolution": clamp_image_resolution(resolution),
        "response_format": response_format_field(response_format),
    });
    put_image_refs(&mut body, &sources);
    if let Some(a) = imagine_api_aspect(aspect) {
        body["aspect_ratio"] = json!(a);
    }
    if let Some(mask) = mask.map(str::trim).filter(|s| !s.is_empty()) {
        body["mask"] = json!({ "url": mask });
    }
    body
}

/// Same edit, without `mask`. The mask URL is one more reference (a fourth is allowed here).
pub fn imagine_edit_mask_fallback(
    prompt: &str,
    model: &str,
    sources: &[&str],
    mask: Option<&str>,
    n: u32,
    resolution: &str,
    aspect: &str,
    response_format: &str,
) -> Value {
    let mut refs = edit_sources(sources);
    if let Some(mask) = mask.map(str::trim).filter(|s| !s.is_empty()) {
        refs.push(mask);
    }
    let mut prompt = prompt.to_string();
    if !prompt.contains(MASK_PROMPT_NOTE) {
        if !prompt.is_empty() && !prompt.ends_with(' ') {
            prompt.push(' ');
        }
        prompt.push_str(MASK_PROMPT_NOTE);
    }
    let model = imagine_image_model_id(model);
    let images: Vec<Value> = refs.iter().map(|u| json!({ "url": u })).collect();
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": clamp_image_n(n),
        "resolution": clamp_image_resolution(resolution),
        "response_format": response_format_field(response_format),
        "images": images,
    });
    if let Some(a) = imagine_api_aspect(aspect) {
        body["aspect_ratio"] = json!(a);
    }
    body
}

/// A mask-field rejection, not a generic 401.
pub fn imagine_mask_rejected(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    if !e.contains("mask") {
        return false;
    }
    const WORDS: &[&str] = &[
        "reject",
        "invalid",
        "unsupported",
        "unknown",
        "unrecognized",
        "unexpected",
        "http 400",
        "extra",
        "denied",
    ];
    WORDS.iter().any(|w| e.contains(w))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagineVideoOp {
    TextToVideo,
    ImageToVideo,
    Edit,
    Extend,
}

/// 1080p only on grok-imagine-video-1.5 text-to-video and image-to-video. Else 720p.
pub fn video_resolution_for(model: &str, op: ImagineVideoOp, resolution: &str) -> &'static str {
    let want = match resolution.trim() {
        "720p" => "720p",
        "1080p" => "1080p",
        _ => "480p",
    };
    if want == "1080p" {
        let allow = model.contains("1.5")
            && matches!(
                op,
                ImagineVideoOp::TextToVideo | ImagineVideoOp::ImageToVideo
            );
        if !allow {
            return "720p";
        }
    }
    want
}

pub struct VideoBodyReq<'a> {
    pub prompt: &'a str,
    pub model: &'a str,
    pub op: ImagineVideoOp,
    pub duration: u32,
    pub resolution: &'a str,
    pub aspect: &'a str,
    pub generate_audio: bool,
    pub image_url: &'a str,
    pub video_url: &'a str,
    pub image_file_id: &'a str,
    pub video_file_id: &'a str,
    pub last_frame_url: &'a str,
    pub last_frame_file_id: &'a str,
    pub keyframes: &'a [VideoKeyframe],
    pub reference_audios: &'a [ReferenceAudio],
    pub storage_options: Option<StorageOptions>,
}

fn extend_duration(duration: u32) -> u32 {
    if duration == 0 {
        6
    } else {
        duration.clamp(2, 10)
    }
}

fn media_ref_json(url: &str, file_id: &str) -> Option<Value> {
    MediaSourceRef {
        url: (!url.trim().is_empty()).then(|| url.trim().to_string()),
        file_id: (!file_id.trim().is_empty()).then(|| file_id.trim().to_string()),
    }
    .to_json()
}

/// Video generations, edits, and extensions with `grok-imagine-video-1.5`
/// controls (`keyframes`, `last_frame_*`, `reference_audios`, `file_id`,
/// `storage_options`). Returns an error if keyframe bounds are invalid.
pub fn try_imagine_video_body(req: &VideoBodyReq<'_>) -> Result<Value, String> {
    let model = imagine_video_model_id(req.model);
    let mut body = match req.op {
        ImagineVideoOp::Edit => {
            let video = media_ref_json(req.video_url, req.video_file_id)
                .unwrap_or_else(|| json!({ "url": req.video_url }));
            json!({
                "model": model,
                "prompt": req.prompt,
                "video": video,
            })
        }
        ImagineVideoOp::Extend => {
            let video = media_ref_json(req.video_url, req.video_file_id)
                .unwrap_or_else(|| json!({ "url": req.video_url }));
            json!({
                "model": model,
                "prompt": req.prompt,
                "video": video,
                "duration": extend_duration(req.duration),
            })
        }
        ImagineVideoOp::TextToVideo | ImagineVideoOp::ImageToVideo => {
            let duration = req.duration.clamp(1, 15);
            validate_video_keyframes(req.keyframes, Some(duration))?;
            let mut body = json!({
                "model": model,
                "prompt": req.prompt,
                "duration": duration,
                "resolution": video_resolution_for(&model, req.op, req.resolution),
                "generate_audio": req.generate_audio,
            });
            if req.op == ImagineVideoOp::TextToVideo {
                if let Some(a) = imagine_api_aspect(req.aspect) {
                    body["aspect_ratio"] = json!(a);
                }
            }
            if req.op == ImagineVideoOp::ImageToVideo {
                if let Some(image) = media_ref_json(req.image_url, req.image_file_id) {
                    body["image"] = image;
                }
            }
            let last_frame_url = req.last_frame_url.trim();
            if !last_frame_url.is_empty() {
                body["last_frame_url"] = json!(last_frame_url);
            }
            let last_frame_file_id = req.last_frame_file_id.trim();
            if !last_frame_file_id.is_empty() {
                body["last_frame_file_id"] = json!(last_frame_file_id);
            }
            if !req.keyframes.is_empty() {
                let kfs: Vec<Value> = req
                    .keyframes
                    .iter()
                    .filter_map(VideoKeyframe::to_json)
                    .collect();
                body["keyframes"] = json!(kfs);
            }
            let audios: Vec<Value> = req
                .reference_audios
                .iter()
                .filter_map(ReferenceAudio::to_json)
                .collect();
            if !audios.is_empty() {
                body["reference_audios"] = json!(audios);
            }
            body
        }
    };
    if let Some(opts) = req
        .storage_options
        .as_ref()
        .and_then(StorageOptions::to_json)
    {
        body["storage_options"] = opts;
    }
    Ok(body)
}

/// Video generations, edits, and extensions. Edit omits duration, aspect, and resolution.
pub fn imagine_video_body(req: &VideoBodyReq<'_>) -> Value {
    try_imagine_video_body(req).unwrap_or_else(|_| json!({}))
}

/// Every URL in `data` / `images`, then a single image or top-level URL.
pub fn parse_imagine_urls(body: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["data", "images"] {
        if let Some(arr) = body.get(key).and_then(|d| d.as_array()) {
            for item in arr {
                if let Some(u) = imagine_item_url(item) {
                    out.push(u);
                }
            }
        }
    }
    if out.is_empty() {
        if let Some(img) = body.get("image") {
            if let Some(u) = imagine_item_url(img) {
                out.push(u);
            }
        }
    }
    if out.is_empty() {
        if let Some(u) =
            nonempty_json_str(body.get("url")).or_else(|| nonempty_json_str(body.get("image_url")))
        {
            out.push(u);
        }
    }
    out
}

/// Failed video job. Includes `(error.code)` when the server sent one.
pub fn video_failure_detail(body: &Value) -> String {
    let err = body.get("error");
    let code = err
        .and_then(|e| e.get("code"))
        .and_then(|c| c.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let msg = err
        .and_then(|e| {
            e.get("message")
                .and_then(|m| m.as_str())
                .or_else(|| e.as_str())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("video failed");
    match code {
        Some(c) => format!("{msg} ({c})"),
        None => msg.to_string(),
    }
}

/// Data URI for an edit source. Larger than 8 MB is refused.
pub fn image_bytes_data_uri(buf: &[u8]) -> Result<String, String> {
    if buf.is_empty() {
        return Err("empty image".into());
    }
    if buf.len() as u64 > crate::IMAGE_FILE_CAP {
        return Err("image is larger than 8 MB".into());
    }
    let ext = media_ext_from_bytes(buf, "png");
    let mime = match ext {
        "jpg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "image/png",
    };
    Ok(format!("data:{mime};base64,{}", crate::encode_b64(buf)))
}

/// Data URI for a short clip. Over 8 MB, ask for a URL instead of uploading.
pub fn video_bytes_data_uri(buf: &[u8]) -> Result<String, String> {
    if buf.is_empty() {
        return Err("empty video".into());
    }
    if buf.len() as u64 > crate::IMAGE_FILE_CAP {
        return Err("Video file is too large to attach. Paste a video URL instead.".into());
    }
    let ext = media_ext_from_bytes(buf, "mp4");
    let mime = if ext == "webm" {
        "video/webm"
    } else {
        "video/mp4"
    };
    Ok(format!("data:{mime};base64,{}", crate::encode_b64(buf)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_and_url() {
        assert_eq!(DEFAULT_IMAGINE_MODEL, "grok-imagine-image-2.0");
        assert_eq!(
            dedicated_imagine_model("grok-3-mini-fast"),
            DEFAULT_IMAGINE_MODEL
        );
        assert_eq!(
            dedicated_imagine_model("grok-2-image"),
            DEFAULT_IMAGINE_MODEL
        );
        assert_eq!(
            dedicated_imagine_model("grok-2-image-1212"),
            DEFAULT_IMAGINE_MODEL
        );
        assert!(retired_imagine_model("grok-2-image-1212"));
        assert!(!retired_imagine_model("grok-imagine-image-2.0"));
        assert!(retired_imagine_model("grok-imagine-image-quality"));
        assert!(!retired_imagine_model("grok-imagine-image"));
        let b = imagine_request_body("a cabin at night", "grok-3-mini-fast");
        assert_eq!(b["model"], DEFAULT_IMAGINE_MODEL);
        assert_eq!(b["response_format"], "url");
        let shaped =
            imagine_image_body("a cabin at night", "grok-2-image", Some("2:3"), Some("2k"));
        assert_eq!(shaped["model"], DEFAULT_IMAGINE_MODEL);
        assert_eq!(shaped["aspect_ratio"], "2:3");
        assert_eq!(shaped["resolution"], "2k");
        assert_eq!(shaped["quality"], "medium");
        let draft = imagine_image_shaped(
            "a cabin at night",
            DEFAULT_IMAGINE_MODEL,
            Some("16:9"),
            Some("1k"),
            Some("low"),
        );
        assert_eq!(draft["quality"], "low");
        assert_eq!(draft["response_format"], "url");
        assert_eq!(dedicated_imagine_model(""), DEFAULT_IMAGINE_MODEL);
        assert_eq!(
            dedicated_imagine_model("grok-imagine"),
            DEFAULT_IMAGINE_MODEL
        );
        assert_eq!(
            dedicated_imagine_model("grok-imagine-image-2.0"),
            "grok-imagine-image-2.0"
        );
        let reply = json!({ "data": [{ "url": "https://img/x.png" }] });
        assert_eq!(
            parse_imagine_url(&reply).as_deref(),
            Some("https://img/x.png")
        );
        let empty_url = json!({ "data": [{ "url": "", "b64_json": "aaaa" }] });
        assert_eq!(
            parse_imagine_url(&empty_url).as_deref(),
            Some("data:image/png;base64,aaaa"),
            "an empty url must not hide b64_json"
        );
        let top = json!({ "url": "https://img/top.png" });
        assert_eq!(
            parse_imagine_url(&top).as_deref(),
            Some("https://img/top.png")
        );
        let images = json!({ "images": [{ "image_url": "https://img/new.png" }] });
        assert_eq!(
            parse_imagine_url(&images).as_deref(),
            Some("https://img/new.png")
        );
        let nested = json!({ "image": { "url": "https://img/nested.png" } });
        assert_eq!(
            parse_imagine_url(&nested).as_deref(),
            Some("https://img/nested.png")
        );
        assert!(imagine_moderation_blocked(&json!({
            "data": [{ "url": "", "respect_moderation": false }]
        })));
        assert!(imagine_empty_reply_hint(&json!({ "id": "x", "created": 1 })).contains("id"));
        assert_eq!(
            parse_video_request_id(&json!({ "id": "vid-1" })).as_deref(),
            Some("vid-1")
        );
        assert_eq!(
            parse_video_url(&json!({
                "video": { "url": "", "file_output": { "public_url": "https://vid/x.mp4" } }
            }))
            .as_deref(),
            Some("https://vid/x.mp4")
        );
        assert!(video_moderation_blocked(&json!({
            "video": { "url": "", "respect_moderation": false }
        })));
        assert!(!imagine_should_retry_model("HTTP 401: Bad credentials."));
        assert!(imagine_should_retry_model(
            "HTTP 404: model grok-imagine-image-2.0 not found"
        ));
        assert!(imagine_should_retry_model("timed out waiting for 2.0"));
        assert!(
            imagine_is_network_stall(
                "https://api.x.ai/v1/images/generations: Network Error: os error 10060"
            ),
            "Windows WSAETIMEDOUT must count as a stall so Imagine retries"
        );
        assert!(imagine_should_retry_model(
            "A connection attempt failed because the connected party did not properly respond after a period of time (os error 10060)"
        ));
        assert!(
            imagine_network_hint("os error 10060")
                .to_ascii_lowercase()
                .contains("api.x.ai"),
            "{}",
            imagine_network_hint("os error 10060")
        );
        assert!(
            imagine_network_hint("HTTP 401: Bad credentials.")
                .to_ascii_lowercase()
                .contains("console"),
            "{}",
            imagine_network_hint("HTTP 401: Bad credentials.")
        );
        assert!(imagine_should_retry_model("empty Imagine reply"));
        assert!(imagine_should_retry_model("empty video request_id"));
        assert_eq!(
            imagine_image_fallback_model(DEFAULT_IMAGINE_MODEL),
            Some(FALLBACK_IMAGINE_MODEL)
        );
        assert_eq!(
            imagine_video_fallback_model(DEFAULT_VIDEO_MODEL),
            Some(FALLBACK_VIDEO_MODEL)
        );
        assert_eq!(
            media_ext_from_bytes(&[0xFF, 0xD8, 0xFF, 0xE0], "png"),
            "jpg"
        );
        assert_eq!(media_ext_from_bytes(b"nope", "png"), "png");
        let mut ftyp = vec![0u8; 12];
        ftyp[4..8].copy_from_slice(b"ftyp");
        assert_eq!(media_ext_from_bytes(&ftyp, "png"), "mp4");
        assert_eq!(
            media_ext_from_bytes(&[0x1A, 0x45, 0xDF, 0xA3, 0, 0, 0, 0], "mp4"),
            "webm"
        );
        assert_eq!(imagine_dest(None), "NyxAgent-Work/imagine");
        assert_eq!(
            extract_imagine_prompt("ok\nIMAGINE_PROMPT: a cabin at night\n").as_deref(),
            Some("a cabin at night")
        );
        assert!(extract_imagine_prompt("IMAGINE: https://img/x.png").is_none());
    }

    #[test]
    fn grok_com_selectors_shape_the_still() {
        assert_eq!(
            IMAGINE_ASPECTS,
            &[
                ("2:3", "Tall"),
                ("3:2", "Wide"),
                ("1:1", "Square"),
                ("9:16", "Vertical"),
                ("16:9", "Widescreen"),
            ]
        );
        assert_eq!(
            IMAGINE_STYLES,
            &[
                "Auto",
                "Cinematic",
                "Anime",
                "Comic",
                "Photo",
                "Illustration"
            ]
        );
        assert_eq!(IMAGINE_VIDEO_RES, &["480p", "720p"]);
        assert_eq!(IMAGINE_VIDEO_DURS, &["6s", "10s", "15s"]);
        let quality = compose_imagine_prompt(&ImagineSpec {
            prompt: "a cabin porch at night",
            kind: ImagineKind::Image,
            quality: true,
            style: "Cinematic",
            aspect: "2:3",
            video_res: "480p",
            video_dur: "6s",
            video_audio: true,
        });
        assert!(quality.contains("a cabin porch at night"));
        assert!(quality.contains("2:3"));
        assert!(quality.to_ascii_lowercase().contains("cinematic"));
        assert!(quality.to_ascii_lowercase().contains("quality"));
        assert!(quality.to_ascii_lowercase().contains("still"));
        assert!(!quality.to_ascii_lowercase().contains("mp4"));
        let speed = compose_imagine_prompt(&ImagineSpec {
            prompt: "a kettle",
            kind: ImagineKind::Image,
            quality: false,
            style: "Auto",
            aspect: "16:9",
            video_res: "480p",
            video_dur: "6s",
            video_audio: false,
        });
        assert!(speed.contains("16:9"));
        assert!(speed.to_ascii_lowercase().contains("speed"));
        assert!(!speed.to_ascii_lowercase().contains("cinematic"));
        let video = compose_imagine_prompt(&ImagineSpec {
            prompt: "snow on the rail",
            kind: ImagineKind::Video,
            quality: true,
            style: "Auto",
            aspect: "9:16",
            video_res: "720p",
            video_dur: "10s",
            video_audio: true,
        });
        assert!(video.contains("snow on the rail"));
        assert!(
            video.to_ascii_lowercase().contains("sound")
                || video.to_ascii_lowercase().contains("audio")
        );
        assert!(!video.to_ascii_lowercase().contains("storyboard"));
        assert!(!video.to_ascii_lowercase().contains("still"));
        assert_eq!(imagine_video_duration_secs("10s"), 10);
        assert_eq!(imagine_video_resolution("720p"), "720p");
        let vbody = video_request_body("snow on the rail", "", 10, "9:16", "720p");
        assert_eq!(vbody["model"], DEFAULT_VIDEO_MODEL);
        assert_eq!(vbody["duration"], 10);
        assert_eq!(vbody["aspect_ratio"], "9:16");
        assert_eq!(vbody["resolution"], "720p");
        assert_eq!(
            parse_video_request_id(&json!({ "request_id": "abc-1" })).as_deref(),
            Some("abc-1")
        );
        assert_eq!(parse_video_job_status("done"), VideoJobStatus::Done);
        assert_eq!(parse_video_job_status("pending"), VideoJobStatus::Pending);
        assert_eq!(parse_video_job_status("failed"), VideoJobStatus::Failed);
        assert_eq!(
            parse_video_url(&json!({ "status": "done", "video": { "url": "https://vid/x.mp4" } }))
                .as_deref(),
            Some("https://vid/x.mp4")
        );
        assert!(imagine_is_video_path("/tmp/clip.mp4"));
        assert!(imagine_is_video_path("/tmp/clip.webm"));
        assert!(!imagine_is_video_path("/tmp/still.png"));
        assert_eq!(
            imagine_media_click("/tmp/clip.mp4"),
            ImagineMediaClick::Play
        );
        assert_eq!(
            imagine_media_click("/tmp/still.png"),
            ImagineMediaClick::Expand
        );
        assert_eq!(
            imagine_video_poster_path("/tmp/clip.mp4"),
            std::path::Path::new("/tmp/clip.poster.jpg")
                .display()
                .to_string()
        );
        let poster = imagine_video_poster_args("/tmp/clip.mp4", "/tmp/clip.poster.jpg");
        assert!(poster.contains(&"-i".into()) && poster.contains(&"/tmp/clip.mp4".into()));
        assert!(poster.contains(&"-frames:v".into()) && poster.contains(&"1".into()));
        assert!(!poster.iter().any(|a| a.contains("nodisp")));
        let agent = compose_imagine_prompt(&ImagineSpec {
            prompt: "a mascot on the desk",
            kind: ImagineKind::Agent,
            quality: true,
            style: "Comic",
            aspect: "1:1",
            video_res: "480p",
            video_dur: "6s",
            video_audio: false,
        });
        assert!(agent.contains("1:1"));
        assert!(agent.to_ascii_lowercase().contains("comic"));
        assert!(
            agent.to_ascii_lowercase().contains("sprite")
                || agent.to_ascii_lowercase().contains("agent")
        );
        assert!(agent.to_ascii_lowercase().contains("still"));
    }

    fn gif(id: &str, created_ms: u64) -> WallGif {
        WallGif {
            id: id.into(),
            title: id.into(),
            prompt: format!("still of {id}, no people, no text"),
            created_ms,
            path_a: format!("{id}_a.jpg"),
            path_b: format!("{id}_b.jpg"),
            tall: false,
            saved: false,
        }
    }

    #[test]
    fn wall_paints_every_few_hours() {
        assert_eq!(WALL_GIF_MAX, 20);
        assert_eq!(WALL_GIF_EVERY_MS, 3 * 60 * 60 * 1000);
        assert!(wall_due(0, 1, WALL_GIF_EVERY_MS));
        assert!(!wall_due(
            1_000,
            1_000 + WALL_GIF_EVERY_MS - 1,
            WALL_GIF_EVERY_MS
        ));
        assert!(wall_due(
            1_000,
            1_000 + WALL_GIF_EVERY_MS,
            WALL_GIF_EVERY_MS
        ));
        assert!(!wall_can_paint(false, true, false, false, false, 0, 10_000));
        assert!(!wall_can_paint(true, false, false, false, false, 0, 10_000));
        assert!(!wall_can_paint(true, true, true, false, false, 0, 10_000));
        assert!(!wall_can_paint(true, true, false, true, false, 0, 10_000));
        assert!(wall_can_paint(true, true, false, false, true, 0, 10_000));
        assert!(wall_can_paint(true, true, false, false, false, 0, 10_000));
        assert!(!wall_can_paint(
            true,
            true,
            false,
            false,
            true,
            1_000,
            1_000 + WALL_GIF_EVERY_MS
        ));
        assert!(!wall_can_paint(
            true,
            true,
            false,
            false,
            false,
            1_000,
            1_000 + WALL_GIF_EVERY_MS - 1
        ));
    }

    #[test]
    fn wall_evicts_oldest_first() {
        let gifs: Vec<WallGif> = (0..22).map(|i| gif(&format!("g{i}"), 100 + i)).collect();
        let (kept, evicted) = wall_evict(gifs, WALL_GIF_MAX);
        assert_eq!(kept.len(), 20);
        assert_eq!(evicted.len(), 2);
        assert_eq!(evicted[0].id, "g0");
        assert_eq!(evicted[1].id, "g1");
        assert_eq!(kept[0].id, "g2");
        assert_eq!(kept.last().unwrap().id, "g21");
        let five: Vec<WallGif> = (0..5).map(|i| gif(&format!("k{i}"), i)).collect();
        let (kept, evicted) = wall_evict(five, WALL_GIF_MAX);
        assert_eq!(kept.len(), 5);
        assert!(evicted.is_empty());
    }

    #[test]
    fn saved_creations_never_rotate_out() {
        let mut saved = gif("mine", 50);
        saved.saved = true;
        let mut gifs = vec![saved];
        gifs.extend((0..25).map(|i| gif(&format!("c{i}"), 100 + i)));
        let (kept, evicted) = wall_evict(gifs, WALL_GIF_MAX);
        assert_eq!(kept.len(), 21);
        assert_eq!(kept[0].id, "mine");
        assert_eq!(kept[1].id, "c5");
        assert_eq!(kept.last().unwrap().id, "c24");
        let gone: Vec<&str> = evicted.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(gone, ["c0", "c1", "c2", "c3", "c4"]);

        // Thirty saved and no covers: nothing leaves.
        let all_saved: Vec<WallGif> = (0..30)
            .map(|i| WallGif {
                saved: true,
                ..gif(&format!("s{i}"), i)
            })
            .collect();
        let (kept, evicted) = wall_evict(all_saved, WALL_GIF_MAX);
        assert_eq!(kept.len(), 30);
        assert!(evicted.is_empty());
    }

    #[test]
    fn an_old_wall_keeps_what_the_user_made() {
        let mut cover = gif("gen-9", 9);
        cover.title = "ember night".into();
        let mut rows = vec![cover, gif("gen-8", 8)];
        rows[1].title = "a snowy cabin".into();
        wall_mark_legacy_saved(&mut rows);
        assert!(!rows[0].saved);
        assert!(rows[1].saved);

        let raw = r#"{"id":"gen-7","title":"t","prompt":"p","createdMs":7,"pathA":"a","pathB":"a","tall":false}"#;
        let old: WallGif = serde_json::from_str(raw).unwrap();
        assert!(!old.saved);
        assert!(wall_gif_from_generation("/tmp/x.png", "x", 1, "1:1").saved);
    }

    #[test]
    fn wall_curation_is_random_and_stable() {
        assert!(WALL_SEEDS.len() >= 16);
        for s in WALL_SEEDS {
            let blob = format!("{} {} {}", s.title, s.prompt, s.prompt_b).to_ascii_lowercase();
            assert!(blob.contains("still") || blob.contains("cabin") || blob.contains("desk"));
            assert!(blob.contains("no people"));
            assert!(!blob.contains("video"));
            assert!(!blob.contains("photo edit"));
        }
        let taken = ["Ember night"];
        let a = pick_fresh_seed(0, &taken);
        assert_ne!(a.title, "Ember night");
        let slots_a = curate_wall(9, 4, 42);
        let slots_b = curate_wall(9, 4, 42);
        assert_eq!(slots_a, slots_b);
        assert_eq!(slots_a.len(), 13);
        assert_eq!(
            slots_a
                .iter()
                .filter(|s| matches!(s, WallSlot::Stock(_)))
                .count(),
            9
        );
        assert_eq!(
            slots_a
                .iter()
                .filter(|s| matches!(s, WallSlot::Gif(_)))
                .count(),
            4
        );
        let slots_c = curate_wall(9, 4, 99);
        assert_ne!(slots_a, slots_c);
        let gifs = vec![gif("alpha", 1), gif("beta", 2)];
        assert_eq!(wall_curate_seed(&gifs), wall_curate_seed(&gifs));
        assert_ne!(
            wall_curate_seed(&gifs),
            wall_curate_seed(&[gif("alpha", 1)])
        );
    }

    #[test]
    fn idle_toolbox_sits_in_the_middle() {
        assert_eq!(
            imagine_toolbox_dock(false, false, false),
            ImagineToolboxDock::Middle
        );
        assert!(imagine_toolbox_shows_title(ImagineToolboxDock::Middle));
        let top = imagine_toolbox_top(100.0, 600.0, 180.0, ImagineToolboxDock::Middle);
        assert_eq!(top, 310.0);
        assert!(top > 200.0, "must not pin under the titlebar: {top}");
    }

    #[test]
    fn typing_keeps_the_toolbox_in_the_middle_send_docks_it() {
        assert_eq!(
            imagine_toolbox_dock(true, false, false),
            ImagineToolboxDock::Middle
        );
        assert_eq!(
            imagine_toolbox_dock(false, false, true),
            ImagineToolboxDock::Bottom
        );
        assert_eq!(
            imagine_toolbox_dock(false, true, false),
            ImagineToolboxDock::Bottom
        );
        let idle = imagine_toolbox_top(100.0, 600.0, 180.0, ImagineToolboxDock::Middle);
        let busy =
            imagine_toolbox_top(100.0, 600.0, 180.0, imagine_toolbox_dock(true, false, true));
        assert!(
            busy > idle,
            "send must drop the chat box to the floor: idle={idle} busy={busy}"
        );
        assert!(!imagine_toolbox_shows_title(ImagineToolboxDock::Bottom));
    }

    #[test]
    fn idle_photogif_wall_starts_under_the_chat_box() {
        let toolbox_top = imagine_toolbox_top(100.0, 600.0, 180.0, ImagineToolboxDock::Middle);
        let (top, h) = imagine_wall_bounds(
            100.0,
            600.0,
            toolbox_top,
            180.0,
            ImagineToolboxDock::Middle,
            0.0,
        );
        assert!(
            top >= toolbox_top + 180.0,
            "wall must sit under the idle chat box, not behind it: wall_top={top} box_bottom={}",
            toolbox_top + 180.0
        );
        assert!(h > 0.0);
        assert!(top + h <= 700.0 + 0.01);
        assert!(!imagine_wall_overlaps_toolbox(top, h, toolbox_top, 180.0));
    }

    #[test]
    fn photogif_wall_stays_under_the_stage_when_working() {
        let dock = imagine_toolbox_dock(false, false, true);
        assert_eq!(dock, ImagineToolboxDock::Bottom);
        let toolbox_top = imagine_toolbox_top(100.0, 600.0, 180.0, dock);
        let leftover = (toolbox_top - 100.0 - IMAGINE_WALL_GAP).max(0.0);
        let stage_h = imagine_stage_h(leftover, "2:3", 720.0);
        let (top, h) = imagine_wall_bounds(100.0, 600.0, toolbox_top, 180.0, dock, stage_h);
        assert!(
            top >= 100.0 + stage_h,
            "wall must sit under the generating box: wall_top={top} stage_bottom={}",
            100.0 + stage_h
        );
        assert!(
            top + h <= toolbox_top + 0.01,
            "wall must not run behind the docked chat box: wall_bottom={} box_top={toolbox_top}",
            top + h
        );
        assert!(!imagine_wall_overlaps_toolbox(top, h, toolbox_top, 180.0));
    }

    #[test]
    fn imagine_receipt_path_reads_the_saved_still() {
        assert_eq!(
            imagine_receipt_path("IMAGINE: /tmp/cabin.png").as_deref(),
            Some("/tmp/cabin.png")
        );
        assert_eq!(
            imagine_receipt_path("  IMAGINE: /work/night.jpg \n").as_deref(),
            Some("/work/night.jpg")
        );
        assert!(imagine_receipt_path("IMAGINE:").is_none());
        assert!(imagine_receipt_path("IMAGINE_PROMPT: a cabin at night").is_none());
        assert!(imagine_receipt_path("ok").is_none());
        assert_eq!(
            last_imagine_receipt(
                [
                    "hello",
                    "IMAGINE: /tmp/one.png",
                    "IMAGINE_PROMPT: skip me",
                    "IMAGINE: /tmp/two.png",
                ]
                .into_iter()
            )
            .as_deref(),
            Some("/tmp/two.png")
        );
        assert!(last_imagine_receipt(["hello"].into_iter()).is_none());
    }

    #[test]
    fn generating_stage_sits_above_the_docked_chat_box() {
        assert!(imagine_stage_visible(true, false));
        assert!(imagine_stage_visible(false, true));
        assert!(!imagine_stage_visible(false, false));
        let leftover = 400.0;
        let stage_h = imagine_stage_h(leftover, "2:3", 720.0);
        assert!(
            stage_h > leftover * 0.7 && stage_h < leftover,
            "stage must use most of the space above the chat box: {stage_h} of {leftover}"
        );
        let dock = imagine_toolbox_dock(true, true, true);
        assert_eq!(dock, ImagineToolboxDock::Bottom);
        let toolbox_top = imagine_toolbox_top(100.0, 600.0, 180.0, dock);
        let avail = (toolbox_top - 100.0 - IMAGINE_WALL_GAP).max(0.0);
        let stage_h = imagine_stage_h(avail, "2:3", 720.0);
        let (wall_top, _wall_h) =
            imagine_wall_bounds(100.0, 600.0, toolbox_top, 180.0, dock, stage_h);
        assert!(
            100.0 + stage_h <= toolbox_top,
            "generating box must sit above the docked chat box: stage_bottom={} box_top={toolbox_top}",
            100.0 + stage_h
        );
        assert!(
            wall_top >= 100.0 + stage_h,
            "wall starts under the generating box so you can scroll to it: wall_top={wall_top}"
        );
        assert!(wall_top <= toolbox_top);
        let gif = wall_gif_from_generation("/tmp/night.png", "a night cabin", 9, "2:3");
        assert_eq!(gif.path_a, "/tmp/night.png");
        assert!(gif.prompt.contains("night cabin"));
        assert!(gif.tall);
        let vid = wall_gif_from_generation("/tmp/clip.mp4", "waves", 10, "16:9");
        assert!(!vid.tall);
        assert!(imagine_is_video_path(&vid.path_a));
    }

    fn video_req<'a>(
        op: ImagineVideoOp,
        model: &'a str,
        duration: u32,
        resolution: &'a str,
        aspect: &'a str,
    ) -> VideoBodyReq<'a> {
        VideoBodyReq {
            prompt: "waves",
            model,
            op,
            duration,
            resolution,
            aspect,
            generate_audio: true,
            image_url: "data:image/png;base64,aa",
            video_url: "https://vid.example/in.mp4",
            image_file_id: "",
            video_file_id: "",
            last_frame_url: "",
            last_frame_file_id: "",
            keyframes: &[],
            reference_audios: &[],
            storage_options: None,
        }
    }

    #[test]
    fn imagine_requests_every_mode() {
        let zero = imagine_generation_body("cabin", "nope", 0, "4k", "nope", "high", "nope");
        assert_eq!(zero["model"], DEFAULT_IMAGINE_MODEL);
        assert_eq!(zero["n"], 1);
        assert_eq!(zero["resolution"], "1k");
        assert_eq!(zero["response_format"], "url");
        assert!(zero.get("aspect_ratio").is_none());
        assert!(zero.get("quality").is_none(), "4k must not invent quality");
        let many = imagine_generation_body(
            "cabin",
            "grok-imagine-image-2.0",
            99,
            "2k",
            "16:9",
            "medium",
            "b64_json",
        );
        assert_eq!(many["n"], 10);
        assert_eq!(many["resolution"], "2k");
        assert_eq!(many["aspect_ratio"], "16:9");
        assert_eq!(many["quality"], "medium");
        assert_eq!(many["response_format"], "b64_json");
        let auto = imagine_generation_body(
            "cabin",
            "grok-imagine-image-2.0",
            2,
            "1k",
            "auto",
            "auto",
            "url",
        );
        assert!(auto.get("aspect_ratio").is_none());
        assert_eq!(auto["quality"], "auto");
        let other =
            imagine_generation_body("cabin", "grok-imagine-image", 1, "2k", "1:1", "low", "url");
        assert_eq!(other["model"], "grok-imagine-image");
        assert!(other.get("quality").is_none(), "quality only on 2.0");
        assert_eq!(other["aspect_ratio"], "1:1");
        let retired = imagine_generation_body(
            "cabin",
            " grok-imagine-image-quality ",
            1,
            "2k",
            "1:1",
            "medium",
            "url",
        );
        assert_eq!(retired["model"], "grok-imagine-image-2.0");
        assert_eq!(
            retired["quality"], "low",
            "xAI serves the retired id at low"
        );
        assert!(!IMAGINE_IMAGE_MODELS.contains(&"grok-imagine-image-quality"));
        assert!(IMAGINE_API_ASPECTS.contains(&"19.5:9"));
        assert!(IMAGINE_QUALITIES.contains(&"medium"));
        assert_eq!(IMAGINE_IMAGE_MODELS[0], DEFAULT_IMAGINE_MODEL);

        let one = imagine_edit_body(
            "fix the sky",
            "grok-imagine-image",
            &["data:image/png;base64,aa"],
            None,
            1,
            "1k",
            "auto",
            "url",
        );
        assert!(one.get("image").is_some());
        assert!(one.get("images").is_none());
        assert!(one.get("mask").is_none());
        let two = imagine_edit_body(
            "fix",
            "grok-imagine-image-2.0",
            &["data:a", "data:b", "data:c", "data:d"],
            Some("data:mask"),
            1,
            "2k",
            "2:3",
            "url",
        );
        assert!(two.get("image").is_none());
        assert_eq!(two["images"].as_array().map(|a| a.len()), Some(3));
        assert_eq!(two["mask"]["url"], "data:mask");
        let fall = imagine_edit_mask_fallback(
            "fix",
            "grok-imagine-image-2.0",
            &["data:a"],
            Some("data:mask"),
            1,
            "1k",
            "",
            "url",
        );
        assert!(fall.get("mask").is_none());
        assert_eq!(fall["images"].as_array().map(|a| a.len()), Some(2));
        assert_eq!(fall["images"][1]["url"], "data:mask");
        assert!(fall["prompt"]
            .as_str()
            .unwrap_or("")
            .contains(MASK_PROMPT_NOTE));
        assert!(imagine_mask_rejected("HTTP 400: unknown field mask"));
        assert!(!imagine_mask_rejected("HTTP 401: bad credentials"));
        assert!(!imagine_mask_rejected("please include a mask"));

        let t2v = imagine_video_body(&video_req(
            ImagineVideoOp::TextToVideo,
            "grok-imagine-video-1.5",
            0,
            "1080p",
            "16:9",
        ));
        assert_eq!(t2v["model"], DEFAULT_VIDEO_MODEL);
        assert_eq!(t2v["duration"], 1, "0 clamps up to 1 on generations");
        assert_eq!(t2v["resolution"], "1080p");
        assert_eq!(t2v["aspect_ratio"], "16:9");
        assert_eq!(t2v["generate_audio"], true);
        assert!(t2v.get("image").is_none());
        let legacy = imagine_video_body(&video_req(
            ImagineVideoOp::TextToVideo,
            "grok-imagine-video",
            20,
            "1080p",
            "auto",
        ));
        assert_eq!(legacy["duration"], 15);
        assert_eq!(legacy["resolution"], "720p", "1080p only on 1.5");
        assert!(legacy.get("aspect_ratio").is_none());
        let i2v = imagine_video_body(&video_req(
            ImagineVideoOp::ImageToVideo,
            "grok-imagine-video-1.5",
            6,
            "1080p",
            "16:9",
        ));
        assert_eq!(i2v["resolution"], "1080p");
        assert!(
            i2v.get("aspect_ratio").is_none(),
            "aspect only on text-to-video"
        );
        assert_eq!(i2v["image"]["url"], "data:image/png;base64,aa");
        let edit = imagine_video_body(&video_req(
            ImagineVideoOp::Edit,
            "grok-imagine-video-1.5",
            15,
            "1080p",
            "16:9",
        ));
        assert!(edit.get("duration").is_none());
        assert!(edit.get("aspect_ratio").is_none());
        assert!(edit.get("resolution").is_none());
        assert!(edit.get("generate_audio").is_none());
        assert_eq!(edit["video"]["url"], "https://vid.example/in.mp4");
        for (raw, expect) in [(0, 6u32), (1, 2), (15, 10), (6, 6)] {
            let ext = imagine_video_body(&video_req(
                ImagineVideoOp::Extend,
                "grok-imagine-video-1.5",
                raw,
                "1080p",
                "16:9",
            ));
            assert_eq!(ext["duration"], expect, "extend {raw}");
            assert!(ext.get("resolution").is_none());
            assert!(ext.get("aspect_ratio").is_none());
            assert_eq!(ext["video"]["url"], "https://vid.example/in.mp4");
        }
        assert_eq!(IMAGINE_VIDEO_MODELS[0], DEFAULT_VIDEO_MODEL);
        assert_eq!(
            video_resolution_for("grok-imagine-video", ImagineVideoOp::ImageToVideo, "1080p"),
            "720p"
        );

        let many_urls = json!({
            "data": [{ "url": "https://a" }, { "b64_json": "qq" }]
        });
        let urls = parse_imagine_urls(&many_urls);
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0], "https://a");
        assert!(urls[1].starts_with("data:image/png;base64,"));
        assert_eq!(parse_imagine_url(&many_urls).as_deref(), Some("https://a"));
        let detail = video_failure_detail(&json!({
            "error": { "message": "blocked", "code": "content_policy" }
        }));
        assert!(detail.contains("content_policy"), "{detail}");
        assert!(detail.contains("blocked"), "{detail}");
        assert_eq!(parse_video_job_status("expired"), VideoJobStatus::Expired);
        assert_eq!(parse_video_job_status("failed"), VideoJobStatus::Failed);

        let png = b"\x89PNG\r\n\x1a\nhello";
        let uri = image_bytes_data_uri(png).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"), "{uri}");
        let big = vec![0u8; crate::IMAGE_FILE_CAP as usize + 1];
        assert!(image_bytes_data_uri(&big).unwrap_err().contains("8 MB"));
        let vid_err = video_bytes_data_uri(&big).unwrap_err();
        assert!(vid_err.to_ascii_lowercase().contains("url"), "{vid_err}");
    }

    #[test]
    fn imagine_request_source_never_names_cli_login() {
        let src = include_str!("imagine.rs");
        for banned in [
            concat!("grok_cli_", "key"),
            concat!("auth", ".json"),
            concat!("refresh_grok_", "login"),
            concat!("cli-chat-", "proxy"),
        ] {
            assert!(!src.contains(banned), "{banned}");
        }
    }

    #[test]
    fn video_15_image_20_file_id_and_storage_options_serialize_literally() {
        let img_gen = imagine_generation_req_body(&ImageGenerationReq {
            prompt: "a lighthouse",
            model: "grok-imagine-image-2.0",
            n: 1,
            resolution: "2k",
            aspect: "16:9",
            quality: "low",
            response_format: "url",
            file_id: Some("file_img_01"),
            storage_options: Some(StorageOptions {
                ttl_seconds: Some(3600),
                persist: Some(true),
            }),
        });
        assert_eq!(img_gen["model"], "grok-imagine-image-2.0");
        assert_eq!(img_gen["quality"], "low");
        assert_eq!(img_gen["file_id"], "file_img_01");
        assert_eq!(
            img_gen["storage_options"],
            json!({ "ttl_seconds": 3600, "persist": true })
        );

        let img_edit = imagine_edit_req_body(&ImageEditReq {
            prompt: "brighten",
            model: "grok-imagine-image-2.0",
            sources: &[MediaSourceRef::file_id("file_src_1")],
            mask: Some(MediaSourceRef::file_id("file_mask_1")),
            n: 1,
            resolution: "2k",
            aspect: "1:1",
            quality: "medium",
            response_format: "url",
            storage_options: Some(StorageOptions {
                ttl_seconds: Some(600),
                persist: Some(false),
            }),
        });
        assert_eq!(img_edit["model"], "grok-imagine-image-2.0");
        assert_eq!(img_edit["quality"], "medium");
        assert_eq!(img_edit["image"], json!({ "file_id": "file_src_1" }));
        assert_eq!(img_edit["mask"], json!({ "file_id": "file_mask_1" }));
        assert_eq!(
            img_edit["storage_options"],
            json!({ "ttl_seconds": 600, "persist": false })
        );

        let kfs = [
            VideoKeyframe {
                timestamp: 0.0,
                image_url: Some("https://cdn.example/kf0.png".into()),
                file_id: None,
            },
            VideoKeyframe {
                timestamp: 3.5,
                image_url: None,
                file_id: Some("file_kf_1".into()),
            },
            VideoKeyframe {
                timestamp: 7.0,
                image_url: Some("https://cdn.example/kf2.png".into()),
                file_id: None,
            },
            VideoKeyframe {
                timestamp: 10.0,
                image_url: None,
                file_id: Some("file_kf_3".into()),
            },
        ];
        let audios = [
            ReferenceAudio {
                url: Some("https://cdn.example/a.mp3".into()),
                file_id: None,
            },
            ReferenceAudio {
                url: None,
                file_id: Some("file_audio_2".into()),
            },
        ];
        let vid = try_imagine_video_body(&VideoBodyReq {
            prompt: "ocean storm",
            model: "grok-imagine-video-1.5",
            op: ImagineVideoOp::ImageToVideo,
            duration: 10,
            resolution: "1080p",
            aspect: "16:9",
            generate_audio: false,
            image_url: "",
            video_url: "",
            image_file_id: "file_start_1",
            video_file_id: "",
            last_frame_url: "https://cdn.example/last.png",
            last_frame_file_id: "file_last_9",
            keyframes: &kfs,
            reference_audios: &audios,
            storage_options: Some(StorageOptions {
                ttl_seconds: Some(7200),
                persist: Some(true),
            }),
        })
        .expect("valid video 1.5 request");
        assert_eq!(vid["model"], "grok-imagine-video-1.5");
        assert_eq!(vid["resolution"], "1080p");
        assert_eq!(vid["generate_audio"], false);
        assert_eq!(vid["image"], json!({ "file_id": "file_start_1" }));
        assert_eq!(vid["last_frame_url"], "https://cdn.example/last.png");
        assert_eq!(vid["last_frame_file_id"], "file_last_9");
        assert_eq!(
            vid["keyframes"],
            json!([
                { "timestamp": 0.0, "image": { "url": "https://cdn.example/kf0.png" } },
                { "timestamp": 3.5, "image": { "file_id": "file_kf_1" } },
                { "timestamp": 7.0, "image": { "url": "https://cdn.example/kf2.png" } },
                { "timestamp": 10.0, "image": { "file_id": "file_kf_3" } },
            ])
        );
        assert_eq!(
            vid["reference_audios"],
            json!([
                { "url": "https://cdn.example/a.mp3" },
                { "file_id": "file_audio_2" },
            ])
        );
        assert_eq!(
            vid["storage_options"],
            json!({ "ttl_seconds": 7200, "persist": true })
        );
    }

    #[test]
    fn video_keyframes_validation_enforces_max_4_and_bounds() {
        let valid_one = VideoKeyframe {
            timestamp: 1.0,
            image_url: Some("https://cdn.example/1.png".into()),
            file_id: None,
        };
        assert!(validate_video_keyframes(&vec![valid_one.clone(); 4], Some(10)).is_ok());

        let too_many = vec![valid_one.clone(); 5];
        let err_count = validate_video_keyframes(&too_many, Some(10)).unwrap_err();
        assert!(err_count.contains("4"), "{err_count}");

        let neg = [VideoKeyframe {
            timestamp: -0.5,
            image_url: Some("https://cdn.example/1.png".into()),
            file_id: None,
        }];
        assert!(validate_video_keyframes(&neg, Some(10))
            .unwrap_err()
            .contains("non-negative"));

        let past_end = [VideoKeyframe {
            timestamp: 11.0,
            image_url: Some("https://cdn.example/1.png".into()),
            file_id: None,
        }];
        assert!(validate_video_keyframes(&past_end, Some(10))
            .unwrap_err()
            .contains("duration"));

        let empty_src = [VideoKeyframe {
            timestamp: 2.0,
            image_url: None,
            file_id: None,
        }];
        assert!(validate_video_keyframes(&empty_src, Some(10))
            .unwrap_err()
            .contains("image_url or file_id"));

        let both_src = [VideoKeyframe {
            timestamp: 2.0,
            image_url: Some("https://cdn.example/1.png".into()),
            file_id: Some("file_1".into()),
        }];
        assert!(validate_video_keyframes(&both_src, Some(10))
            .unwrap_err()
            .contains("both"));
    }
}
