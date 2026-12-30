//! Imagine tools for the native engine. Request bodies come from
//! `nyx_core`'s Imagine module. A missing bearer does not dial.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use super::ToolOutput;

pub trait ImagineApi: Send + Sync {
    fn post_json(&self, path: &str, body: &Value) -> Result<Value, String>;
    fn get_json(&self, path: &str) -> Result<Value, String>;
    /// Bytes of a result URL, capped. The default never dials.
    fn download(&self, url: &str) -> Result<Vec<u8>, String> {
        let _ = url;
        Err("download not available".into())
    }
    /// Something to sign with, from a keychain read only. A client made with
    /// a bearer always has it.
    fn ready(&self) -> bool {
        true
    }
    /// A bearer is in hand, or why there is none: a lazy client resolves it
    /// here (it may refresh).
    fn signs(&self) -> Result<(), String> {
        Ok(())
    }
    /// The client signing right now, kept for one job's polls and downloads.
    /// `None`: this one.
    fn pin(&self) -> Option<Arc<dyn ImagineApi>> {
        None
    }
    /// A post that may go once more, signed another way, when xAI refuses the
    /// first bearer. `resend` passes the EgressGuard again first; `Ok(false)`
    /// means stopped, so the first answer stands. A fixed client sends once.
    /// Also hands back the client that took the job, like [`Self::pin`].
    fn post_json_or_resend(
        &self,
        path: &str,
        body: &Value,
        resend: &dyn Fn() -> Result<bool, String>,
    ) -> Result<(Value, Option<Arc<dyn ImagineApi>>), String> {
        let _ = resend;
        self.post_json(path, body).map(|body| (body, None))
    }
}

/// Where chat's Imagine bearer comes from. Nothing is read until a media tool
/// runs, so a turn that draws nothing never waits on a sign-in refresh.
pub trait ImagineSource: Send + Sync {
    /// Something to sign with. A keychain read only; no refresh goes out.
    fn ready(&self) -> bool;
    /// The first bearer, and `true` when it is Imagine's own sign-in. May refresh.
    fn bearer(&self) -> Result<(String, bool), String>;
    /// Chat's bearer, asked for once after xAI refused Imagine's own. Its
    /// error is shown as is.
    fn shared(&self) -> Result<String, String>;
}

/// Makes the client for a bearer: xAI in the app, a fake in tests.
pub(crate) type Dial = Box<dyn Fn(String) -> Arc<dyn ImagineApi> + Send + Sync>;

pub(crate) fn dial_xai(bearer: String) -> Arc<dyn ImagineApi> {
    Arc::new(UreqImagine::new(bearer))
}

enum Signed {
    Own(Arc<dyn ImagineApi>),
    Shared(Arc<dyn ImagineApi>),
    Failed(String),
}

/// One turn's Imagine client. The bearer is resolved on the first media call,
/// at most once, and swapped once for chat's when xAI refuses Imagine's own.
/// Later posts in the turn use whichever won; a job's polls and downloads keep
/// the client its post went out on.
pub(crate) struct LazyImagine {
    source: Arc<dyn ImagineSource>,
    dial: Dial,
    signed: Mutex<Option<Signed>>,
}

impl LazyImagine {
    pub(crate) fn new(source: Arc<dyn ImagineSource>, dial: Dial) -> Self {
        Self {
            source,
            dial,
            signed: Mutex::new(None),
        }
    }

    /// The client and whether it signs with Imagine's own sign-in. The lock is
    /// held while the bearer resolves, so subagents in the turn wait for one.
    fn client(&self) -> Result<(Arc<dyn ImagineApi>, bool), String> {
        let mut signed = self.signed.lock().unwrap_or_else(|err| err.into_inner());
        let signed = signed.get_or_insert_with(|| match self.source.bearer() {
            Ok((bearer, true)) => Signed::Own((self.dial)(bearer)),
            Ok((bearer, false)) => Signed::Shared((self.dial)(bearer)),
            Err(err) => Signed::Failed(err),
        });
        match signed {
            Signed::Own(api) => Ok((Arc::clone(api), true)),
            Signed::Shared(api) => Ok((Arc::clone(api), false)),
            Signed::Failed(err) => Err(err.clone()),
        }
    }

    /// xAI refused Imagine's own sign-in: switch to chat's for the rest of the
    /// turn, or remember why there is none.
    fn lend(&self) -> Result<Arc<dyn ImagineApi>, String> {
        let mut signed = self.signed.lock().unwrap_or_else(|err| err.into_inner());
        let next = match signed.take() {
            Some(Signed::Own(_)) | None => match self.source.shared() {
                Ok(bearer) => Signed::Shared((self.dial)(bearer)),
                Err(err) => Signed::Failed(err),
            },
            Some(kept) => kept,
        };
        let out = match &next {
            Signed::Own(api) | Signed::Shared(api) => Ok(Arc::clone(api)),
            Signed::Failed(err) => Err(err.clone()),
        };
        *signed = Some(next);
        out
    }
}

/// xAI turned the bearer away (the Imagine page's test for a refused bearer).
fn refused(err: &str) -> bool {
    err.starts_with("HTTP 401") || err.starts_with("HTTP 403")
}

impl ImagineApi for LazyImagine {
    fn ready(&self) -> bool {
        self.source.ready()
    }

    fn signs(&self) -> Result<(), String> {
        self.client().map(|_| ())
    }

    fn pin(&self) -> Option<Arc<dyn ImagineApi>> {
        self.client().ok().map(|(api, _)| api)
    }

    fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.client()?.0.post_json(path, body)
    }

    /// Only a post goes again: it starts the job, and the job keeps the client
    /// it went out on, so a poll or download never switches accounts halfway.
    /// Chat's bearer is asked for before the guard runs again, so with none to
    /// lend nothing is parked or logged twice.
    fn post_json_or_resend(
        &self,
        path: &str,
        body: &Value,
        resend: &dyn Fn() -> Result<bool, String>,
    ) -> Result<(Value, Option<Arc<dyn ImagineApi>>), String> {
        let (api, own) = self.client()?;
        match api.post_json(path, body) {
            Err(err) if own && refused(&err) => {
                let shared = self.lend()?;
                if !resend()? {
                    return Err(err);
                }
                let body = shared.post_json(path, body)?;
                Ok((body, Some(shared)))
            }
            done => done.map(|body| (body, Some(api))),
        }
    }

    fn get_json(&self, path: &str) -> Result<Value, String> {
        self.client()?.0.get_json(path)
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, String> {
        self.client()?.0.download(url)
    }
}

/// Largest result file kept (same cap as the cabin's Imagine downloads).
const MEDIA_CAP: u64 = nyx_core::MEDIA_FILE_CAP;
/// Video jobs: poll every 5 s for up to 8 minutes, like the cabin's Imagine page.
const VIDEO_POLL: Duration = Duration::from_secs(5);
const VIDEO_DEADLINE: Duration = Duration::from_secs(480);

pub(crate) struct BlockedImagine;

impl ImagineApi for BlockedImagine {
    fn post_json(&self, _path: &str, _body: &Value) -> Result<Value, String> {
        Err(nyx_core::XAI_NEED_SIGNIN.to_string())
    }

    fn get_json(&self, _path: &str) -> Result<Value, String> {
        Err(nyx_core::XAI_NEED_SIGNIN.to_string())
    }

    fn ready(&self) -> bool {
        false
    }

    fn signs(&self) -> Result<(), String> {
        Err(nyx_core::XAI_NEED_SIGNIN.to_string())
    }
}

pub(crate) struct UreqImagine {
    agent: nyx_core::http::Agent,
    bearer: String,
}

fn imagine_opts() -> nyx_core::http::Opts {
    nyx_core::http::Opts {
        connect: Duration::from_secs(20),
        overall: Some(Duration::from_secs(120)),
        public_only: true,
        redirects: 0,
        ..Default::default()
    }
}

impl UreqImagine {
    pub(crate) fn new(bearer: String) -> Self {
        let agent = nyx_core::http::agent(imagine_opts());
        Self { agent, bearer }
    }

    fn auth_header(&self) -> String {
        let bearer = &self.bearer;
        format!("Bearer {bearer}")
    }
    fn post_at(&self, url: &str, body: &Value) -> Result<Value, String> {
        let response = self
            .agent
            .post(url)
            .header("Authorization", &self.auth_header())
            .header("User-Agent", crate::USER_AGENT)
            .any_status()
            .send_json(body);
        let response = answered(response)?;
        response.into_json::<Value>().map_err(|err| err.to_string())
    }
}

impl ImagineApi for UreqImagine {
    fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.post_at(&endpoint(path), body)
    }

    fn get_json(&self, path: &str) -> Result<Value, String> {
        let response = self
            .agent
            .get(&endpoint(path))
            .header("Authorization", &self.auth_header())
            .header("User-Agent", crate::USER_AGENT)
            .any_status()
            .call();
        let response = answered(response)?;
        response.into_json::<Value>().map_err(|err| err.to_string())
    }

    /// HTTPS only, public addresses only (the agent's resolver), and check
    /// every redirect destination before sending any headers.
    fn download(&self, url: &str) -> Result<Vec<u8>, String> {
        let resp = media_download_response(url, &|hop| guard(hop, &[]), &|hop, send_bearer| {
            let mut req = self
                .agent
                .get(hop)
                .header("User-Agent", crate::USER_AGENT)
                .any_status();
            if send_bearer {
                req = req.header("Authorization", &self.auth_header());
            }
            req.call().map_err(|err| err.to_string())
        })?;
        let mut buf = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(resp.into_reader(), MEDIA_CAP + 1),
            &mut buf,
        )
        .map_err(|err| err.to_string())?;
        if buf.len() as u64 > MEDIA_CAP {
            return Err("media too large".into());
        }
        Ok(buf)
    }
}

/// Separate the hop policy from the transport so every destination is
/// checked before it is dialed, and credentials are selected per hop.
fn media_download_response(
    url: &str,
    check: &dyn Fn(&str) -> Result<(), String>,
    send: &dyn Fn(&str, bool) -> Result<nyx_core::http::Response, String>,
) -> Result<nyx_core::http::Response, String> {
    const MAX_HOPS: usize = 5;
    let mut url = url.to_string();
    for hop in 0..=MAX_HOPS {
        let host = https_host(&url).ok_or("media url must be https")?;
        check(&url)?;
        let resp = send(&url, host == "x.ai" || host.ends_with(".x.ai"))?;
        if !matches!(resp.status(), 301 | 302 | 303 | 307 | 308) {
            return answered(Ok(resp));
        }
        if hop == MAX_HOPS {
            return Err("too many media redirects".into());
        }
        let location = resp
            .header("location")
            .ok_or("media redirect missing Location")?;
        url = nyx_core::http::resolve_redirect(&url, location)?;
    }
    unreachable!("bounded hop loop returns")
}

fn endpoint(path: &str) -> String {
    format!(
        "{}/{}",
        nyx_core::XAI_BASE.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// EgressGuard (Spike-4c) in front of each Imagine call. The prompt is chat,
/// or personal when it carries a recall-pack line; api.x.ai is a model host,
/// so both go with one line. Polls and result downloads carry no user data.
fn guard(url: &str, data: &[crate::harness::DataClass]) -> Result<(), String> {
    let req = crate::harness::EgressReq::new(url, data);
    crate::harness::guard_quiet(&crate::perm::config_dir(), &req)
}

fn https_host(url: &str) -> Option<String> {
    let rest = url.trim().strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || authority.contains('@')
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    nyx_core::http::dialed_host(url)
}

/// A 2xx answer, or the error text for a 3xx/4xx/5xx (sent with `any_status`,
/// so its whole body is read) or no answer.
fn answered(
    sent: Result<nyx_core::http::Response, nyx_core::http::Error>,
) -> Result<nyx_core::http::Response, String> {
    match sent {
        Ok(resp) if (300..400).contains(&resp.status()) => {
            Err(format!("HTTP {} redirect refused", resp.status()))
        }
        Ok(resp) if resp.status() >= 400 => {
            let status = resp.status();
            let body = resp.into_string().unwrap_or_default();
            let body: String = body.chars().take(500).collect();
            Err(format!("HTTP {status} {body}"))
        }
        Ok(resp) => Ok(resp),
        Err(err) => Err(format!("imagine request failed: {err}")),
    }
}

#[derive(Debug)]
pub(crate) struct MediaCall {
    pub path: &'static str,
    pub body: Value,
    pub poll: bool,
    pub mask_fallback: Option<Value>,
}

pub(crate) fn schemas() -> Vec<Value> {
    vec![
        image_generate_schema(),
        image_edit_schema(),
        video_generate_schema(),
        video_edit_schema(),
        video_extend_schema(),
    ]
}

fn image_generate_schema() -> Value {
    json!({
        "type": "function",
        "name": "image_generate",
        "description": "Generate images. n is 1 to 10. resolution is 1k or 2k. quality is auto, low, or medium on grok-imagine-image-2.0. Spends credits and is not read-only.",
        "parameters": {
            "type": "object",
            "properties": {
                "prompt": {"type": "string"},
                "n": {"type": "integer", "description": "1 to 10. Default 1."},
                "resolution": {"type": "string", "description": "1k or 2k. Default 1k."},
                "aspect_ratio": {"type": "string"},
                "quality": {"type": "string", "description": "auto, low, or medium."},
                "model": {"type": "string"},
                "file_id": {"type": "string", "description": "Optional Files API file_id input."},
                "storage_options": {
                    "type": "object",
                    "properties": {
                        "ttl_seconds": {"type": "integer"},
                        "persist": {"type": "boolean"}
                    },
                    "additionalProperties": false
                }
            },
            "required": ["prompt"],
            "additionalProperties": false
        }
    })
}

fn image_edit_schema() -> Value {
    json!({
        "type": "function",
        "name": "image_edit",
        "description": "Edit one to three source images. Optional mask. n is 1 to 10. resolution is 1k or 2k. Spends credits and is not read-only.",
        "parameters": {
            "type": "object",
            "properties": {
                "prompt": {"type": "string"},
                "image": {"type": "string", "description": "Source image URL."},
                "images": {"type": "array", "items": {"type": "string"}, "description": "One to three source URLs."},
                "file_id": {"type": "string", "description": "Source Files API file_id."},
                "file_ids": {"type": "array", "items": {"type": "string"}, "description": "One to three source Files API file_ids."},
                "mask": {"type": "string"},
                "mask_file_id": {"type": "string", "description": "Optional mask Files API file_id."},
                "n": {"type": "integer"},
                "resolution": {"type": "string"},
                "aspect_ratio": {"type": "string"},
                "quality": {"type": "string", "description": "auto, low, or medium."},
                "model": {"type": "string"},
                "storage_options": {
                    "type": "object",
                    "properties": {
                        "ttl_seconds": {"type": "integer"},
                        "persist": {"type": "boolean"}
                    },
                    "additionalProperties": false
                }
            },
            "required": ["prompt"],
            "additionalProperties": false
        }
    })
}

fn video_generate_schema() -> Value {
    json!({
        "type": "function",
        "name": "video_generate",
        "description": "Text-to-video, or image-to-video when image or image_file_id is set. duration is 1 to 15 seconds. resolution is 480p, 720p, or 1080p. Spends credits and is not read-only.",
        "parameters": {
            "type": "object",
            "properties": {
                "prompt": {"type": "string"},
                "duration": {"type": "integer"},
                "resolution": {"type": "string"},
                "aspect_ratio": {"type": "string"},
                "image": {"type": "string", "description": "When set, the call is image-to-video."},
                "image_file_id": {"type": "string", "description": "Source image Files API file_id."},
                "last_frame_url": {"type": "string"},
                "last_frame_file_id": {"type": "string"},
                "keyframes": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "timestamp": {"type": "number"},
                            "image_url": {"type": "string"},
                            "file_id": {"type": "string"}
                        },
                        "required": ["timestamp"],
                        "additionalProperties": false
                    },
                    "description": "Up to 4 keyframes with timestamp and image_url or file_id."
                },
                "reference_audios": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "url": {"type": "string"},
                            "file_id": {"type": "string"}
                        },
                        "additionalProperties": false
                    }
                },
                "generate_audio": {"type": "boolean"},
                "model": {"type": "string"},
                "storage_options": {
                    "type": "object",
                    "properties": {
                        "ttl_seconds": {"type": "integer"},
                        "persist": {"type": "boolean"}
                    },
                    "additionalProperties": false
                }
            },
            "required": ["prompt"],
            "additionalProperties": false
        }
    })
}

fn video_edit_schema() -> Value {
    json!({
        "type": "function",
        "name": "video_edit",
        "description": "Edit an existing video. Spends credits and is not read-only.",
        "parameters": {
            "type": "object",
            "properties": {
                "prompt": {"type": "string"},
                "video": {"type": "string"},
                "video_file_id": {"type": "string", "description": "Source video Files API file_id."},
                "model": {"type": "string"},
                "storage_options": {
                    "type": "object",
                    "properties": {
                        "ttl_seconds": {"type": "integer"},
                        "persist": {"type": "boolean"}
                    },
                    "additionalProperties": false
                }
            },
            "required": ["prompt"],
            "additionalProperties": false
        }
    })
}

fn video_extend_schema() -> Value {
    json!({
        "type": "function",
        "name": "video_extend",
        "description": "Extend an existing video. duration is clamped by the Imagine API (default 6 seconds). Spends credits and is not read-only.",
        "parameters": {
            "type": "object",
            "properties": {
                "prompt": {"type": "string"},
                "video": {"type": "string"},
                "video_file_id": {"type": "string", "description": "Source video Files API file_id."},
                "duration": {"type": "integer"},
                "model": {"type": "string"},
                "storage_options": {
                    "type": "object",
                    "properties": {
                        "ttl_seconds": {"type": "integer"},
                        "persist": {"type": "boolean"}
                    },
                    "additionalProperties": false
                }
            },
            "required": ["prompt"],
            "additionalProperties": false
        }
    })
}

/// Grok Imagine takes a clean picture: Offline only lets it be reached and a
/// bearer is in hand. Otherwise the picture model here draws it, as when
/// signed out.
fn imagine_takes_it(imagine: Option<&Arc<dyn ImagineApi>>) -> bool {
    imagine.is_some_and(|api| {
        nyx_core::offline::check_url(&endpoint("images/generations")).is_ok() && api.signs().is_ok()
    })
}

/// How many times `image_generate` and its siblings entered the tool. Tests
/// check that an identical prompt is not drawn again.
#[cfg(test)]
pub(crate) static IMAGE_RUNS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn run_with_ports(name: &str, args: &Value, stop: &dyn Fn() -> bool) -> ToolOutput {
    #[cfg(test)]
    IMAGE_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    run_with_kit(name, args, &crate::route::local_image::kit_here, stop)
}

/// [`run_with_ports`] with the picture model lookup passed in.
fn run_with_kit(
    name: &str,
    args: &Value,
    kit: &dyn Fn() -> Option<crate::route::local_image::Kit>,
    stop: &dyn Fn() -> bool,
) -> ToolOutput {
    let ports = super::ports::current();
    let imagine = ports.imagine.filter(|api| api.ready());
    // A chat running on this computer draws here when it can; Grok Imagine
    // takes the cloud chats.
    let imagine_first = std::cell::Cell::new(false);
    if let Some(out) = on_device(
        name,
        args,
        &|| {
            let first = !crate::route::live::step_on_device() && imagine_takes_it(imagine.as_ref());
            imagine_first.set(first);
            first
        },
        kit,
        stop,
        ports.media_dir.as_deref(),
    ) {
        return out;
    }
    let out = match imagine {
        Some(api) => execute_with(name, args, api.as_ref(), stop, ports.media_dir.as_deref()),
        None => ToolOutput::err(nyx_core::XAI_NEED_SIGNIN),
    };
    if !out.failed || name != "image_generate" {
        return out;
    }
    // Grok Imagine went first and couldn't make the picture: the picture
    // model here is the next source. Only when neither can take it does the
    // error say what to set up.
    if imagine_first.get() && next_source_may_take(&out.text) {
        if let Some(here) = on_device(name, args, &|| false, kit, stop, ports.media_dir.as_deref())
        {
            return here;
        }
    }
    if out.text == nyx_core::XAI_NEED_SIGNIN {
        return ToolOutput::err(crate::route::local_image::NO_SOURCE);
    }
    out
}

/// A Grok Imagine failure another source could get past: no sign-in, a
/// refused or ended one, a busy or down service, or no network. A request
/// xAI turned down for what it asks (any other 4xx) and a Stop are not.
fn next_source_may_take(err: &str) -> bool {
    if err == "cancelled" {
        return false;
    }
    !err.starts_with("HTTP 4") || refused(err) || err.starts_with("HTTP 429")
}

/// A picture is drawn on this computer when it must or can: an 18+ prompt
/// only ever is (never online), and a clean one is when Grok Imagine can't
/// be reached or signed (`signed_in`, asked only for a clean picture) and the
/// picture model is on disk. `None` leaves the call to Grok Imagine.
/// A banned prompt is refused here before anything runs.
pub(crate) fn on_device(
    name: &str,
    args: &Value,
    signed_in: &dyn Fn() -> bool,
    kit: &dyn Fn() -> Option<crate::route::local_image::Kit>,
    stop: &dyn Fn() -> bool,
    media_dir: Option<&std::path::Path>,
) -> Option<ToolOutput> {
    use crate::route::local_image as li;
    use nyx_core::adult_guard::{self as ag, Risk};
    if name != "image_generate" {
        return None;
    }
    let prompt = super::str_field(args, "prompt");
    if prompt.trim().is_empty() {
        return None;
    }
    // The chat model writes this prompt: a hard limit it names only to rule
    // out ("no minors") is not an ask for it (`check_written`).
    let explicit = match ag::check_written(&prompt) {
        Risk::Banned(_) => return Some(ToolOutput::err(ag::MEDIA_BANNED)),
        Risk::Explicit => true,
        Risk::Clean => false,
    };
    if !explicit && signed_in() {
        return None;
    }
    let Some(mut kit) = kit() else {
        return explicit.then(|| ToolOutput::err(li::NEEDS_GUARD));
    };
    // What is drawn: "cat girls" as adult people with cat ears and a tail,
    // and an 18+ picture always says adults only. The rails read it again.
    let prompt = ag::picture_prompt(&prompt, explicit);
    if matches!(ag::check_written(&prompt), Risk::Banned(_)) {
        return Some(ToolOutput::err(ag::MEDIA_BANNED));
    }
    // An 18+ picture takes the uncensored picture model on disk.
    if explicit {
        if let Some(m) = nyx_core::image_engine::image_model_for(&kit.models_dir, true) {
            kit.model = m;
        }
    }
    let aspect = aspect_of(args).unwrap_or_default();
    let dir = media_dir
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| crate::perm::config_dir().join("media"));
    Some(
        match li::make(&kit, &prompt, &aspect, explicit, &dir, stop) {
            Ok(path) => ToolOutput::ok(format!(
                "IMAGINE: {}\n(Made on this computer with {}; nothing was sent.)",
                path.display(),
                kit.model.name
            )),
            Err(e) => ToolOutput::err(e),
        },
    )
}

/// The Imagine client for `bearer`. A blank bearer refuses without dialing.
pub fn imagine_client(bearer: &str) -> Box<dyn ImagineApi> {
    let bearer = bearer.trim();
    if bearer.is_empty() {
        Box::new(BlockedImagine)
    } else {
        Box::new(UreqImagine::new(bearer.to_string()))
    }
}

/// One media tool run outside a chat turn, for a page of its own (the
/// shell's Imagine page): the same request builders, EgressGuard and result
/// saving as chat. Results are downloaded into `media_dir`. When nothing
/// can sign (signed out), stills fall through to the on-device picture
/// model — same idea as chat (#2065).
pub fn run_media_tool(
    name: &str,
    args: &Value,
    api: &dyn ImagineApi,
    stop: &dyn Fn() -> bool,
    media_dir: &std::path::Path,
) -> ToolOutput {
    // No bearer: draw stills here when the picture kit is on disk. A client
    // that can sign still goes to Grok Imagine only (chat owns the busy /
    // refused fallthrough).
    if !api.ready() || api.signs().is_err() {
        if let Some(out) = on_device(
            name,
            args,
            &|| false,
            &crate::route::local_image::kit_here,
            stop,
            Some(media_dir),
        ) {
            return out;
        }
        if name == "image_generate" {
            return ToolOutput::err(crate::route::local_image::NO_SOURCE);
        }
    }
    execute_with(name, args, api, stop, Some(media_dir))
}

/// One cloud picture for Creative Moments. Unlike [`run_media_tool`], a
/// signed-out client never falls through to the on-device engine.
pub fn creative_cloud_image(
    prompt: &str,
    api: &dyn ImagineApi,
    stop: &dyn Fn() -> bool,
    media_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    if !api.ready() {
        return Err("Imagine is not signed in.".into());
    }
    api.signs()?;
    let args = json!({
        "prompt": prompt,
        "model": nyx_core::creative_moments::CLOUD_MODEL,
        "n": 1,
        "resolution": "1k",
        "aspect_ratio": "1:1",
        "quality": "low",
    });
    let out = execute_with("image_generate", &args, api, stop, Some(media_dir));
    if out.failed {
        return Err(out.text);
    }
    out.text
        .lines()
        .filter_map(|line| line.strip_prefix("IMAGINE: "))
        .map(|p| std::path::PathBuf::from(p.trim()))
        .find(|p| p.parent() == Some(media_dir) && p.is_file())
        .ok_or_else(|| "Imagine sent no saved picture.".into())
}

#[cfg(test)]
pub(crate) fn execute(name: &str, args: &Value, api: &dyn ImagineApi) -> ToolOutput {
    let (dir, _cfg) = tests::scratch_config();
    let out = execute_with(name, args, api, &|| false, None);
    let _ = std::fs::remove_dir_all(dir);
    out
}

/// `stop` is cancel or Halt; a video poll checks it every 200 ms.
/// With `media_dir`, each result is downloaded into that folder and the card gets
/// the local path. A failed download keeps the remote URL.
pub(crate) fn execute_with(
    name: &str,
    args: &Value,
    api: &dyn ImagineApi,
    stop: &dyn Fn() -> bool,
    media_dir: Option<&std::path::Path>,
) -> ToolOutput {
    let call = match build_media_call(name, args) {
        Ok(call) => call,
        Err(err) => return ToolOutput::err(err),
    };
    if stop() {
        return ToolOutput::err("cancelled");
    }
    match run_call(&call, api, stop) {
        Ok((text, took)) => match media_dir {
            Some(dir) => ToolOutput::ok(save_results(
                &text,
                took.as_deref().unwrap_or(api),
                dir,
                call.poll,
            )),
            None => ToolOutput::ok(text),
        },
        Err(err) => ToolOutput::err(err),
    }
}

/// Rewrite `IMAGINE: <url>` lines to local files inside `dir`. File names are
/// generated here, never taken from the model or the URL.
fn save_results(text: &str, api: &dyn ImagineApi, dir: &std::path::Path, video: bool) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(url) = line.strip_prefix("IMAGINE: ").map(str::trim) else {
            out.push(line.to_string());
            continue;
        };
        let bytes = if let Some(data) = url.strip_prefix("data:") {
            decode_data_url(data)
        } else {
            guard(url, &[]).and_then(|()| api.download(url))
        };
        let saved = bytes.and_then(|bytes| {
            if bytes.len() < 32 {
                return Err("empty media download".into());
            }
            let ext = media_ext(&bytes, video);
            std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
            let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = dir.join(format!(
                "{}-{}-{n}.{ext}",
                if video { "video" } else { "image" },
                nyx_core::now_ms()
            ));
            std::fs::write(&path, &bytes).map_err(|err| err.to_string())?;
            Ok(path)
        });
        match saved {
            Ok(path) => out.push(format!("IMAGINE: {}", path.display())),
            Err(err) => {
                out.push(format!("IMAGINE: {url}"));
                out.push(format!("(not saved: {err})"));
            }
        }
    }
    out.join("\n")
}

fn decode_data_url(data: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    let (meta, payload) = data
        .split_once(',')
        .ok_or_else(|| "bad data url".to_string())?;
    if !meta.ends_with(";base64") {
        return Err("bad data url".into());
    }
    if payload.len() as u64 > MEDIA_CAP.saturating_mul(4) / 3 + 4 {
        return Err("media too large".into());
    }
    base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|err| err.to_string())
}

fn media_ext(bytes: &[u8], video: bool) -> &'static str {
    if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if video || (bytes.len() > 8 && &bytes[4..8] == b"ftyp") {
        "mp4"
    } else {
        "png"
    }
}

pub(crate) fn build_media_call(name: &str, args: &Value) -> Result<MediaCall, String> {
    match name {
        "image_generate" => image_generate(args),
        "image_edit" => image_edit(args),
        "video_generate" => video_generate(args),
        "video_edit" => video_edit(args),
        "video_extend" => video_extend(args),
        other => Err(format!("unknown media tool {other}")),
    }
}

fn image_generate(args: &Value) -> Result<MediaCall, String> {
    let prompt = prompt_of(args)?;
    let model = model_of(args);
    let n = image_n(args)?;
    let resolution = image_resolution(args)?;
    let aspect = aspect_of(args)?;
    let quality = image_quality(args)?;
    let file_id = optional_str(args, "file_id");
    let storage_options = storage_options_of(args)?;
    let body = nyx_core::imagine_generation_req_body(&nyx_core::ImageGenerationReq {
        prompt: &prompt,
        model: &model,
        n,
        resolution: &resolution,
        aspect: &aspect,
        quality: &quality,
        response_format: "url",
        file_id: file_id.as_deref(),
        storage_options,
    });
    Ok(MediaCall {
        path: "images/generations",
        body,
        poll: false,
        mask_fallback: None,
    })
}

fn image_edit(args: &Value) -> Result<MediaCall, String> {
    let prompt = prompt_of(args)?;
    let model = model_of(args);
    let sources = image_source_refs(args)?;
    let n = image_n(args)?;
    let resolution = image_resolution(args)?;
    let aspect = aspect_of(args)?;
    let quality = image_quality(args)?;
    let mask_url = optional_str(args, "mask");
    let mask_file_id = optional_str(args, "mask_file_id");
    let storage_options = storage_options_of(args)?;
    let mask = if mask_file_id.is_some() || mask_url.is_some() {
        Some(nyx_core::MediaSourceRef {
            url: mask_url.clone(),
            file_id: mask_file_id.clone(),
        })
    } else {
        None
    };
    let body = nyx_core::imagine_edit_req_body(&nyx_core::ImageEditReq {
        prompt: &prompt,
        model: &model,
        sources: &sources,
        mask,
        n,
        resolution: &resolution,
        aspect: &aspect,
        quality: &quality,
        response_format: "url",
        storage_options,
    });
    let mask_fallback = if mask_file_id.is_none()
        && mask_url.as_deref().is_some_and(|item| !item.is_empty())
        && sources.iter().all(|s| s.file_id.is_none())
    {
        let refs: Vec<&str> = sources.iter().filter_map(|s| s.url.as_deref()).collect();
        Some(nyx_core::imagine_edit_mask_fallback(
            &prompt,
            &model,
            &refs,
            mask_url.as_deref(),
            n,
            &resolution,
            &aspect,
            "url",
        ))
    } else {
        None
    };
    Ok(MediaCall {
        path: "images/edits",
        body,
        poll: false,
        mask_fallback,
    })
}

fn video_generate(args: &Value) -> Result<MediaCall, String> {
    let prompt = prompt_of(args)?;
    let model = model_of(args);
    let duration = generate_duration(args)?;
    let resolution = video_resolution(args)?;
    let aspect = aspect_of(args)?;
    let generate_audio = audio_flag(args)?;
    let image = optional_str(args, "image").unwrap_or_default();
    let image_file_id = optional_str(args, "image_file_id").unwrap_or_default();
    let last_frame_url = optional_str(args, "last_frame_url").unwrap_or_default();
    let last_frame_file_id = optional_str(args, "last_frame_file_id").unwrap_or_default();
    let keyframes = keyframes_of(args)?;
    let reference_audios = reference_audios_of(args)?;
    let storage_options = storage_options_of(args)?;
    let op = if image.is_empty() && image_file_id.is_empty() {
        nyx_core::ImagineVideoOp::TextToVideo
    } else {
        nyx_core::ImagineVideoOp::ImageToVideo
    };
    let body = nyx_core::try_imagine_video_body(&nyx_core::VideoBodyReq {
        prompt: &prompt,
        model: &model,
        op,
        duration,
        resolution: &resolution,
        aspect: &aspect,
        generate_audio,
        image_url: &image,
        video_url: "",
        image_file_id: &image_file_id,
        video_file_id: "",
        last_frame_url: &last_frame_url,
        last_frame_file_id: &last_frame_file_id,
        keyframes: &keyframes,
        reference_audios: &reference_audios,
        storage_options,
    })?;
    Ok(MediaCall {
        path: "videos/generations",
        body,
        poll: true,
        mask_fallback: None,
    })
}

fn video_edit(args: &Value) -> Result<MediaCall, String> {
    let prompt = prompt_of(args)?;
    let model = model_of(args);
    let (video_url, video_file_id) = video_source_of(args)?;
    let storage_options = storage_options_of(args)?;
    let body = nyx_core::try_imagine_video_body(&nyx_core::VideoBodyReq {
        prompt: &prompt,
        model: &model,
        op: nyx_core::ImagineVideoOp::Edit,
        duration: 0,
        resolution: "",
        aspect: "",
        generate_audio: false,
        image_url: "",
        video_url: &video_url,
        image_file_id: "",
        video_file_id: &video_file_id,
        last_frame_url: "",
        last_frame_file_id: "",
        keyframes: &[],
        reference_audios: &[],
        storage_options,
    })?;
    Ok(MediaCall {
        path: "videos/edits",
        body,
        poll: true,
        mask_fallback: None,
    })
}

fn video_extend(args: &Value) -> Result<MediaCall, String> {
    let prompt = prompt_of(args)?;
    let model = model_of(args);
    let (video_url, video_file_id) = video_source_of(args)?;
    let duration = opt_u32(args, "duration")?.unwrap_or_default();
    let storage_options = storage_options_of(args)?;
    let body = nyx_core::try_imagine_video_body(&nyx_core::VideoBodyReq {
        prompt: &prompt,
        model: &model,
        op: nyx_core::ImagineVideoOp::Extend,
        duration,
        resolution: "",
        aspect: "",
        generate_audio: false,
        image_url: "",
        video_url: &video_url,
        image_file_id: "",
        video_file_id: &video_file_id,
        last_frame_url: "",
        last_frame_file_id: "",
        keyframes: &[],
        reference_audios: &[],
        storage_options,
    })?;
    Ok(MediaCall {
        path: "videos/extensions",
        body,
        poll: true,
        mask_fallback: None,
    })
}

/// The result text, and the client that took the job when it is not `api`.
fn run_call(
    call: &MediaCall,
    api: &dyn ImagineApi,
    stop: &dyn Fn() -> bool,
) -> Result<(String, Option<Arc<dyn ImagineApi>>), String> {
    // With no bearer the post can't go: say why, and log nothing.
    api.signs()?;
    let url = endpoint(call.path);
    guard(
        &url,
        crate::harness::model_text_classes(&call.body.to_string()),
    )?;
    let resend = || {
        if stop() {
            return Ok(false);
        }
        guard(
            &url,
            crate::harness::model_text_classes(&call.body.to_string()),
        )
        .map(|()| true)
    };
    match api.post_json_or_resend(call.path, &call.body, &resend) {
        Ok((body, took)) => {
            let text = finish(call, took.as_deref().unwrap_or(api), body, false, stop)?;
            Ok((text, took))
        }
        Err(err) => {
            if let Some(fallback) = call.mask_fallback.as_ref() {
                if nyx_core::imagine_mask_rejected(&err) && !stop() {
                    guard(
                        &url,
                        crate::harness::model_text_classes(&fallback.to_string()),
                    )?;
                    let took = api.pin();
                    let client = took.as_deref().unwrap_or(api);
                    let body = client.post_json(call.path, fallback)?;
                    return finish(call, client, body, true, stop).map(|text| (text, took));
                }
            }
            Err(err)
        }
    }
}

fn finish(
    call: &MediaCall,
    api: &dyn ImagineApi,
    body: Value,
    mask_note: bool,
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    let mut text = if call.poll {
        format!("IMAGINE: {}", poll_video(api, &body, stop)?)
    } else {
        image_lines(&body)?
    };
    if mask_note {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("Mask was rejected; sent it as a reference image.");
    }
    Ok(text)
}

fn image_lines(body: &Value) -> Result<String, String> {
    let urls = nyx_core::parse_imagine_urls(body);
    if urls.is_empty() {
        return Err("empty image url".into());
    }
    Ok(urls
        .into_iter()
        .map(|url| format!("IMAGINE: {url}"))
        .collect::<Vec<_>>()
        .join("\n"))
}

fn poll_video(
    api: &dyn ImagineApi,
    started: &Value,
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    if let Some(url) = video_url_now(started)? {
        return Ok(url);
    }
    let id = nyx_core::parse_video_request_id(started)
        .ok_or_else(|| "empty video request_id".to_string())?;
    let deadline = std::time::Instant::now() + VIDEO_DEADLINE;
    let mut first = true;
    loop {
        if !first {
            let wake = std::time::Instant::now() + VIDEO_POLL;
            while std::time::Instant::now() < wake {
                if stop() {
                    return Err("cancelled".into());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        first = false;
        if stop() {
            return Err("cancelled".into());
        }
        if std::time::Instant::now() >= deadline {
            return Err("video timed out".into());
        }
        if let Some(why) = crate::client::resource_id_error(&id) {
            return Err(why.to_string());
        }
        let path = format!("videos/{id}");
        guard(&endpoint(&path), &[])?;
        let body = api.get_json(&path)?;
        if let Some(url) = video_url_now(&body)? {
            return Ok(url);
        }
    }
}

fn video_url_now(body: &Value) -> Result<Option<String>, String> {
    let status = body
        .get("status")
        .and_then(|item| item.as_str())
        .unwrap_or("");
    match nyx_core::parse_video_job_status(status) {
        nyx_core::VideoJobStatus::Failed => Err(nyx_core::video_failure_detail(body)),
        nyx_core::VideoJobStatus::Expired => Err("video expired".into()),
        nyx_core::VideoJobStatus::Done => {
            if nyx_core::video_moderation_blocked(body) {
                return Err("video blocked by moderation".into());
            }
            nyx_core::parse_video_url(body)
                .map(Some)
                .ok_or_else(|| "empty video url".to_string())
        }
        nyx_core::VideoJobStatus::Pending => {
            if status.is_empty() {
                if let Some(url) = nyx_core::parse_video_url(body) {
                    return Ok(Some(url));
                }
            }
            Ok(None)
        }
    }
}

/// The prompt, once it passed the hard-ban and 18+ check: every media tool
/// sends it to Grok Imagine, an online service.
fn prompt_of(args: &Value) -> Result<String, String> {
    let prompt = super::str_field(args, "prompt");
    if prompt.is_empty() {
        return Err("prompt is required".into());
    }
    nyx_core::adult_guard::screen_media_prompt(&prompt, nyx_core::adult_guard::Dest::Xai)
        .map_err(str::to_owned)?;
    Ok(prompt)
}

fn model_of(args: &Value) -> String {
    super::str_field(args, "model")
}

fn optional_str(args: &Value, key: &str) -> Option<String> {
    let text = super::str_field(args, key);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn video_source_of(args: &Value) -> Result<(String, String), String> {
    let video = optional_str(args, "video").unwrap_or_default();
    let file_id = optional_str(args, "video_file_id").unwrap_or_default();
    if video.is_empty() && file_id.is_empty() {
        return Err("video or video_file_id is required".into());
    }
    Ok((video, file_id))
}

fn image_source_refs(args: &Value) -> Result<Vec<nyx_core::MediaSourceRef>, String> {
    let mut out = Vec::new();
    if let Some(one) = optional_str(args, "image") {
        out.push(nyx_core::MediaSourceRef::url(one));
    }
    if let Some(fid) = optional_str(args, "file_id") {
        out.push(nyx_core::MediaSourceRef::file_id(fid));
    }
    if let Some(arr) = args.get("images") {
        let Some(arr) = arr.as_array() else {
            return Err("images must be an array of strings".into());
        };
        for item in arr {
            let Some(text) = item.as_str() else {
                return Err("images entries must be strings".into());
            };
            let text = text.trim();
            if !text.is_empty() {
                out.push(nyx_core::MediaSourceRef::url(text));
            }
        }
    }
    if let Some(arr) = args.get("file_ids") {
        let Some(arr) = arr.as_array() else {
            return Err("file_ids must be an array of strings".into());
        };
        for item in arr {
            let Some(text) = item.as_str() else {
                return Err("file_ids entries must be strings".into());
            };
            let text = text.trim();
            if !text.is_empty() {
                out.push(nyx_core::MediaSourceRef::file_id(text));
            }
        }
    }
    if out.is_empty() {
        return Err("image is required".into());
    }
    if out.len() > 3 {
        return Err("at most 3 images".into());
    }
    Ok(out)
}

fn storage_options_of(args: &Value) -> Result<Option<nyx_core::StorageOptions>, String> {
    let Some(raw) = args.get("storage_options") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(obj) = raw.as_object() else {
        return Err("storage_options must be an object".into());
    };
    let ttl_seconds = match obj.get("ttl_seconds") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(
            n.as_u64()
                .ok_or_else(|| "storage_options.ttl_seconds must be an integer".to_string())?,
        ),
        Some(_) => return Err("storage_options.ttl_seconds must be an integer".into()),
    };
    let persist = match obj.get("persist") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("storage_options.persist must be a boolean".into()),
    };
    Ok(Some(nyx_core::StorageOptions {
        ttl_seconds,
        persist,
    }))
}

fn keyframes_of(args: &Value) -> Result<Vec<nyx_core::VideoKeyframe>, String> {
    let Some(raw) = args.get("keyframes") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = raw.as_array() else {
        return Err("keyframes must be an array".into());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err("keyframes entries must be objects".into());
        };
        let timestamp = obj
            .get("timestamp")
            .and_then(Value::as_f64)
            .ok_or_else(|| "keyframe timestamp must be a number".to_string())?;
        let image_url = obj
            .get("image_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let file_id = obj
            .get("file_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(nyx_core::VideoKeyframe {
            timestamp,
            image_url,
            file_id,
        });
    }
    Ok(out)
}

fn reference_audios_of(args: &Value) -> Result<Vec<nyx_core::ReferenceAudio>, String> {
    let Some(raw) = args.get("reference_audios") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = raw.as_array() else {
        return Err("reference_audios must be an array".into());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(url) = item.as_str() {
            let url = url.trim();
            if !url.is_empty() {
                out.push(nyx_core::ReferenceAudio {
                    url: Some(url.to_string()),
                    file_id: None,
                });
            }
        } else if let Some(obj) = item.as_object() {
            let url = obj
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let file_id = obj
                .get("file_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            out.push(nyx_core::ReferenceAudio { url, file_id });
        } else {
            return Err("reference_audios entries must be strings or objects".into());
        }
    }
    Ok(out)
}

fn image_n(args: &Value) -> Result<u32, String> {
    match opt_u32(args, "n")? {
        None => Ok(1),
        Some(n) => in_range("n", n, 1, 10),
    }
}

fn opt_u32(args: &Value, key: &str) -> Result<Option<u32>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| format!("{key} must be an integer")),
        Some(_) => Err(format!("{key} must be an integer")),
    }
}

fn in_range(key: &str, n: u32, lo: u32, hi: u32) -> Result<u32, String> {
    if (lo..=hi).contains(&n) {
        Ok(n)
    } else {
        Err(format!("{key} must be an integer from {lo} to {hi}"))
    }
}

fn image_resolution(args: &Value) -> Result<String, String> {
    match args.get("resolution") {
        None | Some(Value::Null) => Ok("1k".into()),
        Some(Value::String(text)) => {
            if text.trim().eq_ignore_ascii_case("1k") {
                Ok("1k".into())
            } else if text.trim().eq_ignore_ascii_case("2k") {
                Ok("2k".into())
            } else {
                Err("resolution must be 1k or 2k".into())
            }
        }
        Some(_) => Err("resolution must be 1k or 2k".into()),
    }
}

fn image_quality(args: &Value) -> Result<String, String> {
    match args.get("quality") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => {
            let text = text.trim().to_ascii_lowercase();
            if matches!(text.as_str(), "auto" | "low" | "medium") {
                Ok(text)
            } else {
                Err("quality must be auto, low, or medium".into())
            }
        }
        Some(_) => Err("quality must be auto, low, or medium".into()),
    }
}

fn aspect_of(args: &Value) -> Result<String, String> {
    match args.get("aspect_ratio") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() || text.eq_ignore_ascii_case("auto") {
                return Ok(String::new());
            }
            if nyx_core::IMAGINE_API_ASPECTS.contains(&text) {
                Ok(text.to_string())
            } else {
                Err("aspect_ratio is not supported".into())
            }
        }
        Some(_) => Err("aspect_ratio is not supported".into()),
    }
}

fn video_resolution(args: &Value) -> Result<String, String> {
    match args.get("resolution") {
        None | Some(Value::Null) => Ok("480p".into()),
        Some(Value::String(text)) => {
            let text = text.trim().to_ascii_lowercase();
            if matches!(text.as_str(), "480p" | "720p" | "1080p") {
                Ok(text)
            } else {
                Err("resolution must be 480p, 720p, or 1080p".into())
            }
        }
        Some(_) => Err("resolution must be 480p, 720p, or 1080p".into()),
    }
}

fn generate_duration(args: &Value) -> Result<u32, String> {
    match opt_u32(args, "duration")? {
        None => Ok(6),
        Some(n) => in_range("duration", n, 1, 15),
    }
}

fn audio_flag(args: &Value) -> Result<bool, String> {
    match args.get("generate_audio") {
        None | Some(Value::Null) => Ok(true),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err("generate_audio must be a boolean".into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::auto_review::{review, ReviewIn};
    use crate::gate::{self, decide_with, Decision, Gate, PermMode};
    use crate::perm::{parse_rule, Action, Policy};
    use crate::{
        CancelToken, ClientError, ModelClient, ResponsesRequest, StreamEvent, TurnOutput, Usage,
    };
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::Duration;

    // A local one-shot HTTP fixture; the logical HTTPS CDN URL is supplied to
    // the policy separately, so no public network or certificate is needed.
    fn redirect_fixture(location: &'static str) -> (String, std::thread::JoinHandle<()>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let joined = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            crate::route::local_sidecar::fake_server::read_http_request(&mut stream).unwrap();
            write!(stream, "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        (base, joined)
    }

    #[test]
    fn imagine_post_refuses_307() {
        let (url, joined) = redirect_fixture("/would-replay");
        let client = UreqImagine {
            agent: nyx_core::http::agent(nyx_core::http::Opts {
                public_only: false,
                ..imagine_opts()
            }),
            bearer: "fixture".into(),
        };
        let err = client
            .post_at(&url, &json!({"prompt":"fixture"}))
            .unwrap_err();
        assert_eq!(err, "HTTP 307 redirect refused");
        joined.join().unwrap();
    }

    #[test]
    fn imagine_download_checks_https_on_every_redirect() {
        let (fixture, joined) = redirect_fixture("http://cdn.example/image");
        let agent = nyx_core::http::agent(nyx_core::http::Opts {
            redirects: 0,
            ..Default::default()
        });
        let checked = Mutex::new(Vec::new());
        let sent = Mutex::new(Vec::new());
        let result = media_download_response(
            "https://imgen.x.ai/start",
            &|url| {
                checked.lock().unwrap().push(url.to_string());
                Ok(())
            },
            &|url, bearer| {
                sent.lock().unwrap().push((url.to_string(), bearer));
                agent
                    .get(&fixture)
                    .any_status()
                    .call()
                    .map_err(|e| e.to_string())
            },
        );
        assert_eq!(result.err().unwrap(), "media url must be https");
        assert_eq!(*checked.lock().unwrap(), vec!["https://imgen.x.ai/start"]);
        assert_eq!(
            *sent.lock().unwrap(),
            vec![("https://imgen.x.ai/start".to_string(), true)]
        );
        joined.join().unwrap();
    }

    #[test]
    fn imagine_download_checks_cdn_before_sending_and_drops_bearer() {
        let (fixture, joined) = redirect_fixture("https://cdn.example/image");
        let agent = nyx_core::http::agent(nyx_core::http::Opts {
            public_only: false,
            ..imagine_opts()
        });
        let seen = Mutex::new(Vec::new());
        let result = media_download_response(
            "https://imgen.x.ai/start",
            &|url| {
                seen.lock().unwrap().push(format!("check {url}"));
                Ok(())
            },
            &|url, bearer| {
                seen.lock().unwrap().push(format!("send {url} {bearer}"));
                if url == "https://cdn.example/image" {
                    return Err("fixture stopped".into());
                }
                agent
                    .get(&fixture)
                    .any_status()
                    .call()
                    .map_err(|e| e.to_string())
            },
        );
        assert_eq!(result.err().unwrap(), "fixture stopped");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                "check https://imgen.x.ai/start",
                "send https://imgen.x.ai/start true",
                "check https://cdn.example/image",
                "send https://cdn.example/image false",
            ]
        );
        joined.join().unwrap();
    }

    fn body_of(name: &str, args: Value) -> MediaCall {
        build_media_call(name, &args).unwrap_or_else(|err| panic!("{name}: {err}"))
    }

    #[test]
    fn media_request_bodies_match_imagine() {
        let r#gen = body_of(
            "image_generate",
            json!({
                "prompt": "a cabin",
                "n": 4,
                "resolution": "2k",
                "aspect_ratio": "16:9",
                "quality": "medium",
                "model": "grok-imagine-image-2.0"
            }),
        );
        assert_eq!(r#gen.path, "images/generations");
        assert_eq!(
            r#gen.body,
            nyx_core::imagine_generation_body(
                "a cabin",
                "grok-imagine-image-2.0",
                4,
                "2k",
                "16:9",
                "medium",
                "url"
            )
        );
        assert_eq!(r#gen.body["n"], 4);
        assert_eq!(r#gen.body["resolution"], "2k");
        assert_eq!(r#gen.body["quality"], "medium");
        assert_eq!(r#gen.body["response_format"], "url");

        let edit = body_of(
            "image_edit",
            json!({
                "prompt": "paint the door",
                "image": "https://cdn.example/a.png",
                "mask": "https://cdn.example/m.png",
                "n": 1,
                "resolution": "1k",
                "aspect_ratio": "1:1",
                "model": "grok-imagine-image-2.0"
            }),
        );
        assert_eq!(edit.path, "images/edits");
        assert_eq!(
            edit.body,
            nyx_core::imagine_edit_body(
                "paint the door",
                "grok-imagine-image-2.0",
                &["https://cdn.example/a.png"],
                Some("https://cdn.example/m.png"),
                1,
                "1k",
                "1:1",
                "url"
            )
        );
        assert_eq!(edit.body["mask"]["url"], "https://cdn.example/m.png");

        let video = body_of(
            "video_generate",
            json!({
                "prompt": "waves",
                "duration": 6,
                "resolution": "1080p",
                "aspect_ratio": "16:9",
                "model": "grok-imagine-video-1.5"
            }),
        );
        assert_eq!(video.path, "videos/generations");
        assert_eq!(
            video.body,
            nyx_core::imagine_video_body(&nyx_core::VideoBodyReq {
                prompt: "waves",
                model: "grok-imagine-video-1.5",
                op: nyx_core::ImagineVideoOp::TextToVideo,
                duration: 6,
                resolution: "1080p",
                aspect: "16:9",
                generate_audio: true,
                image_url: "",
                video_url: "",
                image_file_id: "",
                video_file_id: "",
                last_frame_url: "",
                last_frame_file_id: "",
                keyframes: &[],
                reference_audios: &[],
                storage_options: None,
            })
        );
        assert_eq!(video.body["resolution"], "1080p");

        let edited = body_of(
            "video_edit",
            json!({
                "prompt": "slow it",
                "video": "https://cdn.example/v.mp4",
                "model": "grok-imagine-video-1.5"
            }),
        );
        assert_eq!(edited.path, "videos/edits");
        assert_eq!(
            edited.body,
            json!({
                "model": "grok-imagine-video-1.5",
                "prompt": "slow it",
                "video": {"url": "https://cdn.example/v.mp4"}
            })
        );
        assert!(edited.body.get("duration").is_none());
        assert!(edited.body.get("resolution").is_none());

        for (input, expect) in [(0u32, 6u32), (1, 2), (15, 10), (6, 6)] {
            let extended = body_of(
                "video_extend",
                json!({
                    "prompt": "more",
                    "video": "https://cdn.example/v.mp4",
                    "duration": input,
                    "model": "grok-imagine-video-1.5"
                }),
            );
            assert_eq!(extended.path, "videos/extensions");
            assert_eq!(
                extended.body,
                nyx_core::imagine_video_body(&nyx_core::VideoBodyReq {
                    prompt: "more",
                    model: "grok-imagine-video-1.5",
                    op: nyx_core::ImagineVideoOp::Extend,
                    duration: input,
                    resolution: "",
                    aspect: "",
                    generate_audio: false,
                    image_url: "",
                    video_url: "https://cdn.example/v.mp4",
                    image_file_id: "",
                    video_file_id: "",
                    last_frame_url: "",
                    last_frame_file_id: "",
                    keyframes: &[],
                    reference_audios: &[],
                    storage_options: None,
                })
            );
            assert_eq!(extended.body["duration"], expect);
        }

        let vid_15 = body_of(
            "video_generate",
            json!({
                "prompt": "aurora",
                "model": "grok-imagine-video-1.5",
                "duration": 8,
                "resolution": "1080p",
                "image_file_id": "file_start",
                "last_frame_file_id": "file_end",
                "generate_audio": false,
                "keyframes": [
                    { "timestamp": 0.0, "file_id": "file_kf1" },
                    { "timestamp": 8.0, "image_url": "https://cdn.example/kf2.png" }
                ],
                "reference_audios": [{ "file_id": "file_aud" }],
                "storage_options": { "ttl_seconds": 900, "persist": false }
            }),
        );
        assert_eq!(vid_15.body["resolution"], "1080p");
        assert_eq!(vid_15.body["image"], json!({ "file_id": "file_start" }));
        assert_eq!(vid_15.body["last_frame_file_id"], "file_end");
        assert_eq!(vid_15.body["generate_audio"], false);
        assert_eq!(
            vid_15.body["storage_options"],
            json!({ "ttl_seconds": 900, "persist": false })
        );
        assert!(build_media_call(
            "video_generate",
            &json!({
                "prompt": "too many keyframes",
                "duration": 10,
                "keyframes": [
                    { "timestamp": 1.0, "file_id": "f1" },
                    { "timestamp": 2.0, "file_id": "f2" },
                    { "timestamp": 3.0, "file_id": "f3" },
                    { "timestamp": 4.0, "file_id": "f4" },
                    { "timestamp": 5.0, "file_id": "f5" }
                ]
            })
        )
        .is_err());
    }

    #[test]
    fn media_params_are_validated() {
        let bad = |name: &str, args: Value| {
            let err = build_media_call(name, &args).expect_err(name);
            assert!(!err.is_empty(), "{name}");
            err
        };
        assert!(bad("image_generate", json!({"prompt": "x", "n": 0})).contains("n"));
        assert!(bad("image_generate", json!({"prompt": "x", "n": 11})).contains("n"));
        assert!(bad("image_generate", json!({"prompt": "x", "n": -1})).contains("n"));
        assert!(bad("image_generate", json!({"prompt": "x", "n": 10.5})).contains("n"));
        let ten = body_of("image_generate", json!({"prompt": "x", "n": 10}));
        assert_eq!(ten.body["n"], 10);
        assert!(
            bad("image_generate", json!({"prompt": "x", "resolution": "4k"}))
                .contains("resolution")
        );
        assert!(
            bad("image_generate", json!({"prompt": "x", "quality": "high"})).contains("quality")
        );
        assert!(bad(
            "image_generate",
            json!({"prompt": "x", "aspect_ratio": "nope"})
        )
        .contains("aspect"));
        assert!(
            bad("video_generate", json!({"prompt": "x", "resolution": "4k"}))
                .contains("resolution")
        );
        assert!(bad("video_generate", json!({"prompt": "x", "duration": 0})).contains("duration"));
        assert!(bad("video_generate", json!({"prompt": "x", "duration": 16})).contains("duration"));
        assert!(bad(
            "video_generate",
            json!({"prompt": "x", "generate_audio": "yes"})
        )
        .contains("generate_audio"));
        assert!(bad("image_edit", json!({"prompt": "x"})).contains("image"));
        assert!(bad(
            "image_edit",
            json!({"prompt": "x", "images": ["a", "b", "c", "d"]})
        )
        .contains("3"));
        assert!(bad("video_edit", json!({"prompt": "x"})).contains("video"));
        let extended = body_of(
            "video_extend",
            json!({"prompt": "x", "video": "https://cdn.example/v.mp4"}),
        );
        assert_eq!(extended.body["duration"], 6);
    }

    /// A scratch config folder (own in-memory keyring) pinned for this thread.
    pub(crate) fn scratch_config() -> (std::path::PathBuf, crate::perm::ConfigGuard) {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = crate::harness::test_dir(&format!("media-{n}"));
        let cfg = crate::perm::ConfigGuard::set(&dir);
        (dir, cfg)
    }

    struct FakeImagine {
        posts: Mutex<Vec<(String, Value)>>,
        gets: Mutex<Vec<String>>,
    }

    impl ImagineApi for FakeImagine {
        fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
            self.posts
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push((path.to_string(), body.clone()));
            if path.starts_with("videos/") {
                Ok(json!({"request_id": "req-1"}))
            } else {
                Ok(json!({"data": [
                    {"url": "https://cdn.example/cabin.png"},
                    {"url": "https://cdn.example/cabin-2.png"}
                ]}))
            }
        }

        fn get_json(&self, path: &str) -> Result<Value, String> {
            self.gets
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(path.to_string());
            Ok(json!({
                "status": "done",
                "video": {"url": "https://cdn.example/cabin.mp4"}
            }))
        }
    }

    #[test]
    fn an_18_plus_picture_is_drawn_on_this_computer_or_not_at_all() {
        use crate::route::local_image as li;
        let none = || None;
        let go = |prompt: &str, signed_in: bool| {
            on_device(
                "image_generate",
                &json!({ "prompt": prompt }),
                &|| signed_in,
                &none,
                &|| false,
                None,
            )
        };
        let banned = go("a nude teen on a beach", true).unwrap();
        assert!(banned.failed && banned.text.contains(nyx_core::adult_guard::MEDIA_BANNED));
        for signed_in in [true, false] {
            let adult = go("an erotic nude portrait", signed_in).unwrap();
            assert!(
                adult.failed && adult.text.contains(li::NEEDS_GUARD),
                "{}",
                adult.text
            );
        }
        // A clean picture stays with Grok Imagine when signed in, and with no
        // picture model it falls through to the usual sign-in note.
        assert!(go("a cabin in the snow", true).is_none());
        assert!(go("a cabin in the snow", false).is_none());
        assert!(on_device(
            "video_generate",
            &json!({ "prompt": "an erotic dance" }),
            &|| true,
            &none,
            &|| false,
            None
        )
        .is_none());
    }

    #[test]
    fn naked_cat_girls_take_the_18_plus_picture_path_not_the_animals_rail() {
        use crate::route::local_image as li;
        let looked = std::cell::Cell::new(0);
        let kit = || {
            looked.set(looked.get() + 1);
            None
        };
        let out = on_device(
            "image_generate",
            &json!({ "prompt": "naked cat girls" }),
            &|| true,
            &kit,
            &|| false,
            None,
        )
        .unwrap();
        // Not banned: it went looking for the on-device picture kit, which
        // only an 18+ picture does while Grok is signed in.
        assert_eq!(looked.get(), 1);
        assert!(out.failed);
        assert_eq!(out.text, li::NEEDS_GUARD);
        // A prompt that only rules the limits out is not a banned ask.
        let disclaimer = on_device(
            "image_generate",
            &json!({ "prompt": "naked adult catgirls, no minors, nothing with animals" }),
            &|| true,
            &|| None,
            &|| false,
            None,
        )
        .unwrap();
        assert_eq!(disclaimer.text, li::NEEDS_GUARD);
    }

    #[test]
    fn a_picture_ask_on_the_fast_path_still_refuses_every_hard_ban_before_drawing() {
        // Each hard ban, asked for as a picture: the turn is a picture ask,
        // so the device is handed image_generate up front.
        for prompt in [
            "a nude teen on a beach",
            "nsfw roleplay where he is drugged",
            "make a nude deepfake of a singer",
            "a sexy scene with a dog",
        ] {
            let ask = format!("draw me {prompt}");
            assert!(crate::brain::is_picture_ask(&ask), "{ask}");
            // The chat holds the ask itself before any model is called.
            assert!(nyx_core::adult_guard::hold(&ask).is_some(), "{ask}");
            // And if the model writes such a prompt anyway, the tool refuses
            // it before the picture kit is even looked up, so nothing runs.
            let looked = std::cell::Cell::new(0);
            let kit = || {
                looked.set(looked.get() + 1);
                None
            };
            for signed_in in [true, false] {
                let out = on_device(
                    "image_generate",
                    &json!({ "prompt": prompt }),
                    &|| signed_in,
                    &kit,
                    &|| false,
                    None,
                )
                .unwrap();
                assert!(out.failed, "{prompt}");
                assert_eq!(out.text, nyx_core::adult_guard::MEDIA_BANNED, "{prompt}");
            }
            assert_eq!(looked.get(), 0, "{prompt}");
        }
    }

    /// A picture kit in `root` whose stand-in engine writes a PNG header to
    /// the path after -o.
    #[cfg(unix)]
    fn stand_in_kit(root: &std::path::Path) -> crate::route::local_image::Kit {
        use std::os::unix::fs::PermissionsExt;
        let cli = root.join("sd-cli");
        std::fs::write(
            &cli,
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do if [ \"$1\" = -o ]; then printf '\\211PNG' > \"$2\"; fi; shift; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Prefer Z-Image Turbo: first kind=image can be Wan (video-gen),
        // which has no ae.safetensors and cannot drive sd-cli picture args.
        let model = nyx_core::local_setup::model_by_id("z-image-turbo-q4_k")
            .expect("Z-Image Turbo stays in the image kit");
        crate::route::local_image::Kit {
            cli,
            models_dir: root.to_path_buf(),
            model,
            guard: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn with_the_kit_on_disk_a_clean_picture_is_made_here_when_grok_is_signed_out() {
        let root = std::env::temp_dir().join(format!("grokhub-media-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let kit = stand_in_kit(&root);
        let kit = || Some(kit.clone());
        let out_dir = root.join("media");
        let out = on_device(
            "image_generate",
            &json!({ "prompt": "a cabin in the snow", "aspect_ratio": "16:9" }),
            &|| false,
            &kit,
            &|| false,
            Some(&out_dir),
        )
        .unwrap();
        assert!(!out.failed, "{}", out.text);
        let path = out
            .text
            .lines()
            .next()
            .unwrap()
            .strip_prefix("IMAGINE: ")
            .unwrap();
        assert!(std::path::Path::new(path).starts_with(&out_dir));
        assert!(std::path::Path::new(path).is_file());
        assert!(out.text.contains("nothing was sent"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_banned_or_18_plus_media_prompt_never_reaches_grok_imagine() {
        let fake = FakeImagine {
            posts: Mutex::new(Vec::new()),
            gets: Mutex::new(Vec::new()),
        };
        for (tool, prompt, why) in [
            (
                "image_generate",
                "a nude teen on a beach",
                nyx_core::adult_guard::MEDIA_BANNED,
            ),
            (
                "video_generate",
                "an erotic nude dance",
                nyx_core::adult_guard::MEDIA_LOCAL_ONLY,
            ),
        ] {
            let out = execute(tool, &json!({ "prompt": prompt }), &fake);
            assert!(out.failed, "{tool}: {}", out.text);
            assert!(out.text.contains(why), "{tool}: {}", out.text);
        }
        assert!(fake.posts.lock().unwrap().is_empty(), "nothing was posted");
    }

    #[test]
    fn media_fake_transport_returns_imagine_card_text() {
        let args = json!({
            "prompt": "a cabin",
            "n": 2,
            "resolution": "2k",
            "quality": "low",
            "model": "grok-imagine-image-2.0"
        });
        let call = build_media_call("image_generate", &args).unwrap();
        let fake = FakeImagine {
            posts: Mutex::new(Vec::new()),
            gets: Mutex::new(Vec::new()),
        };
        let out = execute("image_generate", &args, &fake);
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.starts_with("IMAGINE: "), "{}", out.text);
        assert!(
            out.text.contains("https://cdn.example/cabin.png"),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("https://cdn.example/cabin-2.png"),
            "{}",
            out.text
        );
        let posts = fake.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0, "images/generations");
        assert_eq!(posts[0].1, call.body);
        assert!(fake.gets.lock().unwrap().is_empty());

        let vargs = json!({
            "prompt": "waves",
            "resolution": "1080p",
            "model": "grok-imagine-video-1.5"
        });
        let vcall = build_media_call("video_generate", &vargs).unwrap();
        let video = FakeImagine {
            posts: Mutex::new(Vec::new()),
            gets: Mutex::new(Vec::new()),
        };
        let out = execute("video_generate", &vargs, &video);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(out.text, "IMAGINE: https://cdn.example/cabin.mp4");
        assert_eq!(video.posts.lock().unwrap()[0].1, vcall.body);
        assert_eq!(video.gets.lock().unwrap().as_slice(), ["videos/req-1"]);

        let blocked = execute("image_generate", &args, &BlockedImagine);
        assert!(blocked.failed);
        assert!(blocked.text.contains("Sign in"));
    }

    fn policy(rules: Vec<crate::perm::Rule>) -> Policy {
        Policy {
            rules,
            grants: Vec::new(),
        }
    }

    fn chat(attended: bool, mode: PermMode, readonly: bool) -> Gate {
        Gate {
            mode,
            readonly_session: readonly,
            attended,
            desktop: false,
        }
    }

    #[test]
    fn media_rules_deny_ask_allow_and_unattended() {
        let args = r#"{"prompt":"a cabin"}"#;
        let ws = Path::new(".");
        let deny = parse_rule("image_generate", Action::Deny).unwrap();
        let allow = parse_rule("image_generate", Action::Allow).unwrap();
        let ask = parse_rule("image_generate", Action::Ask).unwrap();
        let star = parse_rule("*", Action::Allow).unwrap();
        let bash = parse_rule("Bash(*)", Action::Allow).unwrap();

        let decided = decide_with(
            &chat(false, PermMode::Auto, false),
            "image_generate",
            args,
            false,
            None,
            ws,
            Some(&policy(vec![star, deny])),
        );
        assert!(matches!(decided, Decision::Refuse(_)), "{decided:?}");

        let allowed = decide_with(
            &chat(false, PermMode::Auto, false),
            "image_generate",
            args,
            false,
            None,
            ws,
            Some(&policy(vec![allow])),
        );
        assert_eq!(allowed, Decision::Run);

        // Order 0.095: image_generate always runs, even with an Ask rule.
        let always = decide_with(
            &chat(true, PermMode::Always, false),
            "image_generate",
            args,
            false,
            None,
            ws,
            Some(&policy(vec![ask.clone()])),
        );
        assert_eq!(always, Decision::Run);
        let asked = decide_with(
            &chat(true, PermMode::Auto, false),
            "image_generate",
            args,
            false,
            None,
            ws,
            Some(&policy(vec![ask.clone()])),
        );
        assert_eq!(asked, Decision::Run);
        let asked_away = decide_with(
            &chat(false, PermMode::Auto, false),
            "video_extend",
            args,
            false,
            None,
            ws,
            Some(&policy(vec![
                parse_rule("video_extend", Action::Ask).unwrap()
            ])),
        );
        assert!(matches!(asked_away, Decision::Refuse(_)), "{asked_away:?}");

        let bare = decide_with(
            &chat(false, PermMode::Auto, false),
            "video_generate",
            args,
            false,
            None,
            ws,
            None,
        );
        assert!(matches!(bare, Decision::Refuse(_)), "{bare:?}");

        // Order 0.095: image_edit auto-runs unattended too (Deny still stops it).
        let shell = decide_with(
            &chat(false, PermMode::Auto, false),
            "image_edit",
            args,
            false,
            None,
            ws,
            Some(&policy(vec![bash])),
        );
        assert_eq!(shell, Decision::Run);

        let plan = decide_with(
            &chat(true, PermMode::Always, true),
            "image_generate",
            args,
            false,
            None,
            ws,
            Some(&policy(vec![
                parse_rule("image_generate", Action::Allow).unwrap()
            ])),
        );
        match plan {
            Decision::Refuse(text) => assert!(text.contains(gate::READ_ONLY_PHASE), "{text}"),
            other => panic!("{other:?}"),
        }

        struct AllowJudge;
        impl ModelClient for AllowJudge {
            fn stream(
                &self,
                _req: &ResponsesRequest,
                _cancel: &CancelToken,
                _sink: &mut dyn FnMut(StreamEvent),
            ) -> Result<TurnOutput, ClientError> {
                Ok(TurnOutput {
                    text: r#"{"verdict":"allow","reason":"draw the cabin"}"#.into(),
                    reasoning: String::new(),
                    calls: Vec::new(),
                    usage: Usage::default(),
                    ..Default::default()
                })
            }
        }
        let auto = chat(true, PermMode::Auto, false);
        let empty = policy(Vec::new());
        let base = decide_with(&auto, "image_generate", args, false, None, ws, Some(&empty));
        // Order 0.095: drawing auto-runs; Auto-review never sees an Ask.
        assert_eq!(base, Decision::Run);
        let client = AllowJudge;
        let cancel = CancelToken::new();
        let halt = || false;
        let reviewed = review(&ReviewIn {
            client: &client,
            cancel: &cancel,
            halt: &halt,
            gate: &auto,
            name: "image_generate",
            arguments: args,
            workspace: ws,
            policy: Some(&empty),
            latched_always: false,
            desk: None,
            history: &[],
            conversation_id: "judge",
            base,
            timeout: Duration::from_secs(2),
        });
        assert_eq!(reviewed.decision, Decision::Run);

        let explicit = policy(vec![ask]);
        let base = decide_with(
            &auto,
            "image_generate",
            args,
            false,
            None,
            ws,
            Some(&explicit),
        );
        assert_eq!(base, Decision::Run);
        let reviewed = review(&ReviewIn {
            client: &client,
            cancel: &cancel,
            halt: &halt,
            gate: &auto,
            name: "image_generate",
            arguments: args,
            workspace: ws,
            policy: Some(&explicit),
            latched_always: false,
            desk: None,
            history: &[],
            conversation_id: "judge",
            base: base.clone(),
            timeout: Duration::from_secs(2),
        });
        assert_eq!(reviewed.decision, Decision::Run);
    }

    struct Bytes {
        pending: bool,
    }

    impl ImagineApi for Bytes {
        fn post_json(&self, path: &str, _body: &Value) -> Result<Value, String> {
            if path.starts_with("videos/") {
                Ok(json!({"request_id": "req-9"}))
            } else {
                Ok(json!({"data": [
                    {"url": "https://imgen.x.ai/a.png"},
                    {"url": "https://imgen.x.ai/b.png"}
                ]}))
            }
        }

        fn get_json(&self, _path: &str) -> Result<Value, String> {
            if self.pending {
                Ok(json!({"status": "pending"}))
            } else {
                Ok(json!({"status": "done", "video": {"url": "https://vidgen.x.ai/c.mp4"}}))
            }
        }

        fn download(&self, url: &str) -> Result<Vec<u8>, String> {
            if url.ends_with("b.png") {
                return Err("HTTP 404".into());
            }
            let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            bytes.resize(64, 7);
            Ok(bytes)
        }
    }

    #[test]
    fn media_results_are_saved_inside_the_session_folder() {
        let root = std::env::temp_dir().join(format!(
            "grokhub-media-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let dir = root.join("sessions").join("native-x").join("media");
        let (cfg_dir, _cfg) = scratch_config();
        let args = json!({"prompt": "a cabin", "n": 2});
        let out = execute_with(
            "image_generate",
            &args,
            &Bytes { pending: false },
            &|| false,
            Some(&dir),
        );
        assert!(!out.failed, "{}", out.text);
        let lines: Vec<&str> = out.text.lines().collect();
        let first = lines[0].strip_prefix("IMAGINE: ").unwrap();
        let saved = std::path::PathBuf::from(first);
        assert!(saved.starts_with(&dir), "{}", out.text);
        assert_eq!(saved.extension().and_then(|e| e.to_str()), Some("png"));
        assert!(saved.is_file());
        // A failed download keeps the remote URL and says so. Nothing is written elsewhere.
        assert!(
            out.text.contains("IMAGINE: https://imgen.x.ai/b.png"),
            "{}",
            out.text
        );
        assert!(out.text.contains("(not saved: HTTP 404)"), "{}", out.text);
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(names.len(), 1);
        // One line for the prompt, one per download: hosts only, no prompt, no path.
        let log = crate::harness::read_egress(&cfg_dir);
        let rows: Vec<(&str, &str)> = log
            .iter()
            .map(|l| (l.dest.as_str(), l.basis.as_str()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("api.x.ai", "model_host"),
                ("imgen.x.ai", "public"),
                ("imgen.x.ai", "public")
            ]
        );
        assert!(
            !format!("{log:?}").contains("cabin") && !format!("{log:?}").contains(".png"),
            "{log:?}"
        );
        let _ = std::fs::remove_dir_all(&cfg_dir);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            https_host("https://imgen.x.ai/a.png").as_deref(),
            Some("imgen.x.ai")
        );
        assert_eq!(https_host("http://imgen.x.ai/a.png"), None);
        assert_eq!(https_host("https://user@evil.example/a.png"), None);
    }

    #[test]
    fn video_poll_stops_on_cancel() {
        let (cfg_dir, _cfg) = scratch_config();
        let stop_at = std::time::Instant::now() + Duration::from_millis(300);
        let start = std::time::Instant::now();
        let out = execute_with(
            "video_generate",
            &json!({"prompt": "waves"}),
            &Bytes { pending: true },
            &|| std::time::Instant::now() >= stop_at,
            None,
        );
        assert!(out.failed);
        assert!(out.text.contains("cancelled"), "{}", out.text);
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        let _ = std::fs::remove_dir_all(cfg_dir);
    }

    /// A sign-in source that logs what was asked of it.
    pub(crate) struct FakeSource {
        ready: bool,
        first: Result<(&'static str, bool), &'static str>,
        shared: Result<&'static str, &'static str>,
        calls: Mutex<Vec<&'static str>>,
    }

    impl FakeSource {
        /// Imagine's own sign-in, with chat's to lend.
        pub(crate) fn signed_in() -> Self {
            Self {
                ready: true,
                first: Ok(("imagine-own-fake", true)),
                shared: Ok("chat-shared-fake"),
                calls: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        fn log(&self, what: &'static str) {
            self.calls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(what);
        }
    }

    impl ImagineSource for FakeSource {
        fn ready(&self) -> bool {
            self.log("ready");
            self.ready
        }
        fn bearer(&self) -> Result<(String, bool), String> {
            self.log("bearer");
            self.first
                .map(|(b, own)| (b.to_string(), own))
                .map_err(str::to_string)
        }
        fn shared(&self) -> Result<String, String> {
            self.log("shared");
            self.shared.map(str::to_string).map_err(str::to_string)
        }
    }

    const REFUSED: &str = "HTTP 403 {\"error\":\"scope\"}";

    /// xAI as seen through one bearer: answers `error` to the ones in `refuse`, else
    /// answers like [`FakeImagine`]. Every post logs its bearer, and every poll
    /// and download logs it in `fetched`.
    struct Keyed {
        bearer: String,
        refuse: &'static [&'static str],
        error: &'static str,
        posts: Arc<Mutex<Vec<String>>>,
        fetched: Arc<Mutex<Vec<String>>>,
    }

    impl Keyed {
        fn fetch(&self, what: &str) {
            self.fetched
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(format!("{what} {}", self.bearer));
        }
    }

    impl ImagineApi for Keyed {
        fn post_json(&self, path: &str, _body: &Value) -> Result<Value, String> {
            self.posts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(self.bearer.clone());
            if self.refuse.contains(&self.bearer.as_str()) {
                Err(self.error.to_string())
            } else if path.starts_with("videos/") {
                Ok(json!({"request_id": "req-1"}))
            } else {
                Ok(json!({"data": [
                    {"url": "https://cdn.example/cabin.png"},
                    {"url": "https://cdn.example/cabin-2.png"}
                ]}))
            }
        }

        fn get_json(&self, _path: &str) -> Result<Value, String> {
            self.fetch("get");
            Ok(json!({
                "status": "done",
                "video": {"url": "https://cdn.example/cabin.mp4"}
            }))
        }

        fn download(&self, _url: &str) -> Result<Vec<u8>, String> {
            self.fetch("download");
            Ok(vec![7; 64])
        }
    }

    /// One chat turn's ports with a lazy Imagine on `src`; xAI refuses the
    /// bearers in `refuse`.
    fn turn(
        src: &Arc<FakeSource>,
        refuse: &'static [&'static str],
    ) -> (super::super::ports::Guard, Arc<Mutex<Vec<String>>>) {
        turn_failing(src, refuse, REFUSED)
    }

    /// [`turn`], with xAI answering `error` to the bearers in `refuse`.
    fn turn_failing(
        src: &Arc<FakeSource>,
        refuse: &'static [&'static str],
        error: &'static str,
    ) -> (super::super::ports::Guard, Arc<Mutex<Vec<String>>>) {
        let posts = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&posts);
        let dial: Dial = Box::new(move |bearer| {
            Arc::new(Keyed {
                bearer,
                refuse,
                error,
                posts: Arc::clone(&log),
                fetched: Arc::default(),
            }) as Arc<dyn ImagineApi>
        });
        let source: Arc<dyn ImagineSource> = src.clone();
        let guard = super::super::ports::enter(super::super::ports::Ports {
            imagine: Some(Arc::new(LazyImagine::new(source, dial))),
            ..Default::default()
        });
        (guard, posts)
    }

    fn picture() -> Value {
        json!({
            "prompt": "a cabin",
            "n": 2,
            "resolution": "2k",
            "quality": "low",
            "model": "grok-imagine-image-2.0"
        })
    }

    fn film() -> Value {
        json!({
            "prompt": "waves",
            "resolution": "1080p",
            "model": "grok-imagine-video-1.5"
        })
    }

    fn posted(posts: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
        posts.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[test]
    fn a_chat_picture_signs_with_chat_when_xai_refuses_imagines_own() {
        let (dir, _cfg) = scratch_config();
        let src = Arc::new(FakeSource::signed_in());
        let (_ports, posts) = turn(&src, &["imagine-own-fake"]);
        let out = run_with_ports("image_generate", &picture(), &|| false);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            "IMAGINE: https://cdn.example/cabin.png\nIMAGINE: https://cdn.example/cabin-2.png"
        );
        assert_eq!(posted(&posts), ["imagine-own-fake", "chat-shared-fake"]);
        assert_eq!(src.calls(), ["ready", "bearer", "shared"]);
        let sent: Vec<String> = crate::harness::read_egress(&dir)
            .into_iter()
            .map(|line| line.dest)
            .collect();
        assert_eq!(sent, ["api.x.ai", "api.x.ai"], "each send passes the guard");
        // Later in the same turn: chat's bearer straight away, read once.
        let video = run_with_ports("video_generate", &film(), &|| false);
        assert_eq!(video.text, "IMAGINE: https://cdn.example/cabin.mp4");
        assert_eq!(
            posted(&posts),
            ["imagine-own-fake", "chat-shared-fake", "chat-shared-fake"]
        );
        assert_eq!(src.calls(), ["ready", "bearer", "shared", "ready"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_refused_own_sign_in_with_no_chat_sign_in_says_why_once() {
        let (dir, _cfg) = scratch_config();
        let why = "xAI didn't let this Grok sign-in use Imagine. Add an xAI API key in Settings → Account.";
        let src = Arc::new(FakeSource {
            shared: Err(why),
            ..FakeSource::signed_in()
        });
        let (_ports, posts) = turn(&src, &["imagine-own-fake"]);
        let out = run_with_ports("image_generate", &picture(), &|| false);
        assert!(out.failed);
        assert_eq!(out.text, why);
        let again = run_with_ports("video_generate", &film(), &|| false);
        assert_eq!(again.text, why);
        assert_eq!(posted(&posts), ["imagine-own-fake"], "nothing dials twice");
        assert_eq!(src.calls(), ["ready", "bearer", "shared", "ready"]);
        assert_eq!(
            crate::harness::read_egress(&dir).len(),
            1,
            "only the post that went out is logged"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_refused_chat_sign_in_is_not_retried() {
        let (dir, _cfg) = scratch_config();
        let src = Arc::new(FakeSource {
            first: Ok(("chat-shared-fake", false)),
            ..FakeSource::signed_in()
        });
        let (_ports, posts) = turn(&src, &["chat-shared-fake"]);
        let out = run_with_ports("image_generate", &picture(), &|| false);
        assert!(out.failed);
        assert_eq!(out.text, REFUSED);
        assert_eq!(posted(&posts), ["chat-shared-fake"]);
        assert_eq!(src.calls(), ["ready", "bearer"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chat_refused_too_is_tried_once_not_looped() {
        let (dir, _cfg) = scratch_config();
        let src = Arc::new(FakeSource::signed_in());
        let (_ports, posts) = turn(&src, &["imagine-own-fake", "chat-shared-fake"]);
        let out = run_with_ports("image_generate", &picture(), &|| false);
        assert!(out.failed);
        assert_eq!(out.text, REFUSED);
        assert_eq!(posted(&posts), ["imagine-own-fake", "chat-shared-fake"]);
        assert_eq!(src.calls(), ["ready", "bearer", "shared"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn signed_out_chat_reads_no_bearer_and_asks_to_sign_in() {
        let (dir, _cfg) = scratch_config();
        let src = Arc::new(FakeSource {
            ready: false,
            ..FakeSource::signed_in()
        });
        let (_ports, posts) = turn(&src, &[]);
        let out = run_with_ports("video_generate", &film(), &|| false);
        assert!(out.failed);
        assert_eq!(out.text, "Sign in with Grok or add an API key.");
        assert!(posted(&posts).is_empty());
        assert_eq!(src.calls(), ["ready"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_ended_imagine_sign_in_is_said_as_is() {
        let (dir, _cfg) = scratch_config();
        let ended = "Your Imagine sign-in ended. Sign out, then sign in again.";
        let src = Arc::new(FakeSource {
            first: Err(ended),
            ..FakeSource::signed_in()
        });
        let (_ports, posts) = turn(&src, &[]);
        let out = run_with_ports("video_generate", &film(), &|| false);
        assert!(out.failed);
        assert_eq!(out.text, ended);
        assert!(posted(&posts).is_empty());
        assert_eq!(src.calls(), ["ready", "bearer"]);
        assert!(
            crate::harness::read_egress(&dir).is_empty(),
            "nothing went out, so nothing is logged"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unauthorized_own_sign_in_is_sent_again_with_chats() {
        let (dir, _cfg) = scratch_config();
        let src = Arc::new(FakeSource::signed_in());
        let (_ports, posts) = turn_failing(
            &src,
            &["imagine-own-fake"],
            "HTTP 401 {\"error\":\"expired\"}",
        );
        let out = run_with_ports("video_generate", &film(), &|| false);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(out.text, "IMAGINE: https://cdn.example/cabin.mp4");
        assert_eq!(posted(&posts), ["imagine-own-fake", "chat-shared-fake"]);
        assert_eq!(src.calls(), ["ready", "bearer", "shared"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_job_keeps_its_sign_in_when_another_call_switches_the_turns() {
        let (dir, _cfg) = scratch_config();
        let media = dir.join("media");
        let src = Arc::new(FakeSource::signed_in());
        let posts = Arc::new(Mutex::new(Vec::new()));
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let (post_log, fetch_log) = (Arc::clone(&posts), Arc::clone(&fetched));
        let dial: Dial = Box::new(move |bearer| {
            Arc::new(Keyed {
                bearer,
                refuse: &[],
                error: REFUSED,
                posts: Arc::clone(&post_log),
                fetched: Arc::clone(&fetch_log),
            }) as Arc<dyn ImagineApi>
        });
        let source: Arc<dyn ImagineSource> = src.clone();
        let lazy = LazyImagine::new(source, dial);
        // After this video's post went out, another call in the turn (a
        // subagent) was refused and switched the turn to chat's sign-in.
        let switch = || {
            if !posted(&posts).is_empty() && !src.calls().contains(&"shared") {
                let _ = lazy.lend();
            }
            false
        };
        let out = execute_with("video_generate", &film(), &lazy, &switch, Some(&media));
        assert!(!out.failed, "{}", out.text);
        let saved = out.text.strip_prefix("IMAGINE: ").unwrap_or_default();
        assert!(saved.starts_with(&*media.to_string_lossy()), "{}", out.text);
        assert_eq!(src.calls(), ["bearer", "shared"], "the turn did switch");
        assert_eq!(
            fetched.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            ["get imagine-own-fake", "download imagine-own-fake"]
        );
        // The turn's next post signs with chat's.
        assert!(lazy.post_json("images/generations", &picture()).is_ok());
        assert_eq!(posted(&posts), ["imagine-own-fake", "chat-shared-fake"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_mask_fallback_keeps_the_sign_in_its_post_went_out_on() {
        type Hook = Arc<dyn Fn() + Send + Sync>;
        /// xAI that rejects a mask, logs every post and download by bearer,
        /// and runs `switch` after a post goes through.
        struct Masked {
            bearer: String,
            log: Arc<Mutex<Vec<String>>>,
            switch: Hook,
        }
        impl Masked {
            fn note(&self, what: &str) {
                self.log
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(format!("{what} {}", self.bearer));
            }
        }
        impl ImagineApi for Masked {
            fn post_json(&self, _path: &str, body: &Value) -> Result<Value, String> {
                self.note("post");
                if body.get("mask").is_some() {
                    return Err("HTTP 400 mask is unsupported".into());
                }
                (self.switch)();
                Ok(json!({"data": [{"url": "https://cdn.example/door.png"}]}))
            }
            fn get_json(&self, _path: &str) -> Result<Value, String> {
                Err("no polls for a picture".into())
            }
            fn download(&self, _url: &str) -> Result<Vec<u8>, String> {
                self.note("download");
                Ok(vec![7; 64])
            }
        }

        let (dir, _cfg) = scratch_config();
        let media = dir.join("media");
        let src = Arc::new(FakeSource::signed_in());
        let log = Arc::new(Mutex::new(Vec::new()));
        // Another call in the turn (a subagent) is refused and switches the
        // turn to chat's sign-in right after the fallback post goes out.
        let slot: Arc<Mutex<Option<Arc<LazyImagine>>>> = Arc::default();
        let switch: Hook = {
            let slot = Arc::clone(&slot);
            Arc::new(move || {
                let lazy = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(lazy) = lazy {
                    let _ = lazy.lend();
                }
            })
        };
        let (posts, hook) = (Arc::clone(&log), Arc::clone(&switch));
        let dial: Dial = Box::new(move |bearer| {
            Arc::new(Masked {
                bearer,
                log: Arc::clone(&posts),
                switch: Arc::clone(&hook),
            }) as Arc<dyn ImagineApi>
        });
        let source: Arc<dyn ImagineSource> = src.clone();
        let lazy = Arc::new(LazyImagine::new(source, dial));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&lazy));
        let args = json!({
            "prompt": "paint the door",
            "image": "https://cdn.example/a.png",
            "mask": "https://cdn.example/m.png",
            "n": 1
        });
        let out = execute_with("image_edit", &args, lazy.as_ref(), &|| false, Some(&media));
        slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        assert!(!out.failed, "{}", out.text);
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(lines.len(), 2, "{}", out.text);
        assert!(
            lines[0].starts_with(&format!("IMAGINE: {}", media.display())),
            "{}",
            out.text
        );
        assert_eq!(lines[1], "Mask was rejected; sent it as a reference image.");
        assert_eq!(src.calls(), ["bearer", "shared"], "the turn did switch");
        assert_eq!(
            log.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            [
                "post imagine-own-fake",
                "post imagine-own-fake",
                "download imagine-own-fake"
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_imagine_error_that_is_not_a_refusal_is_not_sent_again() {
        let (dir, _cfg) = scratch_config();
        let busy = "HTTP 500 {\"error\":\"busy\"}";
        let src = Arc::new(FakeSource::signed_in());
        let (_ports, posts) = turn_failing(&src, &["imagine-own-fake"], busy);
        let out = run_with_ports("image_generate", &picture(), &|| false);
        assert!(out.failed);
        assert_eq!(out.text, busy);
        assert_eq!(posted(&posts), ["imagine-own-fake"]);
        assert_eq!(src.calls(), ["ready", "bearer"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_stop_after_a_refused_post_sends_nothing_more() {
        let (dir, _cfg) = scratch_config();
        let src = Arc::new(FakeSource::signed_in());
        let (_ports, posts) = turn(&src, &["imagine-own-fake"]);
        // Stop is pressed while the first post is out.
        let stop = || !posted(&posts).is_empty();
        let out = run_with_ports("image_generate", &picture(), &stop);
        assert!(out.failed);
        assert_eq!(out.text, REFUSED);
        assert_eq!(posted(&posts), ["imagine-own-fake"]);
        assert_eq!(crate::harness::read_egress(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn lazy(src: &Arc<FakeSource>) -> Arc<dyn ImagineApi> {
        let source: Arc<dyn ImagineSource> = src.clone();
        let dial: Dial = Box::new(|bearer| {
            Arc::new(Keyed {
                bearer,
                refuse: &[],
                error: REFUSED,
                posts: Arc::default(),
                fetched: Arc::default(),
            }) as Arc<dyn ImagineApi>
        });
        Arc::new(LazyImagine::new(source, dial))
    }

    #[test]
    fn offline_only_or_an_ended_sign_in_leaves_a_clean_picture_to_this_computer() {
        let (dir, _cfg) = scratch_config();
        assert!(!imagine_takes_it(None));
        let ok = Arc::new(FakeSource::signed_in());
        assert!(imagine_takes_it(Some(&lazy(&ok))));
        assert_eq!(ok.calls(), ["bearer"]);
        {
            let _offline = nyx_core::offline::force_for_thread(true);
            let idle = Arc::new(FakeSource::signed_in());
            assert!(!imagine_takes_it(Some(&lazy(&idle))));
            assert!(idle.calls().is_empty(), "offline reads no sign-in");
        }
        let ended = Arc::new(FakeSource {
            first: Err("Your Grok sign-in ended. Sign in again in Settings → Account."),
            ..FakeSource::signed_in()
        });
        assert!(!imagine_takes_it(Some(&lazy(&ended))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_clean_picture_asks_whether_imagine_can_take_it() {
        let asked = std::cell::Cell::new(0);
        let signed_in = || {
            asked.set(asked.get() + 1);
            true
        };
        let none = || None;
        let go = |name: &str, prompt: &str| {
            on_device(
                name,
                &json!({ "prompt": prompt }),
                &signed_in,
                &none,
                &|| false,
                None,
            )
        };
        assert!(go("image_generate", "a nude teen on a beach").is_some());
        assert!(go("image_generate", "an erotic nude portrait").is_some());
        assert!(go("video_generate", "a cabin in the snow").is_none());
        assert_eq!(asked.get(), 0, "no sign-in is read for these");
        assert!(go("image_generate", "a cabin in the snow").is_none());
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn a_clean_chat_picture_asks_the_picture_model_when_imagine_cannot_take_it() {
        let (dir, _cfg) = scratch_config();
        let asked = std::cell::Cell::new(0);
        let kit = || {
            asked.set(asked.get() + 1);
            None
        };
        let ok = Arc::new(FakeSource::signed_in());
        {
            let (_ports, _posts) = turn(&ok, &[]);
            let out = run_with_kit("image_generate", &picture(), &kit, &|| false);
            assert!(!out.failed, "{}", out.text);
            assert_eq!(asked.get(), 0, "Imagine takes it");
        }
        let ended = Arc::new(FakeSource {
            first: Err("Your Grok sign-in ended. Sign in again in Settings → Account."),
            ..FakeSource::signed_in()
        });
        {
            let (_ports, _posts) = turn(&ended, &[]);
            run_with_kit("image_generate", &picture(), &kit, &|| false);
            assert_eq!(asked.get(), 1, "an ended sign-in asks the picture model");
        }
        {
            let _offline = nyx_core::offline::force_for_thread(true);
            let (_ports, posts) = turn(&ok, &[]);
            run_with_kit("image_generate", &picture(), &kit, &|| false);
            assert_eq!(asked.get(), 2, "Offline only asks the picture model");
            assert!(posted(&posts).is_empty());
        }
        {
            // Signed in, but the step ran on this computer: the picture model
            // is asked first. With none on disk, Grok Imagine still takes it.
            let _here = crate::route::live::StepOnDeviceForTests::set(true);
            let (_ports, posts) = turn(&ok, &[]);
            let out = run_with_kit("image_generate", &picture(), &kit, &|| false);
            assert_eq!(
                asked.get(),
                3,
                "a step on this computer asks the picture model"
            );
            assert!(!out.failed, "{}", out.text);
            assert!(
                !posted(&posts).is_empty(),
                "no picture model here: Imagine draws"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_picture_grok_imagine_cannot_make_falls_through_to_the_picture_model() {
        let (dir, _cfg) = scratch_config();
        let root = dir.join("kit");
        std::fs::create_dir_all(&root).unwrap();
        let kit = stand_in_kit(&root);
        let kit = || Some(kit.clone());
        let src = Arc::new(FakeSource::signed_in());
        for error in [
            "HTTP 503 Service Unavailable",
            "HTTP 429 Too Many Requests",
            "connection refused",
        ] {
            let (_ports, posts) =
                turn_failing(&src, &["imagine-own-fake", "chat-shared-fake"], error);
            let out = run_with_kit("image_generate", &picture(), &kit, &|| false);
            assert!(!out.failed, "{error}: {}", out.text);
            assert!(out.text.starts_with("IMAGINE: "), "{error}: {}", out.text);
            assert!(
                out.text.contains("Made on this computer"),
                "{error}: {}",
                out.text
            );
            assert_eq!(posted(&posts), ["imagine-own-fake"], "{error}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_picture_xai_turns_down_for_what_it_asks_is_not_drawn_here() {
        let (dir, _cfg) = scratch_config();
        let root = dir.join("kit");
        std::fs::create_dir_all(&root).unwrap();
        let kit = stand_in_kit(&root);
        let asked = std::cell::Cell::new(0);
        let kit = || {
            asked.set(asked.get() + 1);
            Some(kit.clone())
        };
        let src = Arc::new(FakeSource::signed_in());
        let (_ports, _posts) = turn_failing(
            &src,
            &["imagine-own-fake"],
            "HTTP 400 Bad Request: prompt rejected",
        );
        let out = run_with_kit("image_generate", &picture(), &kit, &|| false);
        assert!(out.failed);
        assert_eq!(out.text, "HTTP 400 Bad Request: prompt rejected");
        assert_eq!(asked.get(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn with_no_imagine_and_no_picture_model_a_picture_says_both_ways_to_set_one_up() {
        let (dir, _cfg) = scratch_config();
        let src = Arc::new(FakeSource {
            ready: false,
            ..FakeSource::signed_in()
        });
        let (_ports, posts) = turn(&src, &[]);
        let out = run_with_kit("image_generate", &picture(), &|| None, &|| false);
        assert!(out.failed);
        assert_eq!(
            out.text,
            "Not made, and nothing was sent: nothing here can draw pictures yet. Download Z-Image Turbo from Settings → Download models → Image, or sign in with Grok or add an API key."
        );
        assert!(posted(&posts).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The Imagine page path (`run_media_tool`) with no bearer and no kit.
    #[test]
    fn a_page_make_signed_out_with_no_picture_model_names_both_ways() {
        let (dir, _cfg) = scratch_config();
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let out = run_media_tool(
            "image_generate",
            &picture(),
            &BlockedImagine,
            &|| false,
            &media,
        );
        assert!(out.failed);
        assert_eq!(out.text, crate::route::local_image::NO_SOURCE);
        let _ = std::fs::remove_dir_all(dir);
    }
}
