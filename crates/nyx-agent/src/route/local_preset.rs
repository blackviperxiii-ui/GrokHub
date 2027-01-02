//! `llama-server` router-mode preset generation (`--models-preset` +
//! `--models-max`), the `--mmproj` projector a picture launch carries, and local
//! embedding GGUF discovery (Card 955 / Card 917.6 follow-on).
//!
//! Router mode lets a single loopback `llama-server` supervise multiple models
//! (e.g. a chat/vision model paired with its draft model plus a dedicated
//! embedding model) without restarting the server on every swap, while
//! preserving Nyx Agent's strict draft pairing (`local_spec.rs`), VRAM/RAM
//! residency ledger (`local_resident.rs`), and thermal/gaming governor.

use std::path::{Path, PathBuf};

use super::local_autoconfig::{self as autoconfig, FreeNow, LaunchArgs};
use super::local_flags::CACHE_RAM_MIN_MB;
use super::local_resident::{fit_slices, Kind, Mem, Slice};
use nyx_core::gguf::{self, GgufMeta};

/// Refuse simultaneous residency until the combined budget is proven.
pub const DEFAULT_MODELS_MAX: u32 = 1;
/// A chat and CPU-only embedding model may coexist with enough RAM.
const COLOAD_MODELS_MAX: u32 = 2;

/// Canonical section ID for the primary chat (and optional vision) slot.
pub const SLOT_CHAT: &str = "chat";
/// Canonical section ID for the managed local embeddings slot.
pub const SLOT_EMBED: &str = "embed";
/// The small model that takes micro-tasks beside the chat model.
pub const SLOT_SMALL: &str = "small";

/// One model entry inside a `llama-server --models-preset` INI file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetModel {
    pub id: String,
    pub model: PathBuf,
    pub mmproj: Option<PathBuf>,
    pub draft_model: Option<PathBuf>,
    pub draft_max: Option<u32>,
    pub draft_min: Option<u32>,
    pub n_gpu_layers: Option<u32>,
    pub ctx_size: Option<u32>,
    pub embeddings: bool,
    pub extra: Vec<(String, String)>,
}

/// Multi-model preset for `llama-server --models-preset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterPreset {
    pub models_max: u32,
    pub models: Vec<PresetModel>,
    /// The embeddings model's room beside the chat model, or why it has
    /// none ([`RouterPreset::configure_coload`]).
    embed_room: Result<Slice, String>,
    small_room: Option<Slice>,
}

/// The preset's embeddings model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedSlot {
    /// Its section in the preset, which a request names.
    pub id: String,
    /// The memory to hold for it while the server runs, or why it may not
    /// load beside the chat model.
    pub room: Result<Slice, String>,
}

/// The embeddings model has no slice until the preset is sized.
const EMBED_UNSIZED: &str = "the embeddings model hasn't been sized beside the chat model";
/// The engine can't pin the embeddings model to RAM, or bound the chat model.
const EMBED_ENGINE: &str =
    "this local engine can't keep an embeddings model in its own memory beside the chat model";
/// The chat launch loads parts with no fixed size to budget around.
const EMBED_CHAT_OPEN: &str =
    "the chat model's launch has no fixed memory size, so nothing can load beside it";
/// A header the size is read from is missing or damaged.
const EMBED_HEADER: &str = "the size of the chat or embeddings model couldn't be read";

/// These constrained plans require arguments not represented in the router
/// INI contract. Keep the full single-model launch instead of dropping them.
pub(super) fn can_preserve_placement(l: &LaunchArgs) -> bool {
    l.tensor_split.is_none() && l.ple.is_none() && !l.rocm_table
}

impl RouterPreset {
    /// Build a router preset from a planned chat model, its optional
    /// auto-configured [`LaunchArgs`] (preserving draft pairing, `ngl`, and
    /// `ctx`), the vision projector the launch carries (`--mmproj`, only for
    /// a picture turn), and an optional local embedding GGUF in `models_dir`.
    pub fn from_sidecar_plan(
        chat_model: &Path,
        launch: Option<&LaunchArgs>,
        models_dir: Option<&Path>,
    ) -> Self {
        // The projector a picture turn planned and counted, never one found
        // in the folder.
        let mmproj = launch.and_then(|l| Some(l.projector.as_ref()?.file.clone()));
        let (draft_model, draft_max, draft_min, n_gpu_layers, ctx_size) = match launch {
            Some(l) => {
                let (dm, dmax) = match l.draft.as_deref() {
                    Some(d) => {
                        let max = match d.kind {
                            nyx_core::local_draft::DraftKind::Simple => {
                                Some(nyx_core::local_draft::DRAFT_MAX)
                            }
                            nyx_core::local_draft::DraftKind::Mtp if d.model.is_some() => {
                                Some(nyx_core::local_draft::MTP_FILE_DRAFT_MAX)
                            }
                            _ => None,
                        };
                        (d.model.clone(), max)
                    }
                    None => (None, None),
                };
                let ngl = if l.cpu_only {
                    Some(0)
                } else if l.fit {
                    None // Let a dynamic-fit child fit; it cannot co-load.
                } else {
                    Some(l.ngl)
                };
                // The manual setting is already a cap in auto-config. Keep
                // the memory-sized context, not the original requested size.
                let ctx = l.ctx.max(4_096);
                (dm, dmax, None, ngl, Some(ctx))
            }
            None => {
                let ctx = (super::local_perf::effective_ctx() as u32).max(4_096);
                (None, None, None, None, Some(ctx))
            }
        };

        let mut extra = Vec::new();
        if let Some(row) = super::local_autoconfig::catalog_model_for(chat_model)
            && let Some(file) = row.template_file
            && let Ok(path) = nyx_core::local_setup::resolve_vetted_template(
                file,
                row.template_sha256,
                &nyx_core::paths::config_dir(),
            )
        {
            extra.push(("chat-template-file".to_string(), path.display().to_string()));
        }

        let mut models = vec![PresetModel {
            id: SLOT_CHAT.into(),
            model: chat_model.to_path_buf(),
            mmproj,
            draft_model,
            draft_max,
            draft_min,
            n_gpu_layers,
            ctx_size,
            embeddings: false,
            extra,
        }];

        if let Some(dir) = models_dir
            && let Some(embed_path) = discover_embedding_model(dir)
            && embed_path != chat_model
        {
            models.push(PresetModel {
                id: SLOT_EMBED.into(),
                model: embed_path,
                mmproj: None,
                draft_model: None,
                draft_max: None,
                draft_min: None,
                n_gpu_layers: Some(0),
                ctx_size: Some(2048),
                embeddings: true,
                extra: Vec::new(),
            });
        }

        Self {
            models_max: DEFAULT_MODELS_MAX,
            models,
            embed_room: Err(EMBED_UNSIZED.into()),
            small_room: None,
        }
    }

    /// Add a small model on the GPU beside the chat model, which must then
    /// stay loaded with it. Run after [`Self::configure_coload`].
    pub(crate) fn add_small(
        &mut self,
        model: &Path,
        template: Option<PathBuf>,
        (ctx, layers): (u32, u32),
        room: Slice,
        launch: &LaunchArgs,
        help: &str,
    ) {
        let options = super::local_flags::parse_options(help);
        let has = |flag: &str| options.contains(flag);
        if let Some(chat) = self.models.iter_mut().find(|m| m.id == SLOT_CHAT) {
            let cache = chat.extra.iter().find(|(k, _)| k == "cache-ram").cloned();
            chat_launch_flags(chat, launch, help);
            if let Some((k, v)) = cache {
                put_extra(chat, &k, &v);
            }
            if has("--cache-prompt") {
                put_extra(chat, "cache-prompt", "true");
            }
            if has("--cache-reuse") && launch.run.slots.cache_reuse.is_none() {
                put_extra(
                    chat,
                    "cache-reuse",
                    &super::local_flags::CACHE_REUSE.to_string(),
                );
            }
        }
        let mut small = PresetModel {
            id: SLOT_SMALL.into(),
            model: model.to_path_buf(),
            mmproj: None,
            draft_model: None,
            draft_max: None,
            draft_min: None,
            n_gpu_layers: Some(layers),
            ctx_size: Some(ctx),
            embeddings: false,
            extra: vec![
                ("fit".into(), "off".into()),
                ("parallel".into(), "1".into()),
            ],
        };
        if let Some(path) = template {
            put_extra(
                &mut small,
                "chat-template-file",
                &path.display().to_string(),
            );
        }
        if let Some(device) = launch.device.as_deref().filter(|_| has("--device")) {
            put_extra(&mut small, "device", device);
        }
        if has("--cache-ram") {
            put_extra(&mut small, "cache-ram", "0");
        }
        if has("--flash-attn") && launch.flash_attn {
            put_extra(&mut small, "flash-attn", "on");
        }
        if let Some(family) = super::local_flags::family_profile(model) {
            let flags = super::local_flags::family_flags(&family, &options, ctx, false, false);
            put_family(&mut small, &flags, help);
        }
        self.models.push(small);
        self.small_room = Some(room);
        let embed = u32::from(self.embed_room.is_ok());
        self.models_max = 2 + embed;
    }

    pub(crate) fn small_slot(&self) -> Option<Slice> {
        self.small_room
    }

    /// Pin the secondary model to CPU memory and admit simultaneous
    /// residency only if both complete memory plans fit at this moment.
    /// Without that proof, --models-max 1 lets either model run, never both,
    /// and [`Self::embed_slot`] says why.
    pub fn configure_coload(&mut self, launch: Option<&LaunchArgs>, now: FreeNow, help: &str) {
        self.embed_room = self.plan_coload(launch, now, help);
        self.models_max = if self.embed_room.is_ok() {
            COLOAD_MODELS_MAX
        } else {
            DEFAULT_MODELS_MAX
        };
    }

    fn plan_coload(
        &mut self,
        launch: Option<&LaunchArgs>,
        now: FreeNow,
        help: &str,
    ) -> Result<Slice, String> {
        // The only proven co-load shape is one chat and one CPU embed.
        // A future preset containing other chat slots remains serial.
        if self.models.len() != 2 {
            return Err(EMBED_UNSIZED.into());
        }
        let options = super::local_flags::parse_options(help);
        let has = |flag: &str| options.contains(flag);
        let Some(chat) = self.models.iter_mut().find(|m| m.id == SLOT_CHAT) else {
            return Err(EMBED_UNSIZED.into());
        };
        if let Some(l) = launch {
            chat_launch_flags(chat, l, help);
        }
        let chat_ctx = chat.ctx_size;
        let chat_ram = model_ram_mb(&chat.model, chat_ctx);
        let Some(embed) = self.models.iter_mut().find(|m| m.embeddings) else {
            return Err(EMBED_UNSIZED.into());
        };
        embed.n_gpu_layers = Some(0);
        // All three are necessary for a proof: explicitly exclude the GPU,
        // forbid auto-fit from changing the plan and bound the second cache.
        if !["--device", "--fit", "--parallel", "--n-gpu-layers"]
            .into_iter()
            .all(has)
        {
            return Err(EMBED_ENGINE.into());
        }
        put_extra(embed, "device", "none");
        put_extra(embed, "fit", "off");
        put_extra(embed, "parallel", "1");
        let Some(l) = launch else {
            return Err(EMBED_CHAT_OPEN.into());
        };
        // Disk shards, dynamic fit and draft heads inside the model's own
        // file have residency no header bounds. Refuse co-load rather than
        // guess at their combined memory.
        let own_heads = l.draft.as_ref().is_some_and(|d| d.model.is_none());
        if l.fit || own_heads || l.ple.is_some() {
            return Err(EMBED_CHAT_OPEN.into());
        }
        if (l.n_cpu_moe.is_some() && !has("--n-cpu-moe"))
            || !["--cache-type-k", "--cache-type-v"].into_iter().all(has)
        {
            return Err(EMBED_ENGINE.into());
        }
        let (chat_mb, embed_mb) = chat_ram
            .zip(model_ram_mb(&embed.model, embed.ctx_size))
            .ok_or(EMBED_HEADER)?;
        // A drafter runs at the chat model's context.
        let draft_mb = match l.draft.as_ref().and_then(|d| d.model.as_deref()) {
            Some(file) => model_ram_mb(file, chat_ctx).ok_or(EMBED_HEADER)?,
            None => 0,
        };
        let projector_mb = l.projector.as_ref().map_or(0, |v| v.mb);
        // Count *all* of the chat model's weights, full-precision cache,
        // drafter and projector in RAM even if they were placed on the GPU.
        // This also covers mmap and OS paging. The embeddings model can
        // never allocate dedicated VRAM.
        let chat_mb = chat_mb + draft_mb + projector_mb;
        let slice = Slice {
            kind: Kind::Embeddings,
            mem: Mem::ram(embed_mb),
        };
        let spare = fit_slices(Mem::ram(chat_mb), &[slice], now, false)?;
        // The chat model's prompt cache grows into free RAM as chats need
        // it: it stops short of the slice.
        if let Some(cache_mb) = l.run.slots.cache_ram_mb
            && cache_mb > spare.ram_mb
            && let Some(chat) = self.models.iter_mut().find(|m| m.id == SLOT_CHAT)
        {
            let left = if spare.ram_mb < CACHE_RAM_MIN_MB {
                0
            } else {
                spare.ram_mb
            };
            put_extra(chat, "cache-ram", &left.to_string());
        }
        Ok(slice)
    }

    /// True if any model in this preset carries an `--mmproj` projector.
    pub fn has_vision(&self) -> bool {
        self.models.iter().any(|m| m.mmproj.is_some())
    }

    /// The preset's embeddings model and its room, if it has one.
    pub fn embed_slot(&self) -> Option<EmbedSlot> {
        self.models
            .iter()
            .find(|m| m.embeddings)
            .map(|m| EmbedSlot {
                id: m.id.clone(),
                room: self.embed_room.clone(),
            })
    }

    /// Render a deterministic `llama-server --models-preset` INI document.
    pub fn render_ini(&self) -> String {
        let mut out = String::new();
        out.push_str("# Managed by Nyx Agent local router\n");
        out.push_str("version = 1\n\n");
        for m in &self.models {
            let section = sanitize_section(&m.id);
            out.push('[');
            out.push_str(&section);
            out.push_str("]\n");
            push_kv(&mut out, "model", &m.model.to_string_lossy());
            if let Some(mmproj) = &m.mmproj {
                push_kv(&mut out, "mmproj", &mmproj.to_string_lossy());
            }
            if let Some(draft) = &m.draft_model {
                push_kv(&mut out, "model-draft", &draft.to_string_lossy());
            }
            if let Some(dmax) = m.draft_max
                && !m.extra.iter().any(|(key, _)| key == "spec-draft-n-max")
            {
                push_kv(&mut out, "draft-max", &dmax.to_string());
            }
            if let Some(dmin) = m.draft_min
                && !m.extra.iter().any(|(key, _)| key == "spec-draft-n-min")
            {
                push_kv(&mut out, "draft-min", &dmin.to_string());
            }
            if let Some(ngl) = m.n_gpu_layers {
                push_kv(&mut out, "n-gpu-layers", &ngl.to_string());
            }
            if let Some(ctx) = m.ctx_size {
                push_kv(&mut out, "ctx-size", &ctx.to_string());
            }
            if m.embeddings {
                push_kv(&mut out, "embeddings", "true");
            }
            for (k, v) in &m.extra {
                push_kv(&mut out, k, v);
            }
            out.push('\n');
        }
        out
    }

    /// Atomically write the rendered INI preset to `path`.
    pub fn write_to(&self, path: &Path) -> Result<PathBuf, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create preset dir {}: {e}", parent.display()))?;
        }
        let body = self.render_ini();
        let tmp = path.with_extension("ini.tmp");
        std::fs::write(&tmp, body.as_bytes())
            .map_err(|e| format!("write preset {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .map_err(|e| format!("rename preset {}: {e}", path.display()))?;
        Ok(path.to_path_buf())
    }
}

/// Copy the chat launch's placement and tuning onto its preset section.
fn chat_launch_flags(chat: &mut PresetModel, l: &LaunchArgs, help: &str) {
    let options = super::local_flags::parse_options(help);
    let has = |flag: &str| options.contains(flag);
    // Do not undo explicit placement (including dedicated Windows
    // budgets) just because this is an INI child rather than argv.
    if !l.fit && has("--fit") {
        put_extra(chat, "fit", "off");
    }
    let (whole, split) = if has("--override-tensor") {
        super::local_moe::expert_flags(l)
    } else {
        (l.n_cpu_moe, None)
    };
    if let Some(n) = whole
        && has("--n-cpu-moe")
    {
        put_extra(chat, "n-cpu-moe", &n.to_string());
    }
    if let Some(pattern) = split {
        put_extra(chat, "override-tensor", &pattern);
    }
    if l.cpu_only && has("--device") {
        put_extra(chat, "device", "none");
    }
    // The projector may load its own GPU backend even with
    // `device=none` for the chat weights.
    if has("--no-mmproj-offload")
        && l.projector.as_ref().is_some_and(|p| p.off_gpu_flag)
        && (l.cpu_only || (!l.fit && l.ngl == 0))
    {
        put_extra(chat, "no-mmproj-offload", "true");
    }
    if let Some(draft) = &l.draft {
        if has("--spec-type") {
            put_extra(chat, "spec-type", draft.kind.spec_type());
        }
        // Modern llama-server still lists the removed draft-max/min
        // aliases in help and parses them from INI, but its child
        // rejects them at launch. Choose only live flags, as argv
        // does, and leave an unsupported limit unset.
        let draft_help = nyx_core::local_draft::help_flags(help);
        let live = |flag: &str| draft_help.get(flag) == Some(&false);
        for (legacy, modern, limit) in [
            ("draft-max", "spec-draft-n-max", &mut chat.draft_max),
            ("draft-min", "spec-draft-n-min", &mut chat.draft_min),
        ] {
            chat.extra.retain(|(key, _)| key != modern);
            if let Some(n) = *limit {
                if live(&format!("--{modern}")) {
                    chat.extra.push((modern.into(), n.to_string()));
                } else if !live(&format!("--{legacy}")) {
                    *limit = None;
                }
            }
        }
        if draft.model.is_some() && has("--spec-draft-ngl") {
            put_extra(
                chat,
                "spec-draft-ngl",
                if draft.on_gpu { "all" } else { "0" },
            );
        }
    }
    if has("--cache-type-k") {
        put_extra(chat, "cache-type-k", l.kv.flag_k());
    }
    if has("--cache-type-v") {
        put_extra(chat, "cache-type-v", l.kv.flag_v());
    }
    if has("--parallel") {
        put_extra(chat, "parallel", &l.run.seqs().to_string());
    }
    chat.extra
        .retain(|(key, _)| key != "kv-unified" && key != "no-kv-unified");
    if let Some(unified) = l.run.slots.kv_unified {
        let flag = if unified {
            "kv-unified"
        } else {
            "no-kv-unified"
        };
        if has(&format!("--{flag}")) {
            put_extra(chat, flag, "true");
        }
    }
    if let Some((flag, value)) = l
        .load_mode()
        .value()
        .and_then(|mode| super::local_load::flag_for(mode, &options))
    {
        let key = flag.trim_start_matches('-');
        put_extra(chat, key, value.as_deref().unwrap_or("true"));
    }
    // The preset child does not receive the single-model argv.
    // Keep measured tuning knobs and governor sharing settings in
    // its section, never the embedding child's.
    for (key, value) in [
        ("threads", Some(l.threads.to_string())),
        ("threads-batch", l.threads_batch.map(|v| v.to_string())),
        ("batch-size", l.batch.map(|v| v.to_string())),
        ("ubatch-size", l.run.ubatch.map(|v| v.to_string())),
        ("poll", l.run.poll.map(|v| v.to_string())),
        ("prio", l.run.prio.map(|v| v.to_string())),
        ("numa", l.run.numa.map(|n| n.value().to_string())),
        (
            "cache-reuse",
            l.run.slots.cache_reuse.map(|v| v.to_string()),
        ),
        ("cache-ram", l.run.slots.cache_ram_mb.map(|v| v.to_string())),
        (
            "no-cache-idle-slots",
            l.run.slots.keep_idle.then(|| "true".into()),
        ),
        (
            "slot-prompt-similarity",
            l.run
                .slots
                .match_chat
                .then(|| super::local_flags::SAME_CHAT.into()),
        ),
        (
            "flash-attn",
            Some(if l.flash_attn { "on" } else { "off" }.into()),
        ),
    ] {
        if let Some(value) = value.filter(|_| has(&format!("--{key}"))) {
            put_extra(chat, key, &value);
        }
    }
    if !l.cpu_only
        && let Some(device) = &l.device
        && has("--device")
    {
        put_extra(chat, "device", device);
    }
    put_family(chat, &l.run.family, help);
}

/// The model family's own launch flags, as preset keys.
fn put_family(model: &mut PresetModel, flags: &[(&'static str, Option<String>)], help: &str) {
    if flags.is_empty() {
        return;
    }
    let options = super::local_flags::parse_options(help);
    for (flag, value) in flags {
        if options.contains(*flag) {
            put_extra(
                model,
                flag.trim_start_matches('-'),
                value.as_deref().unwrap_or("true"),
            );
        }
    }
}

fn put_extra(model: &mut PresetModel, key: &str, value: &str) {
    model.extra.retain(|(k, _)| k != key);
    model.extra.push((key.to_string(), value.to_string()));
}

/// A conservative RAM bound, using the real GGUF and the child context.
/// Both the weights and F16 cache are counted even for a GPU target.
pub(super) fn model_ram_mb(path: &Path, ctx: Option<u32>) -> Option<u64> {
    let meta = gguf::read_meta(path).ok()?;
    ram_need_mb(&meta, ctx?)
}

pub(super) fn ram_need_mb(meta: &GgufMeta, ctx: u32) -> Option<u64> {
    if meta.block_count == 0 || meta.kv_width() == 0 || ctx == 0 {
        return None;
    }
    let values = meta.kv_values(u64::from(ctx), u64::from(ctx));
    Some(
        meta.file_mb
            .saturating_add(1)
            .saturating_add(values.saturating_mul(2).div_ceil(1024 * 1024))
            .saturating_add(autoconfig::overhead_mb(ctx)),
    )
}

fn sanitize_section(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | '\r' | '\n'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        SLOT_CHAT.to_string()
    } else {
        trimmed.to_string()
    }
}

fn push_kv(out: &mut String, key: &str, value: &str) {
    let k: String = key
        .chars()
        .filter(|c| !matches!(c, '=' | '\r' | '\n'))
        .collect();
    let v: String = value
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n'))
        .collect();
    out.push_str(k.trim());
    out.push_str(" = ");
    out.push_str(v.trim());
    out.push('\n');
}

/// Command-line arguments for launching `llama-server` in `--models-preset`
/// router mode locked to loopback (`127.0.0.1` / `localhost`).
pub fn llama_router_args(
    preset_path: &Path,
    host: &str,
    port: u16,
    models_max: u32,
) -> Vec<String> {
    vec![
        "--models-preset".into(),
        preset_path.display().to_string(),
        "--models-max".into(),
        models_max.max(1).to_string(),
        "--host".into(),
        host.into(),
        "--port".into(),
        port.to_string(),
        "--reasoning-format".into(),
        "deepseek".into(),
        // Same tool-call grammar as a single-model start (`base_args`).
        "--jinja".into(),
    ]
}

/// True when the installed `llama-server --help` advertises `--models-preset`.
pub fn supports_router_mode(help_text: &str) -> bool {
    help_text.contains("--models-preset")
}

pub(crate) fn models_dir_for(model: &Path) -> Option<&Path> {
    model
        .parent()
        .and_then(Path::parent)
        .or_else(|| model.parent())
}

/// Discover a resident local embedding GGUF in `models_dir` (one level deep or
/// inside immediate model subdirectories). Skips `mmproj` and `draft` files.
pub fn discover_embedding_model(models_dir: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    collect_embedding_ggufs(models_dir, 0, &mut candidates);
    candidates.sort();
    candidates.into_iter().next()
}

fn collect_embedding_ggufs(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && depth < 2 {
            collect_embedding_ggufs(&path, depth + 1, out);
        } else if path.is_file() && is_embedding_gguf(&path) {
            out.push(path);
        }
    }
}

pub fn is_embedding_gguf(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".gguf") || lower.contains("mmproj") || lower.contains("draft") {
        return false;
    }
    const MARKERS: &[&str] = &[
        "embed",
        "nomic-embed",
        "bge-",
        "e5-",
        "gte-",
        "minilm",
        "mxbai-embed",
        "snowflake-arctic-embed",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::local_autoconfig::{KvType, LaunchArgs, ProjectorArgs};
    use crate::route::local_spec::DraftArgs;
    use nyx_core::local_draft::{DraftFlags, DraftKind};
    use nyx_core::local_profile::Backend;

    #[test]
    fn renders_ini_with_chat_draft_mmproj_and_embeddings() {
        let dir = std::env::temp_dir().join(format!("loadout-preset-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let chat_dir = dir.join("qwen3-vl");
        let embed_dir = dir.join("nomic");
        std::fs::create_dir_all(&chat_dir).unwrap();
        std::fs::create_dir_all(&embed_dir).unwrap();

        let chat = chat_dir.join("Qwen3-VL-4B-Q4_K_M.gguf");
        let mmproj = chat_dir.join("mmproj-Qwen3-VL-4B-F16.gguf");
        let draft = chat_dir.join("Qwen3-0.6B-draft.gguf");
        let embed = embed_dir.join("nomic-embed-text-v1.5-Q8_0.gguf");
        std::fs::write(&chat, b"chat").unwrap();
        std::fs::write(&mmproj, b"proj").unwrap();
        std::fs::write(&draft, b"draft").unwrap();
        std::fs::write(&embed, b"embed").unwrap();

        let launch = LaunchArgs {
            backend: Backend::Cpu,
            fit: false,
            placement: crate::route::local_autoconfig::Placement::Gpu,
            ngl: 32,
            all_layers: 32,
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
            draft: Some(Box::new(DraftArgs {
                kind: DraftKind::Simple,
                model: Some(draft.clone()),
                on_gpu: true,
                flags: DraftFlags::default(),
            })),
            cpu_only: false,
            run: Default::default(),
            projector: None,
            batch: None,
        };

        // A projector beside the model in the folder isn't loaded on its own:
        // only a launch planned for a picture carries one.
        let plain = RouterPreset::from_sidecar_plan(&chat, Some(&launch), Some(&dir));
        assert!(!plain.has_vision());
        assert!(!plain.render_ini().contains("mmproj"));

        let mut launch = launch;
        launch.projector = Some(Box::new(ProjectorArgs {
            file: mmproj.clone(),
            mb: 1,
            off_gpu_flag: false,
        }));
        let preset = RouterPreset::from_sidecar_plan(&chat, Some(&launch), Some(&dir));
        assert!(preset.has_vision());
        assert_eq!(
            preset.embed_slot().map(|e| e.id).as_deref(),
            Some(SLOT_EMBED)
        );
        assert_eq!(preset.models_max, DEFAULT_MODELS_MAX);

        let ini = preset.render_ini();
        assert!(ini.contains("[chat]\n"));
        assert!(ini.contains(&format!("model = {}\n", chat.display())));
        assert!(ini.contains(&format!("mmproj = {}\n", mmproj.display())));
        assert!(ini.contains(&format!("model-draft = {}\n", draft.display())));
        assert!(ini.contains(&format!(
            "draft-max = {}\n",
            nyx_core::local_draft::DRAFT_MAX
        )));
        assert!(ini.contains("n-gpu-layers = 32\n"));
        assert!(ini.contains("ctx-size = 16384\n"));
        assert!(ini.contains("[embed]\n"));
        assert!(ini.contains(&format!("model = {}\n", embed.display())));
        assert!(ini.contains("embeddings = true\n"));

        let written = preset.write_to(&dir.join("preset.ini")).unwrap();
        assert_eq!(std::fs::read_to_string(written).unwrap(), ini);
        // A mixture of experts keeps its split layer in router mode too.
        let split = LaunchArgs {
            n_cpu_moe: Some(12),
            expert_part: Some(crate::route::local_moe::ExpertPart::TwoThirds),
            ..launch.clone()
        };
        let mut moe = RouterPreset::from_sidecar_plan(&chat, Some(&split), Some(&dir));
        let help = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");
        moe.configure_coload(Some(&split), FreeNow::default(), help);
        let ini = moe.render_ini();
        assert!(ini.contains("n-cpu-moe = 11\n"));
        assert!(ini.contains("override-tensor = blk[.]11[.]ffn_down_exps[.]weight=CPU\n"));
        // An engine without `-ot` keeps the split layer wholly in RAM.
        let mut old = RouterPreset::from_sidecar_plan(&chat, Some(&split), Some(&dir));
        old.configure_coload(Some(&split), FreeNow::default(), "--n-cpu-moe N\n");
        let ini = old.render_ini();
        assert!(ini.contains("n-cpu-moe = 12\n") && !ini.contains("override-tensor"));
        // The actual current engine recognizes the preset's old aliases
        // but rejects them while starting a draft-enabled child.
        let help = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");
        for kind in [DraftKind::Simple, DraftKind::Mtp] {
            launch.draft.as_mut().unwrap().kind = kind;
            let mut planned = RouterPreset::from_sidecar_plan(&chat, Some(&launch), Some(&dir));
            planned.configure_coload(
                Some(&launch),
                FreeNow {
                    vram_free_mb: Some(48_000),
                    ram_free_mb: Some(64_000),
                },
                help,
            );
            let rendered = planned.render_ini();
            let (chat_ini, embed_ini) = rendered.split_once("[embed]\n").unwrap();
            let max = if kind == DraftKind::Simple {
                nyx_core::local_draft::DRAFT_MAX
            } else {
                nyx_core::local_draft::MTP_FILE_DRAFT_MAX
            };
            assert!(chat_ini
                .lines()
                .any(|line| line == format!("spec-draft-n-max = {max}")));
            assert!(!chat_ini.lines().any(|line| line.starts_with("draft-max =")));
            assert!(!embed_ini.contains("spec-draft-n-max"));
            assert_eq!(planned.models_max, DEFAULT_MODELS_MAX);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn router_args_include_preset_models_max_and_loopback() {
        let args = llama_router_args(Path::new("/tmp/preset.ini"), "127.0.0.1", 8089, 2);
        let after = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1))
                .cloned()
        };
        assert_eq!(after("--models-preset").as_deref(), Some("/tmp/preset.ini"));
        assert_eq!(after("--models-max").as_deref(), Some("2"));
        assert_eq!(after("--host").as_deref(), Some("127.0.0.1"));
        assert_eq!(after("--port").as_deref(), Some("8089"));
        assert_eq!(after("--reasoning-format").as_deref(), Some("deepseek"));
        assert!(args.iter().any(|a| a == "--jinja"));
    }

    #[test]
    fn embedding_discovery_skips_mmproj_and_draft() {
        assert!(is_embedding_gguf(Path::new(
            "/m/bge-small-en-v1.5-Q8_0.gguf"
        )));
        assert!(is_embedding_gguf(Path::new("/m/nomic-embed-text.gguf")));
        assert!(!is_embedding_gguf(Path::new("/m/mmproj-embed-f16.gguf")));
        assert!(!is_embedding_gguf(Path::new("/m/embed-draft.gguf")));
        assert!(!is_embedding_gguf(Path::new("/m/qwen3-8b-Q4_K_M.gguf")));
    }

    #[test]
    fn detects_router_mode_flag_in_help() {
        assert!(supports_router_mode(
            "  --models-preset PATH  router presets"
        ));
        assert!(!supports_router_mode("  -m, --model FILE  model path"));
    }

    #[test]
    fn preset_always_sets_ctx_size_and_honors_manual_ctx_override() {
        let _perf_guard = super::super::local_perf::test_lock();
        let dir = std::env::temp_dir().join(format!("nyx-preset-ctx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let chat = dir.join("chat.gguf");
        std::fs::write(&chat, b"GGUF").unwrap();

        super::super::local_perf::set_ctx_override(None);
        let unplanned = RouterPreset::from_sidecar_plan(&chat, None, Some(&dir));
        let ini_unplanned = unplanned.render_ini();
        assert!(ini_unplanned.contains("ctx-size = "), "{ini_unplanned}");

        super::super::local_perf::set_ctx_override(Some(24_576));
        let overridden = RouterPreset::from_sidecar_plan(&chat, None, Some(&dir));
        assert!(overridden.render_ini().contains("ctx-size = 24576\n"));
        super::super::local_perf::set_ctx_override(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// Just the real GGUF metadata read by the planner; no model weights
    /// are needed for exercising budget admission at the preset boundary.
    fn model_fixture(path: &Path, file_mb: u64) {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend(6u64.to_le_bytes());
        let key = |out: &mut Vec<u8>, k: &str, t: u32| {
            out.extend((k.len() as u64).to_le_bytes());
            out.extend(k.as_bytes());
            out.extend(t.to_le_bytes());
        };
        key(&mut out, "general.architecture", 8);
        out.extend(5u64.to_le_bytes());
        out.extend(b"llama");
        for (k, v) in [
            ("llama.block_count", 16u32),
            ("llama.context_length", 8192),
            ("llama.embedding_length", 2048),
            ("llama.attention.head_count", 32),
            ("llama.attention.head_count_kv", 8),
        ] {
            key(&mut out, k, 4);
            out.extend(v.to_le_bytes());
        }
        std::fs::write(path, out).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(file_mb * 1024 * 1024)
            .unwrap();
    }

    #[test]
    fn tier_two_machines_pool_a_small_model_beside_chat() {
        use crate::local_harness::Memory;
        use crate::route::local_pool::{plan, Candidate};
        let dir = crate::harness::test_dir("router-pool");
        let (chat, small, tiny, big) = (
            dir.join("chat.gguf"),
            dir.join("small.gguf"),
            dir.join("tiny.gguf"),
            dir.join("big.gguf"),
        );
        model_fixture(&chat, 600);
        model_fixture(&small, 120);
        model_fixture(&tiny, 40);
        model_fixture(&big, 400);
        let mut l = LaunchArgs {
            backend: Backend::Rocm,
            fit: false,
            placement: crate::route::local_autoconfig::Placement::Gpu,
            ngl: 17,
            all_layers: 17,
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
            run: Default::default(),
            projector: None,
            batch: None,
        };
        l.run.slots.cache_ram_mb = Some(4_096);
        let help = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");
        let cands: Vec<Candidate> = [&big, &tiny, &small]
            .into_iter()
            .map(|p| Candidate {
                path: p.clone(),
                template: None,
            })
            .collect();
        let machine = |vram_mb| Memory {
            vram_mb,
            ram_mb: 32_768,
            unified: false,
        };
        let roomy = FreeNow {
            vram_free_mb: Some(16_000),
            ram_free_mb: Some(24_000),
        };
        let fresh = || RouterPreset::from_sidecar_plan(&chat, Some(&l), Some(&dir));
        for low in [2_048, 8_192] {
            let mut p = fresh();
            assert!(!plan(&mut p, &l, machine(low), roomy, help, &cands));
            assert_eq!(p.models.len(), 1);
        }
        let cramped = FreeNow {
            vram_free_mb: Some(1_000),
            ..roomy
        };
        assert!(!plan(
            &mut fresh(),
            &l,
            machine(16_384),
            cramped,
            help,
            &cands
        ));

        let mut p = fresh();
        assert!(plan(&mut p, &l, machine(16_384), roomy, help, &cands));
        assert_eq!(p.models_max, 2);
        assert_eq!(p.models[1].model, small);
        let ini = p.render_ini();
        let (chat_ini, small_ini) = ini.split_once("[small]\n").unwrap();
        assert!(chat_ini.contains("cache-reuse = 256\n"), "{ini}");
        assert!(chat_ini.contains("cache-prompt = true\n"), "{ini}");
        assert!(chat_ini.contains("fit = off\n"), "{ini}");
        assert!(small_ini.contains("ctx-size = 8192\n"), "{ini}");
        assert!(small_ini.contains("n-gpu-layers = 17\n"), "{ini}");
        assert_eq!(p.small_slot().map(|s| s.kind), Some(Kind::Worker));
        assert!(!ini.contains("temp = "), "{ini}");

        // Each model keeps its own family's flags.
        let known = dir.join("Qwen3-4B-Q4_K_M.gguf");
        model_fixture(&known, 120);
        l.run.family = vec![
            ("--temp", Some("0.6".into())),
            ("--reasoning-preserve", None),
            (
                "--chat-template-kwargs",
                Some(r#"{"keep_cots":true}"#.into()),
            ),
            ("--not-in-this-engine", Some("1".into())),
        ];
        let mut p = RouterPreset::from_sidecar_plan(&chat, Some(&l), Some(&dir));
        let room = Slice {
            kind: Kind::Worker,
            mem: Mem::ram(200),
        };
        p.add_small(&known, None, (8_192, 17), room, &l, help);
        let ini = p.render_ini();
        let (chat_ini, small_ini) = ini.split_once("[small]\n").unwrap();
        assert!(chat_ini.contains("temp = 0.6\n"), "{ini}");
        assert!(chat_ini.contains("reasoning-preserve = true\n"), "{ini}");
        assert!(
            chat_ini.contains("chat-template-kwargs = {\"keep_cots\":true}\n"),
            "{ini}"
        );
        assert!(!ini.contains("not-in-this-engine"), "{ini}");
        assert!(small_ini.contains("top-k = 20\n"), "{ini}");
        assert!(!small_ini.contains("keep_cots"), "{ini}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn router_coload_reserves_first_model_and_pins_second_to_cpu() {
        use nyx_core::local_picker::CpuSimd;
        use nyx_core::local_profile::{
            CpuInfo, DiskKind, Gpu, GpuVendor, LocalProfile, PowerInfo, Thermal,
        };
        let dir = crate::harness::test_dir("router-coload-room");
        let chat = dir.join("chat.gguf");
        let embed = dir.join("nomic-embed-text.gguf");
        model_fixture(&chat, 64);
        model_fixture(&embed, 8);
        let p = LocalProfile {
            os: "windows",
            arch: "x86_64",
            gpus: vec![Gpu {
                vendor: GpuVendor::Amd,
                name: "AMD Radeon".into(),
                vram_mb: 16_384,
                free_vram_mb: Some(13_400),
                integrated: false,
                unified: false,
                driver: String::new(),
                device_id: None,
                gfx: None,
            }],
            cpu: CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
            ram_mb: 65_536,
            free_ram_mb: Some(48_000),
            power: PowerInfo::default(),
            thermal: Thermal::Nominal,
            free_disk_mb: 100_000,
            disk_kind: DiskKind::Unknown,
            ram_speed_mhz: None,
        };
        let mut l = autoconfig::autoconfig(
            &p,
            &gguf::read_meta(&chat).unwrap(),
            Backend::Rocm,
            autoconfig::GovState::Normal,
            &autoconfig::Overrides::default(),
            None,
        );
        l.run.fit_off = true;
        l.threads = 7;
        l.threads_batch = Some(12);
        l.run.ubatch = Some(256);
        let help = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13368.txt");
        let _perf_guard = super::super::local_perf::test_lock();
        super::super::local_perf::set_ctx_override(Some(65_536));
        let mut preset = RouterPreset::from_sidecar_plan(&chat, Some(&l), Some(&dir));
        super::super::local_perf::set_ctx_override(None);
        assert_eq!(preset.models[0].ctx_size, Some(l.ctx));
        assert_eq!(preset.models_max, 1, "before proof");
        let combined = model_ram_mb(&chat, preset.models[0].ctx_size).unwrap()
            + model_ram_mb(&embed, preset.models[1].ctx_size).unwrap();
        let free = |ram| FreeNow {
            vram_free_mb: Some(0),
            ram_free_mb: ram,
        };
        preset.configure_coload(Some(&l), free(Some(combined)), help);
        assert_eq!(
            preset.models_max, 1,
            "second alone fits but the combined budget has no margin"
        );
        preset.configure_coload(Some(&l), free(None), help);
        assert_eq!(preset.models_max, 1, "unknown room refuses co-load");
        preset.configure_coload(Some(&l), free(Some(48_000)), help);
        assert_eq!(
            preset.models_max, 2,
            "CPU-only second can coexist without claiming VRAM"
        );
        let ini = preset.render_ini();
        let (chat_ini, embed_ini) = ini.split_once("[embed]\n").unwrap();
        assert!(chat_ini.contains("fit = off"));
        for (flag, value) in [
            ("threads", "7"),
            ("threads-batch", "12"),
            ("ubatch-size", "256"),
        ] {
            assert!(chat_ini
                .lines()
                .any(|line| line == format!("{flag} = {value}")));
            assert!(!embed_ini
                .lines()
                .any(|line| line.starts_with(&format!("{flag} ="))));
            assert!(l
                .to_args()
                .windows(2)
                .any(|pair| pair == [format!("--{flag}"), value.into()]));
        }
        assert!(embed_ini.contains("n-gpu-layers = 0"));
        assert!(embed_ini.contains("device = none"));
        assert!(embed_ini.contains("fit = off"));
        assert!(embed_ini.contains("parallel = 1"));
        let argv = llama_router_args(
            &dir.join("preset.ini"),
            "127.0.0.1",
            8080,
            preset.models_max,
        );
        assert!(argv.windows(2).any(|w| w == ["--models-max", "2"]));
        // The slice it got is what the server holds, and too little room
        // says so instead of loading both.
        let embed_mb = model_ram_mb(&embed, Some(2_048)).unwrap();
        assert_eq!(
            preset.embed_slot(),
            Some(EmbedSlot {
                id: "embed".into(),
                room: Ok(Slice {
                    kind: Kind::Embeddings,
                    mem: Mem::ram(embed_mb),
                }),
            })
        );
        // The prompt cache gives way to the slice: 200 MB to spare is less
        // than a cache worth keeping, 1,000 MB is a smaller one.
        l.run.slots.cache_ram_mb = Some(9_000);
        for (spare, cache) in [(200, "cache-ram = 0"), (1_000, "cache-ram = 1000")] {
            let ram = 2_048 + ((combined + spare) * 11).div_ceil(10);
            preset.configure_coload(Some(&l), free(Some(ram)), help);
            assert_eq!(preset.models_max, 2);
            let ini = preset.render_ini();
            assert!(ini.lines().any(|line| line == cache), "{ini}");
        }
        l.run.slots.cache_ram_mb = None;
        let chat_only = model_ram_mb(&chat, preset.models[0].ctx_size).unwrap();
        let ram = 2_048 + (chat_only * 11).div_ceil(10);
        preset.configure_coload(Some(&l), free(Some(ram)), help);
        assert_eq!(preset.models_max, 1);
        assert_eq!(
            preset.embed_slot().unwrap().room,
            Err(format!(
                "the embeddings model can't load beside the chat model: it needs {embed_mb} MB of memory and the chat model leaves 0 MB"
            ))
        );
        l.fit = true;
        preset.configure_coload(Some(&l), free(Some(48_000)), help);
        assert_eq!(preset.models_max, 1, "dynamic first plan is not proven");
        l.fit = false;
        preset.configure_coload(Some(&l), free(Some(48_000)), "--models-preset PATH");
        assert_eq!(
            preset.models_max, 1,
            "older engine cannot pin second safely"
        );
        l.cpu_only = true;
        l.ngl = 0;
        l.projector = Some(Box::new(autoconfig::ProjectorArgs {
            file: dir.join("mmproj.gguf"),
            mb: 128,
            off_gpu_flag: true,
        }));
        l.run.slots.kv_unified = Some(false);
        l.load = crate::route::local_load::LoadMode::Locked;
        let mut vision = RouterPreset::from_sidecar_plan(&chat, Some(&l), Some(&dir));
        vision.configure_coload(Some(&l), free(Some(48_000)), help);
        let vision_ini = vision.render_ini();
        let (chat_ini, embed_ini) = vision_ini.split_once("[embed]\n").unwrap();
        assert_eq!(vision.models_max, 2, "its projector has a known size");
        assert!(chat_ini.contains("no-mmproj-offload = true"));
        assert!(!embed_ini.contains("no-mmproj-offload"));
        assert!(chat_ini.contains("no-kv-unified = true"));
        assert!(chat_ini.contains("load-mode = mmap+mlock"));
        assert!(!embed_ini.contains("load-mode"));
        l.run.slots.kv_unified = Some(true);
        vision.configure_coload(Some(&l), free(Some(48_000)), help);
        assert!(vision
            .render_ini()
            .lines()
            .any(|line| line == "kv-unified = true"));
        assert!(l.to_args().iter().any(|flag| flag == "--no-mmproj-offload"));

        // The projector's 128 MB and a drafter's whole need come out of the
        // same room: without them the embeddings model still fits.
        let ram = 2_048 + ((combined + 100) * 11).div_ceil(10);
        vision.configure_coload(Some(&l), free(Some(ram)), help);
        assert_eq!(vision.models_max, 1, "the projector takes the room");
        l.projector = None;
        vision.configure_coload(Some(&l), free(Some(ram)), help);
        assert_eq!(vision.models_max, 2);
        let drafter = dir.join("drafter.gguf");
        model_fixture(&drafter, 4);
        l.draft = Some(Box::new(DraftArgs {
            kind: DraftKind::Simple,
            model: Some(drafter),
            on_gpu: false,
            flags: DraftFlags::default(),
        }));
        vision.configure_coload(Some(&l), free(Some(ram)), help);
        assert_eq!(vision.models_max, 1, "the drafter takes the room");
        vision.configure_coload(Some(&l), free(Some(48_000)), help);
        assert_eq!(vision.models_max, 2);
        l.draft = None;

        l.tensor_split = Some(vec![4, 6]);
        assert!(!can_preserve_placement(&l));
        l.tensor_split = None;
        l.ple = Some(dir.join("tensor-table"));
        assert!(!can_preserve_placement(&l));
        l.ple = None;
        l.rocm_table = true;
        assert!(!can_preserve_placement(&l));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
