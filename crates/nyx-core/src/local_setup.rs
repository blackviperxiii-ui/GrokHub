//! The onboarding wizard's local AI step: what this machine has and which
//! on-device model fits it. Pure: the cabin reads the hardware (memory, disk,
//! `nvidia-smi`) and hands the text here.

use crate::local_facts::Facts;
pub use crate::local_picker::CpuSimd;
use crate::local_picker::{self, Profile};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::LazyLock;

/// What the wizard found on this machine. Zero means unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hardware {
    /// The GPU's name, empty when none was found.
    pub gpu: String,
    pub vram_mb: u64,
    pub ram_mb: u64,
    /// Free space on the drive the models folder is on.
    pub free_disk_mb: u64,
    pub disk_kind: crate::local_profile::DiskKind,
    pub ram_speed_mhz: Option<u32>,
}

/// Usable memory (MiB) a model needs to be Recommended on each kind of
/// memory. `None`: never Recommended there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Budgets {
    pub gpu: Option<u64>,
    pub unified: Option<u64>,
    pub cpu: Option<u64>,
}

/// Rough generation speed (tok/s) on each kind of memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct TokS {
    pub gpu: u32,
    pub unified: u32,
    pub cpu: u32,
}

/// What a catalog model is for. Only [`ModelKind::Chat`] counts toward the
/// [`STANDARD_MODEL_CAP`]; [`ModelKind::Big`] and every other kind sit outside it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModelKind {
    /// A standard chat model (counts toward [`STANDARD_MODEL_CAP`]).
    #[default]
    Chat,
    /// An optional nonstandard chat-capable model (outside [`STANDARD_MODEL_CAP`]).
    Big,
    /// A speculative-decoding draft model for one chat model.
    Drafter,
    /// The image reader a chat model needs to see pictures.
    VisionProjector,
    /// Makes pictures.
    Image,
    /// Checks pictures and picture asks before anything is shown.
    ImageGuard,
    /// Turns speech into text.
    SpeechToText,
    /// Reads text aloud.
    TextToSpeech,
    /// Turns text into search vectors.
    Embed,
    /// Re-orders search results.
    Rerank,
    /// Reads text out of pictures and scans.
    Ocr,
    /// A small classifier the app's own checks run.
    Guard,
}

/// The tab a kind lists under in Download models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelTab {
    Chat,
    Drafts,
    Image,
    Voice,
    Other,
}

impl ModelTab {
    pub const ALL: [ModelTab; 5] = [
        ModelTab::Chat,
        ModelTab::Drafts,
        ModelTab::Image,
        ModelTab::Voice,
        ModelTab::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ModelTab::Chat => "Chat",
            ModelTab::Drafts => "Drafts",
            ModelTab::Image => "Image",
            ModelTab::Voice => "Voice",
            ModelTab::Other => "Other",
        }
    }
}

impl ModelKind {
    pub fn tab(self) -> ModelTab {
        match self {
            ModelKind::Chat | ModelKind::Big => ModelTab::Chat,
            ModelKind::Drafter => ModelTab::Drafts,
            ModelKind::Image | ModelKind::ImageGuard => ModelTab::Image,
            ModelKind::SpeechToText | ModelKind::TextToSpeech => ModelTab::Voice,
            ModelKind::VisionProjector
            | ModelKind::Embed
            | ModelKind::Rerank
            | ModelKind::Ocr
            | ModelKind::Guard => ModelTab::Other,
        }
    }
}

/// The job a catalog row is for, shown in Download models. Stored beside
/// [`LocalModel`] (not on it): the download tests build a [`LocalModel`] by
/// hand, and that file is not part of a catalog change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UseCase {
    #[default]
    GeneralChat,
    Coding,
    Reasoning,
    Vision,
    ImageGen,
    VideoGen,
    #[serde(rename = "cad-3d")]
    Cad3d,
    /// Speech to text and text to speech.
    Voice,
}

impl UseCase {
    pub fn label(self) -> &'static str {
        match self {
            UseCase::GeneralChat => "General chat",
            UseCase::Coding => "Coding",
            UseCase::Reasoning => "Reasoning",
            UseCase::Vision => "Vision",
            UseCase::ImageGen => "Image gen",
            UseCase::VideoGen => "Video gen",
            UseCase::Cad3d => "3D & CAD",
            UseCase::Voice => "Voice",
        }
    }
}

/// The most standard (chat) models the catalog lists. Specialty kinds don't
/// count.
pub const STANDARD_MODEL_CAP: usize = 12;

/// Who removed the model's refusals, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Abliteration {
    /// The publisher of the uncensored build (`huihui-ai`, `llmfan46`).
    pub by: &'static str,
    /// `abliteration` or `heretic`.
    pub method: &'static str,
}

/// How a downloaded file is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileCheck {
    /// The Hugging Face LFS oid, lowercase hex.
    Sha256(&'static str),
    /// The git blob oid (SHA-1 of `blob <len>\0` and the bytes): a small
    /// file kept in git, outside LFS, has no SHA-256 in the listing.
    GitOid(&'static str),
}

/// A further file a model needs besides its main `file`: a speech model's
/// decoder and token list, or an image model's text encoder and VAE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPart {
    pub repo: &'static str,
    /// The name in the repo.
    pub remote_file: &'static str,
    /// The path on disk, under the model's folder.
    pub file: &'static str,
    pub check: FileCheck,
    /// Exact size, for progress across the parts.
    pub bytes: u64,
}

/// Whether speed/fit numbers for a row came from published measurements or
/// still await a run on this machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Evidence {
    Published,
    #[default]
    None,
}

/// Where a shard stays while running (memory vs streamed from disk).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShardPlace {
    #[default]
    Mem,
    Disk,
}

/// One GGUF shard of a split model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelShard {
    pub file: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
    pub place: ShardPlace,
}

/// One on-device model in `data/local_catalog.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalModel {
    pub id: &'static str,
    pub name: &'static str,
    /// The Hugging Face repo and GGUF file it downloads from.
    pub repo: &'static str,
    /// Optional git revision in `repo` (defaults to `"main"`).
    pub revision: Option<&'static str>,
    /// Optional uploader name (checked alongside repo owner for new rows).
    pub uploader: Option<&'static str>,
    pub file: &'static str,
    /// The name in the repo when it isn't `file` (see [`LocalModel::remote_name`]).
    pub remote_file: Option<&'static str>,
    /// The file's pinned SHA-256 (its LFS oid).
    pub sha256: &'static str,
    pub download_mb: u64,
    /// The file's exact size, when the row pins it (every vision projector).
    pub bytes: Option<u64>,
    pub quant: &'static str,
    pub license: &'static str,
    pub badges: &'static [&'static str],
    /// The hardware tier it is the default for (`T1`…`T4`).
    pub tier: &'static str,
    /// The router tier it serves (`route::local::TIERS`).
    pub route: &'static str,
    pub ctx_default: u32,
    /// Weights + KV at `ctx_default` + overhead, in MiB.
    pub run_mb: u64,
    pub needs_avx2: bool,
    pub min_llama_build: Option<u32>,
    /// Offered, never picked for the user.
    pub optional: bool,
    /// Listed in Download models. `offered = false` keeps a row out of the
    /// list (and "Download all") until it is on disk, for a model nothing
    /// in the app uses yet.
    pub offered: bool,
    /// A speculative-decoding drafter, not a model to chat with.
    pub is_drafter: bool,
    /// What the model is for.
    pub kind: ModelKind,
    /// For a drafter or vision projector: the catalog id it works with.
    pub pairs_with: Option<&'static str>,
    /// Set on every uncensored build; a chat model without it can't ship.
    pub abliterated: Option<Abliteration>,
    /// Share (0-100) of the refusal check's prompts it answered, once measured.
    pub refusal_score: Option<u8>,
    /// The id of its drafter, when it has one.
    pub drafter: Option<&'static str>,
    /// Tokenizer family (`qwen3.5`, `gemma4`, ...): a drafter pairs only with a
    /// model of the same family (`local_draft::compatible`).
    pub vocab: Option<&'static str>,
    /// The id of its vision projector, when it has one.
    pub projector: Option<&'static str>,
    pub min_budget: Budgets,
    pub tok_s: TokS,
    /// Files it needs besides `file`, downloaded after it; empty for a GGUF.
    pub parts: &'static [ModelPart],
    /// What it is good at (`local_skills`); unset scores are worked out.
    pub skills: crate::local_skills::Skills,
    /// What the catalog knows of it before it runs here.
    pub profile: LocalProfile,
    /// Task tags this model fits (`chat`, `code`, `reasoning`, …).
    pub best_for: &'static [&'static str],
    /// Task tags to avoid when a better fit is available.
    pub avoid_for: &'static [&'static str],
    /// Relative speed band: `instant`, `fast`, `standard`, or `slow`.
    pub speed_tier: Option<&'static str>,
    /// How far local capacity goes for the capability (0–100).
    pub cost_efficiency: Option<u8>,
    /// Prior that tool calls land correctly (0–100).
    pub tool_reliability: Option<u8>,
    /// Concise routing rationale for the scorer and hybrid.
    pub why: Option<&'static str>,
    /// Dedicated uncensored route target for refusal-prone asks (subset of
    /// abliterated catalog rows — not every chat model).
    pub uncensored: bool,
    /// Optional vetted chat template file under `data/templates/`.
    pub template_file: Option<&'static str>,
    /// Expected lowercase hex SHA-256 of `template_file`.
    pub template_sha256: Option<&'static str>,
    /// Whether published benchmarks exist for this row.
    pub evidence: Evidence,
    /// Total RAM+VRAM budget (MiB) when expert-offloaded across `shards`.
    pub mem_mb: Option<u64>,
    /// Disk footprint (MiB) for split/offloaded rows.
    pub disk_mb: Option<u64>,
    /// Optional URL to the model's license text.
    pub license_url: Option<&'static str>,
    /// Split GGUF shards (`[[model.shards]]`), empty for single-file rows.
    pub shards: &'static [ModelShard],
    /// Optional catalog version marker indicating when the row was added.
    pub added_after: Option<u32>,
    /// Launch with llama.cpp `--fit on` first before computed offload fallback.
    pub fit: bool,
}

/// A chat model's built-in profile, derived by `.github/scripts/local_profiles.py`
/// from the catalog row. Every figure is an estimate until measured (the row's
/// `estimate` list says which); the speed test replaces any tok/s here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalProfile {
    /// The context window it was trained for, in tokens, known before download.
    pub ctx_max: Option<u32>,
    /// Generation speed on each hardware tier's reference GPU, where it fits.
    pub tok_s_tier: TierSpeeds,
    /// Light enough to run beside a game and good enough to be worth it: the
    /// gaming swap's pick.
    pub gaming_safe: bool,
}

/// Estimated tok/s per hardware tier (`autotune::device::Tier`); `None` where
/// the model doesn't fit that tier's VRAM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TierSpeeds {
    #[serde(rename = "T1")]
    pub t1: Option<u32>,
    #[serde(rename = "T2")]
    pub t2: Option<u32>,
    #[serde(rename = "T3")]
    pub t3: Option<u32>,
    #[serde(rename = "T4")]
    pub t4: Option<u32>,
}

impl TierSpeeds {
    pub fn for_tier(&self, tier: crate::autotune::device::Tier) -> Option<u32> {
        use crate::autotune::device::Tier;
        match tier {
            Tier::T0 => None,
            Tier::T1 => self.t1,
            Tier::T2 => self.t2,
            Tier::T3 => self.t3,
            Tier::T4 => self.t4,
        }
    }
}

#[derive(Deserialize)]
struct CatalogFile {
    /// Raised with every catalog change, so a newer signed catalog from a
    /// release can replace the one built in (`catalog_update`).
    #[serde(default)]
    version: u32,
    model: Vec<CatalogRow>,
}

#[derive(Deserialize)]
struct CatalogRow {
    id: String,
    name: String,
    repo: String,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    uploader: Option<String>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    remote_file: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    download_mb: Option<u64>,
    #[serde(default)]
    bytes: Option<u64>,
    quant: String,
    license: String,
    #[serde(default)]
    license_url: Option<String>,
    #[serde(default)]
    badges: Vec<String>,
    tier: String,
    route: String,
    ctx_default: u32,
    run_mb: u64,
    needs_avx2: bool,
    min_llama_build: Option<u32>,
    #[serde(default)]
    optional: bool,
    #[serde(default = "offered_default")]
    offered: bool,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    kind: Option<ModelKind>,
    /// The job this row is for. Missing on an older signed catalog, which
    /// then reads as general chat.
    #[serde(default)]
    use_case: UseCase,
    #[serde(default)]
    pairs_with: Option<String>,
    #[serde(default)]
    abliterated: Option<AbliterationRow>,
    #[serde(default)]
    refusal_score: Option<u8>,
    #[serde(default)]
    drafter: Option<String>,
    #[serde(default)]
    vocab: Option<String>,
    #[serde(default)]
    projector: Option<String>,
    min_budget: Budgets,
    tok_s: TokS,
    #[serde(default)]
    ctx_max: Option<u32>,
    #[serde(default)]
    tok_s_tier: TierSpeeds,
    #[serde(default)]
    gaming_safe: bool,
    #[serde(default)]
    best_for: Vec<String>,
    #[serde(default)]
    avoid_for: Vec<String>,
    #[serde(default)]
    speed_tier: Option<String>,
    #[serde(default)]
    cost_efficiency: Option<u8>,
    #[serde(default)]
    tool_reliability: Option<u8>,
    #[serde(default)]
    why: Option<String>,
    /// Explicit route tag; only a dedicated subset sets this true.
    #[serde(default)]
    uncensored: bool,
    #[serde(default)]
    parts: Vec<PartRow>,
    #[serde(default)]
    shards: Vec<ShardRow>,
    #[serde(default)]
    skills: crate::local_skills::Skills,
    #[serde(default)]
    template_file: Option<String>,
    #[serde(default)]
    template_sha256: Option<String>,
    #[serde(default)]
    evidence: Evidence,
    #[serde(default)]
    mem_mb: Option<u64>,
    #[serde(default)]
    disk_mb: Option<u64>,
    #[serde(default)]
    added_after: Option<u32>,
    #[serde(default)]
    fit: bool,
    #[serde(flatten)]
    facts: Facts,
}

/// `[[model.shards]]`: one GGUF shard in a split model.
#[derive(Deserialize)]
struct ShardRow {
    file: String,
    sha256: String,
    bytes: u64,
    #[serde(default)]
    place: ShardPlace,
}

/// `[[model.parts]]`: one of `sha256` (LFS) or `git_oid` (a small git file).
#[derive(Deserialize)]
struct PartRow {
    #[serde(default)]
    repo: Option<String>,
    remote_file: String,
    file: String,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    git_oid: Option<String>,
    bytes: u64,
}

#[derive(Deserialize)]
struct AbliterationRow {
    by: String,
    method: String,
}

const CATALOG_TOML: &str = include_str!("../data/local_catalog.toml");

const VETTED_TEMPLATES: &[(&str, &str)] = &[
    (
        "chatml.jinja",
        include_str!("../data/templates/chatml.jinja"),
    ),
    (
        "qwen3.8-flash-next.jinja",
        include_str!("../data/templates/qwen3.8-flash-next.jinja"),
    ),
];

/// Embedded vetted template text for `file` under `data/templates/`.
pub fn vetted_template(file: &str) -> Option<&'static str> {
    if file.is_empty() || file.contains('/') || file.contains('\\') || file.contains("..") {
        return None;
    }
    VETTED_TEMPLATES
        .iter()
        .find(|(name, _)| *name == file)
        .map(|(_, body)| *body)
}

/// Verify a pinned template's name, SHA-256, and safety scan, materialize it
/// under `{config_dir}/templates/{file}`, and return that path.
pub fn resolve_vetted_template(
    file: &str,
    expected_sha256: Option<&str>,
    config_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let body = vetted_template(file).ok_or_else(|| format!("unknown vetted template: {file}"))?;
    let want = expected_sha256
        .ok_or_else(|| format!("pinned template {file} is missing template_sha256"))?;
    let got = crate::model_download::sha256_hex(body.as_bytes());
    if !got.eq_ignore_ascii_case(want) {
        return Err(format!(
            "vetted template {file} checksum mismatch: expected {want}, got {got}"
        ));
    }
    if let crate::gguf_scan::Scan::Hostile(why) = crate::gguf_scan::scan_template(body) {
        return Err(format!("vetted template {file} failed safety scan: {why}"));
    }
    let dir = config_dir.join("templates");
    std::fs::create_dir_all(&dir).map_err(|e| format!("template dir {}: {e}", dir.display()))?;
    let path = dir.join(file);
    let up_to_date = std::fs::read(&path)
        .map(|existing| existing == body.as_bytes())
        .unwrap_or(false);
    if !up_to_date {
        std::fs::write(&path, body.as_bytes())
            .map_err(|e| format!("write template {}: {e}", path.display()))?;
    }
    Ok(path)
}

fn offered_default() -> bool {
    true
}

fn leak(s: String) -> &'static str {
    s.leak()
}

pub(crate) fn valid_rel_file(file: &str) -> bool {
    !file.is_empty()
        && !file.starts_with('/')
        && !file.contains('\\')
        && !file
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn to_parsed(r: CatalogRow) -> Option<(LocalModel, UseCase, Facts)> {
    let job = r.use_case;
    let facts = r.facts;
    // The older `role = "drafter"` still marks a drafter.
    let kind = r.kind.unwrap_or(if r.role.as_deref() == Some("drafter") {
        ModelKind::Drafter
    } else {
        ModelKind::Chat
    });
    let repo = leak(r.repo);
    // Validate split GGUF shards when present; every shard must have a safe
    // relative path, a non-empty hash, and a positive byte count.
    let mut shards_vec = Vec::with_capacity(r.shards.len());
    for s in r.shards {
        if !valid_rel_file(&s.file) || s.sha256.is_empty() || s.bytes == 0 {
            return None;
        }
        shards_vec.push(ModelShard {
            file: leak(s.file),
            sha256: leak(s.sha256),
            bytes: s.bytes,
            place: s.place,
        });
    }
    let shard_mb = (!shards_vec.is_empty()).then(|| {
        shards_vec
            .iter()
            .map(|s| s.bytes)
            .sum::<u64>()
            .div_ceil(1_024 * 1_024)
    });
    let file = match r.file {
        Some(f) if valid_rel_file(&f) => leak(f),
        None if !shards_vec.is_empty() => shards_vec[0].file,
        _ => return None,
    };
    let sha256 = match r.sha256 {
        Some(h) if !h.is_empty() => leak(h),
        None if !shards_vec.is_empty() => shards_vec[0].sha256,
        _ => return None,
    };
    let download_mb = match (r.download_mb, shard_mb) {
        (Some(mb), _) => mb,
        (None, Some(mb)) => mb,
        (None, None) => return None,
    };
    let shards: &'static [ModelShard] = shards_vec.leak();
    // A part with neither check, or both, would download unchecked:
    // the row is dropped (a test pins that every row loads).
    let parts = r
        .parts
        .into_iter()
        .map(|p| {
            let check = match (p.sha256, p.git_oid) {
                (Some(h), None) => FileCheck::Sha256(leak(h)),
                (None, Some(o)) => FileCheck::GitOid(leak(o)),
                _ => return None,
            };
            Some(ModelPart {
                repo: p.repo.map(leak).unwrap_or(repo),
                remote_file: leak(p.remote_file),
                file: leak(p.file),
                check,
                bytes: p.bytes,
            })
        })
        .collect::<Option<Vec<_>>>()?
        .leak();
    let (template_file, template_sha256) = match (r.template_file, r.template_sha256) {
        (None, None) => (None, None),
        (Some(file), Some(hash)) => {
            let body = vetted_template(&file)?;
            let got = crate::model_download::sha256_hex(body.as_bytes());
            if !got.eq_ignore_ascii_case(&hash) {
                return None;
            }
            if crate::gguf_scan::scan_template(body) != crate::gguf_scan::Scan::Clean {
                return None;
            }
            (Some(leak(file)), Some(leak(hash)))
        }
        _ => return None,
    };
    Some((
        LocalModel {
            id: leak(r.id),
            name: leak(r.name),
            repo,
            revision: r.revision.filter(|s| !s.trim().is_empty()).map(leak),
            uploader: r.uploader.filter(|s| !s.trim().is_empty()).map(leak),
            file,
            remote_file: r.remote_file.map(leak),
            sha256,
            download_mb,
            bytes: r.bytes,
            quant: leak(r.quant),
            license: leak(r.license),
            license_url: r.license_url.filter(|s| !s.trim().is_empty()).map(leak),
            badges: r.badges.into_iter().map(leak).collect::<Vec<_>>().leak(),
            tier: leak(r.tier),
            route: leak(r.route),
            ctx_default: r.ctx_default,
            run_mb: r.run_mb,
            needs_avx2: r.needs_avx2,
            min_llama_build: r.min_llama_build,
            optional: r.optional,
            offered: r.offered,
            is_drafter: kind == ModelKind::Drafter,
            kind,
            pairs_with: r.pairs_with.map(leak),
            abliterated: r.abliterated.map(|a| Abliteration {
                by: leak(a.by),
                method: leak(a.method),
            }),
            refusal_score: r.refusal_score,
            drafter: r.drafter.map(leak),
            vocab: r.vocab.filter(|s| !s.trim().is_empty()).map(leak),
            projector: r.projector.map(leak),
            min_budget: r.min_budget,
            tok_s: r.tok_s,
            profile: LocalProfile {
                ctx_max: r.ctx_max,
                tok_s_tier: r.tok_s_tier,
                gaming_safe: r.gaming_safe,
            },
            best_for: r.best_for.into_iter().map(leak).collect::<Vec<_>>().leak(),
            avoid_for: r.avoid_for.into_iter().map(leak).collect::<Vec<_>>().leak(),
            speed_tier: r.speed_tier.filter(|s| !s.trim().is_empty()).map(leak),
            cost_efficiency: r.cost_efficiency,
            tool_reliability: r.tool_reliability,
            why: r.why.filter(|s| !s.trim().is_empty()).map(leak),
            uncensored: r.uncensored,
            parts,
            skills: r.skills,
            template_file,
            template_sha256,
            evidence: r.evidence,
            mem_mb: r.mem_mb,
            disk_mb: r.disk_mb,
            shards,
            added_after: r.added_after,
            fit: r.fit,
        },
        job,
        facts,
    ))
}

/// A whole catalog: its version and every row, or `None` when it doesn't
/// parse, any row doesn't load, or it has no default chat model. A catalog
/// from outside the app is used only whole.
struct LoadedCatalog {
    version: u32,
    models: Vec<LocalModel>,
    jobs: HashMap<&'static str, UseCase>,
    facts: HashMap<&'static str, Facts>,
}

fn parse_loaded(text: &str) -> Option<LoadedCatalog> {
    let file = toml::from_str::<CatalogFile>(text).ok()?;
    let version = file.version;
    let mut models = Vec::new();
    let mut jobs = HashMap::new();
    let mut facts = HashMap::new();
    for row in file.model {
        let (model, job, known) = to_parsed(row)?;
        jobs.insert(model.id, job);
        facts.insert(model.id, known);
        models.push(model);
    }
    crate::local_draft::auto_pair(&mut models);
    models
        .iter()
        .any(|m| m.is_chat() && !m.optional)
        .then_some(LoadedCatalog {
            version,
            models,
            jobs,
            facts,
        })
}

pub(crate) fn parse_catalog(text: &str) -> Option<(u32, Vec<LocalModel>)> {
    parse_loaded(text).map(|loaded| (loaded.version, loaded.models))
}

pub(crate) fn bundled_models() -> Vec<LocalModel> {
    parse_loaded(CATALOG_TOML).map_or_else(Vec::new, |loaded| loaded.models)
}

fn active_catalog() -> &'static LoadedCatalog {
    static LOADED: LazyLock<LoadedCatalog> = LazyLock::new(|| {
        crate::catalog_update::saved(&crate::paths::config_dir())
            .and_then(|text| parse_loaded(&text))
            .or_else(|| parse_loaded(CATALOG_TOML))
            .unwrap_or(LoadedCatalog {
                version: 0,
                models: Vec::new(),
                jobs: HashMap::new(),
                facts: HashMap::new(),
            })
    });
    &LOADED
}

/// The version of the catalog built into this app.
pub fn bundled_version() -> u32 {
    // Parsed once: parsing keeps the catalog's strings for the run.
    static VERSION: LazyLock<u32> =
        LazyLock::new(|| parse_loaded(CATALOG_TOML).map_or(0, |loaded| loaded.version));
    *VERSION
}

/// Every catalog row, biggest first. Parsed once; the strings live for the
/// run. A newer signed catalog saved from a release wins over the built-in
/// one; anything else uses the built-in one (a test pins that it parses).
pub fn local_models() -> &'static [LocalModel] {
    &active_catalog().models
}

/// The job named on the shipped (or saved) catalog row, or general chat
/// when `id` was built by hand and never parsed.
pub fn use_case(id: &str) -> UseCase {
    active_catalog()
        .jobs
        .get(id)
        .copied()
        .unwrap_or(UseCase::GeneralChat)
}

/// The licence, score and engine-bug records of the catalog row `id`; none
/// when `id` was built by hand and never parsed.
pub fn facts(id: &str) -> Option<&'static Facts> {
    active_catalog().facts.get(id)
}

/// The routing facts recorded for the exact id or alias `id`, in the
/// catalog or not.
pub fn routing_facts(id: &str) -> Option<&'static crate::local_facts::routing::ModelFacts> {
    crate::local_facts::routing::current().model(id)
}

/// The tool standing written down for `id` on llama.cpp `build`: the
/// catalog's first, then the routing facts'. None when neither says.
pub fn recorded_standing(id: &str, build: Option<u32>) -> Option<crate::local_facts::ToolStanding> {
    match facts(id) {
        Some(f) => Some(f.tool_standing(build)),
        None => routing_facts(id)?.standing(build),
    }
}

impl LocalModel {
    /// Calls tools (the catalog's `tools` badge).
    pub fn tools(&self) -> bool {
        self.badges.contains(&"tools")
    }

    /// The file's name in the Hugging Face repo: `remote_file` when set, else
    /// `file`. Several repos ship the same name, so a drafter can download
    /// under a name of its own.
    pub fn remote_name(&self) -> &'static str {
        self.remote_file.unwrap_or(self.file)
    }

    /// The git revision in `repo` (`"main"` when unset).
    pub fn revision_or_main(&self) -> &'static str {
        self.revision.unwrap_or("main")
    }

    /// A model you chat with: standard `chat` models and optional
    /// `big` models, never a drafter, voice, image or other specialty row.
    pub fn is_chat(&self) -> bool {
        matches!(self.kind, ModelKind::Chat | ModelKind::Big)
    }

    /// Its safety training was removed (the catalog's `abliterated` record).
    pub fn uncensored(&self) -> bool {
        self.abliterated.is_some()
    }

    /// First shard placed on SSD/disk (`place = "disk"`), for `--ple`.
    pub fn disk_shard(&self) -> Option<&'static ModelShard> {
        self.shards.iter().find(|s| s.place == ShardPlace::Disk)
    }

    /// Whether `file_name` is this model's entry file (`file` or first shard).
    pub fn matches_entry_file(&self, file_name: &str) -> bool {
        (!self.file.is_empty() && self.file == file_name)
            || self.shards.first().is_some_and(|s| s.file == file_name)
    }

    /// Whether `file_name` belongs to this model (`file` or any shard).
    pub fn owns_file(&self, file_name: &str) -> bool {
        self.matches_entry_file(file_name) || self.shards.iter().any(|s| s.file == file_name)
    }
}

/// Official vendor / llama.cpp publishers whose un-abliterated builds rank
/// above uncensored or community re-uploads in the lineup.
const OFFICIAL_PUBLISHERS: &[&str] = &[
    "Qwen",
    "ggml-org",
    "google",
    "meta-llama",
    "meta-models",
    "mistralai",
    "unsloth",
    "nvidia",
    "microsoft",
    "ibm-granite",
    "openai",
    "deepseek-ai",
    "zai-org",
];

/// Community quants of the publisher's own unmodified weights, pinned by id,
/// repo and hash. Their uploader isn't trusted wholesale.
const CLEAN_COMMUNITY_QUANTS: &[(&str, &str, &str)] = &[
    (
        "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
        "bartowski/Nemotron-Labs-Cascade-3-30B-A3B-GGUF",
        "03a38c83897fe361cd2f30dd0e53c86dcbe76049191f590ef5c2ab279415501a",
    ),
    (
        "nanbeige4.3-33b-q4_k_m",
        "bartowski/Nanbeige_Nanbeige4.3-33B-GGUF",
        "2cef79855ca47ee6571e166db32a07089e34f3cf78e0397b262d124ddb814c37",
    ),
    (
        "nanbeige4.3-33b-iq4_xs",
        "bartowski/Nanbeige_Nanbeige4.3-33B-GGUF",
        "510cb2e07497ee3e9b7cb20aae3f50998adb29d95a71e363ba342544a47647a3",
    ),
    (
        "qwen2.5-coder-14b-instruct-q4_k_m",
        "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF",
        "2946d28c9e1bb2bcae6d42e8678863a31775df6f740315c7d7e6d6b6411f5937",
    ),
    (
        "qwen2.5-coder-7b-instruct-q4_k_m",
        "bartowski/Qwen2.5-Coder-7B-Instruct-GGUF",
        "1664fccab734674a50763490a8c6931b70e3f2f8ec10031b54806d30e5f956b6",
    ),
];

/// True when `m` is an official (non-abliterated, official-publisher) build
/// rather than an uncensored or community re-upload.
pub fn is_official_build(m: &LocalModel) -> bool {
    if m.uncensored() || name_says_uncensored(m.name) || name_says_uncensored(m.file) {
        return false;
    }
    let owner = m.repo.split('/').next().unwrap_or("");
    if CLEAN_COMMUNITY_QUANTS
        .iter()
        .any(|(id, repo, sha256)| (m.id, m.repo, m.sha256) == (*id, *repo, *sha256))
    {
        return true;
    }
    OFFICIAL_PUBLISHERS
        .iter()
        .any(|p| p.eq_ignore_ascii_case(owner))
}

/// Embedded official upstream template for `m` when one is bundled.
pub fn official_template_for(m: &LocalModel) -> Option<&'static str> {
    if let Some(file) = m.template_file {
        return vetted_template(file);
    }
    if m.id.starts_with("qwen3.8-flash-next") {
        return vetted_template("qwen3.8-flash-next.jinja");
    }
    None
}

fn base_model_key(name: &str) -> String {
    let mut s = name.trim().to_ascii_lowercase();
    if let Some((head, _)) = s.split_once(" (") {
        s = head.trim().to_string();
    }
    for suffix in [" uncensored", " abliterated", " heretic"] {
        if let Some(head) = s.strip_suffix(suffix) {
            s = head.trim().to_string();
        }
    }
    s
}

/// An official verified build of the same model in the catalog when one exists.
pub fn verified_build_for(m: &LocalModel) -> Option<&'static LocalModel> {
    verified_build_for_in(m, local_models())
}

/// [`verified_build_for`] over an explicit catalog slice (useful in tests).
pub fn verified_build_for_in<'a>(
    m: &LocalModel,
    catalog: &'a [LocalModel],
) -> Option<&'a LocalModel> {
    if is_official_build(m) {
        return None;
    }
    let key = base_model_key(m.name);
    let mut candidates: Vec<&'a LocalModel> = catalog
        .iter()
        .filter(|cand| {
            cand.id != m.id
                && cand.kind == m.kind
                && is_official_build(cand)
                && base_model_key(cand.name) == key
        })
        .collect();
    // Prefer matching quant, then smaller download footprint.
    candidates.sort_by_key(|cand| {
        (
            !cand.quant.eq_ignore_ascii_case(m.quant),
            total_download_mb(cand),
        )
    });
    candidates.into_iter().next()
}

/// What a model file's name says when its safety training was removed. The
/// one list every 18+ path and the picker read.
pub const UNCENSORED_MARKS: [&str; 4] = ["abliterat", "uncensor", "decensor", "heretic"];

/// A model file name carries an [`UNCENSORED_MARKS`] word. A stock build
/// (a plain Hermes 4, Qwen or Gemma file) has none, so it is never uncensored.
pub fn name_says_uncensored(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    UNCENSORED_MARKS.iter().any(|w| lower.contains(w))
}

/// `file_name` is an uncensored build: a catalog row with its `abliterated`
/// record (whatever its display name says), or any file whose name carries an
/// uncensored mark. The single source of truth for what may answer an 18+
/// turn.
pub fn file_is_uncensored(file_name: &str) -> bool {
    local_models()
        .iter()
        .find(|m| m.matches_entry_file(file_name))
        .is_some_and(LocalModel::uncensored)
        || name_says_uncensored(file_name)
}

/// A catalog id; an older install (a Qwen 2.5 or stock Gemma 4 id) finds
/// nothing and loads by file.
pub fn model_by_id(id: &str) -> Option<&'static LocalModel> {
    local_models().iter().find(|m| m.id == id)
}

/// The standard models: what you chat with, the ones the chat cap counts.
pub fn standard_models() -> impl Iterator<Item = &'static LocalModel> {
    standard_models_in(local_models())
}

/// Standard (`chat`) models inside `catalog`.
pub fn standard_models_in(catalog: &[LocalModel]) -> impl Iterator<Item = &LocalModel> {
    catalog.iter().filter(|m| counts_toward_cap(m))
}

/// Optional nonstandard (`big`) models that live outside [`STANDARD_MODEL_CAP`].
pub fn big_models() -> impl Iterator<Item = &'static LocalModel> {
    big_models_in(local_models())
}

/// Optional nonstandard (`big`) models inside `catalog`.
pub fn big_models_in(catalog: &[LocalModel]) -> impl Iterator<Item = &LocalModel> {
    catalog.iter().filter(|m| m.kind == ModelKind::Big)
}

/// Only [`ModelKind::Chat`] rows use up the cap; [`ModelKind::Big`], drafters,
/// projectors, image, voice and the rest don't.
pub fn counts_toward_cap(m: &LocalModel) -> bool {
    m.kind == ModelKind::Chat
}

/// Free disk kept spare after a download.
pub const DISK_HEADROOM_MB: u64 = 2_048;

/// Total download size (MiB): sum of shard bytes (rounded up to MiB) when
/// `shards` is non-empty, else `m.download_mb`.
pub fn total_download_mb(m: &LocalModel) -> u64 {
    if m.shards.is_empty() {
        m.download_mb
    } else {
        m.shards
            .iter()
            .map(|s| s.bytes)
            .sum::<u64>()
            .div_ceil(1_024 * 1_024)
    }
}

/// Free disk a model needs: its download (or shard sum) plus headroom.
pub fn disk_needed_mb(m: &LocalModel) -> u64 {
    total_download_mb(m) + DISK_HEADROOM_MB
}

/// Uploader organizations/accounts trusted for new catalog rows (`kind = "big"`
/// or added after catalog version 8).
pub const TRUSTED_UPLOADERS: &[&str] = &[
    "Qwen",
    "unsloth",
    "AtomicChat",
    "huihui-ai",
    "mradermacher",
    "bartowski",
    "ISTA-DASLab",
    "llmfan46",
    "TrevorJS",
    "ggml-org",
    "IsValorum",
    "meta-models",
    "mistralai",
];

/// Validate that every new row (`kind == Big`, `added_after >= 8`, or in a
/// catalog with `catalog_version >= 9`) not in `grandfathered` uses a repo
/// owner and optional `uploader` in [`TRUSTED_UPLOADERS`].
pub fn validate_trusted_uploaders(
    models: &[LocalModel],
    catalog_version: u32,
    grandfathered: &[&str],
) -> Result<(), String> {
    let is_allowed = |name: &str| {
        TRUSTED_UPLOADERS
            .iter()
            .any(|u| u.eq_ignore_ascii_case(name))
    };
    for m in models {
        if grandfathered.contains(&m.id) {
            continue;
        }
        let is_new = m.kind == ModelKind::Big
            || m.added_after.is_some_and(|v| v >= 8)
            || catalog_version >= 9;
        if !is_new {
            continue;
        }
        let repo_owner = m.repo.split('/').next().unwrap_or("");
        if !is_allowed(repo_owner) {
            return Err(format!(
                "{}: repo owner '{repo_owner}' is outside TRUSTED_UPLOADERS",
                m.id
            ));
        }
        if let Some(uploader) = m.uploader
            && !is_allowed(uploader)
        {
            return Err(format!(
                "{}: uploader '{uploader}' is outside TRUSTED_UPLOADERS",
                m.id
            ));
        }
    }
    Ok(())
}

/// The tier default for this machine: the picker's pre-selected model, or none
/// (T0, cloud only).
pub fn suggest(hw: &Hardware) -> Option<&'static LocalModel> {
    suggest_for(hw, CpuSimd::detect())
}

pub fn suggest_for(hw: &Hardware, simd: CpuSimd) -> Option<&'static LocalModel> {
    local_picker::preselected(&Profile::from_hardware(hw, simd))
}

/// Under 8 GB of RAM and no 4 GB GPU: the router's downshift ladder runs one tier lower.
pub fn low_end(hw: &Hardware) -> bool {
    hw.ram_mb < 8_192 && hw.vram_mb < 4_096
}

/// `4680` → "4.7 GB"; under 1 GB in MB.
pub fn size_label(mb: u64) -> String {
    if mb < 1_024 {
        return format!("{mb} MB");
    }
    let tenths = (mb * 10 + 512) / 1_024;
    if tenths.is_multiple_of(10) {
        format!("{} GB", tenths / 10)
    } else {
        format!("{}.{} GB", tenths / 10, tenths % 10)
    }
}

/// "NVIDIA GeForce RTX 4070 (12 GB), 32 GB RAM, 220 GB free".
pub fn hardware_line(hw: &Hardware) -> String {
    let gpu = if hw.gpu.trim().is_empty() {
        "No GPU found".to_string()
    } else if hw.vram_mb > 0 {
        format!("{} ({})", hw.gpu.trim(), size_label(hw.vram_mb))
    } else {
        hw.gpu.trim().to_string()
    };
    let ram = if hw.ram_mb > 0 {
        format!("{} RAM", size_label(hw.ram_mb))
    } else {
        "RAM unknown".into()
    };
    let disk = if hw.free_disk_mb > 0 {
        format!("{} free", size_label(hw.free_disk_mb))
    } else {
        "free disk unknown".into()
    };
    format!("{gpu}, {ram}, {disk}")
}

/// What the wizard suggests, with the download size and the disk it needs.
pub fn suggestion_line(hw: &Hardware) -> String {
    suggestion_line_for(hw, CpuSimd::detect())
}

pub fn suggestion_line_for(hw: &Hardware, simd: CpuSimd) -> String {
    if simd == CpuSimd::NoAvx {
        return format!("This CPU has no AVX, so no on-device model can run here. {product} uses the cloud; you can skip this.", product = crate::brand::product_name());
    }
    match suggest_for(hw, simd) {
        Some(m) => format!(
            "{} fits this machine: a {} download that needs {} free.",
            m.name,
            size_label(m.download_mb),
            size_label(disk_needed_mb(m))
        ),
        None => match local_picker::smallest() {
            Some(small) => format!(
                "No on-device model fits this machine. The smallest needs {} of RAM and {} free. You can skip this.",
                size_label(small.min_budget.cpu.unwrap_or(0) + local_picker::SYSTEM_RESERVE_MB),
                size_label(disk_needed_mb(small))
            ),
            None => "No on-device model fits this machine. You can skip this.".into(),
        },
    }
}

/// `MemTotal:  16314252 kB` in `/proc/meminfo` → MB.
pub fn parse_meminfo(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1_024)
}

/// `nvidia-smi --query-gpu=name,memory.total --format=csv,noheader,nounits`:
/// the first GPU's name and VRAM in MB.
pub fn parse_nvidia_smi(text: &str) -> Option<(String, u64)> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let (name, mb) = line.rsplit_once(',')?;
    let mb: u64 = mb.trim().parse().ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| (name.to_string(), mb))
}

/// `df -Pk <dir>`: the Available column of the data row, in MB.
pub fn parse_df_avail_mb(text: &str) -> Option<u64> {
    let row = text.lines().skip(1).find(|l| !l.trim().is_empty())?;
    let kb: u64 = row.split_whitespace().nth(3)?.parse().ok()?;
    Some(kb / 1_024)
}

/// `sysctl -n hw.memsize` (bytes) → MB.
pub fn parse_memsize_bytes(text: &str) -> Option<u64> {
    text.trim().parse::<u64>().ok().map(|b| b / (1_024 * 1_024))
}

/// Linux DRM `mem_info_vram_total` (bytes as a decimal string) → MB.
///
/// Used for AMD (and other DRM) GPUs when `nvidia-smi` is missing.
pub fn parse_drm_vram_total_bytes(text: &str) -> Option<u64> {
    let bytes: u64 = text.trim().parse().ok()?;
    (bytes > 0).then_some(bytes / (1_024 * 1_024))
}

/// Best VRAM MB from several DRM `mem_info_vram_total` file bodies (one per card).
pub fn max_drm_vram_mb(files: &[&str]) -> Option<u64> {
    files
        .iter()
        .filter_map(|t| parse_drm_vram_total_bytes(t))
        .max()
}

/// Windows DXGI / CIM CSV: `Name,DedicatedVideoMemory` (bytes) → (name, MB).
///
/// First row with a positive dedicated size wins (same shape as `nvidia-smi` CSV).
pub fn parse_dxgi_dedicated_mb(text: &str) -> Option<(String, u64)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.to_ascii_lowercase().starts_with("name") {
                return None;
            }
            let (name, mem) = line.rsplit_once(',')?;
            let name = name.trim().trim_matches('"');
            let bytes = mem.trim().trim_matches('"').parse::<u64>().ok()?;
            let mb = bytes / (1_024 * 1_024);
            if mb == 0 || name.is_empty() {
                return None;
            }
            Some((name.to_string(), mb))
        })
        .max_by_key(|(_, mb)| *mb)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(gpu: &str, vram_mb: u64, ram_mb: u64, free_disk_mb: u64) -> Hardware {
        Hardware {
            gpu: gpu.into(),
            vram_mb,
            ram_mb,
            free_disk_mb,
            disk_kind: crate::local_profile::DiskKind::Unknown,
            ram_speed_mhz: None,
        }
    }

    #[test]
    fn a_stock_hermes_4_file_is_not_uncensored_and_abliterated_builds_are() {
        assert!(!file_is_uncensored("Hermes-4-14B-Q4_K_M.gguf"));
        assert!(!file_is_uncensored("NousResearch-Hermes-4-14B.Q8_0.gguf"));
        assert!(!file_is_uncensored("gemma-3-12b-it-Q4_K_M.gguf"));
        assert!(file_is_uncensored(
            "Hermes-4-14B-BF16-abliterated.Q4_K_M.gguf"
        ));
        assert!(file_is_uncensored("Qwen3-14B-Uncensored.Q4_K_M.gguf"));
        assert!(file_is_uncensored("some-model-heretic-Q4_K_M.gguf"));
        assert!(file_is_uncensored("Llama-3-8B-decensored.gguf"));
    }

    #[test]
    fn the_catalog_row_named_hermes_4_14b_is_the_abliterated_build() {
        let m = model_by_id("nous-hermes4-14b-abliterated-q4_k_m").expect("catalog row");
        assert_eq!(m.file, "Hermes-4-14B-BF16-abliterated.Q4_K_M.gguf");
        assert!(m.uncensored());
        assert!(file_is_uncensored(m.file));
        assert!(
            m.name.to_ascii_lowercase().contains("abliterated"),
            "the display name must say it is the abliterated build: {}",
            m.name
        );
    }

    #[test]
    fn every_catalog_chat_model_counts_as_uncensored() {
        // Official publisher stock keeps safety training; every other
        // standard chat row is an uncensored build.
        for m in standard_models().filter(|m| !is_official_build(m)) {
            assert!(file_is_uncensored(m.file), "{}", m.id);
        }
        assert!(is_official_build(
            model_by_id("muse-glimmer-1.5-30b-q4_k").unwrap()
        ));
        for id in [
            "nvidia-nemotron3.5-lightning-30b-a3b-q4_0",
            "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
            "qwen2.5-coder-7b-instruct-q4_k_m",
            "devstral-small2-24b-q4_k_m",
            "mistral-ministral3-14b-reasoning-q4_k_m",
            "mistral-ministral3-8b-reasoning-q4_k_m",
        ] {
            let m = model_by_id(id).unwrap();
            assert!(is_official_build(m), "{id}");
            assert!(!m.uncensored(), "{id}");
            assert!(!m.uncensored, "{id}");
            assert!(!file_is_uncensored(m.file), "{id}");
        }
    }

    #[test]
    fn refusal_routing_keeps_dedicated_uncensored_rows_and_skips_official_stock() {
        const KEPT: &[&str] = &[
            "gemma-4-e2b-it-abliterated-q4_k",
            "gemma-4-e4b-it-abliterated-q4_k",
            "nous-hermes4-14b-abliterated-q4_k_m",
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            "hermes-4.3-36b-heretic-i1-iq4_xs",
            "qwen4-35b-a3b-uncensored-q4_k_m",
        ];
        const DEDICATED: &[&str] = &[
            "gemma-4-e2b-it-abliterated-q4_k",
            "gemma-4-e4b-it-abliterated-q4_k",
            "nous-hermes4-14b-abliterated-q4_k_m",
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            "hermes-4.3-36b-heretic-i1-iq4_xs",
            "qwen4-35b-a3b-uncensored-q4_k_m",
        ];
        const OFFICIAL: &[&str] = &[
            "nvidia-nemotron3.5-lightning-30b-a3b-q4_0",
            "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
            "qwen2.5-coder-7b-instruct-q4_k_m",
            "devstral-small2-24b-q4_k_m",
            "mistral-ministral3-14b-reasoning-q4_k_m",
            "mistral-ministral3-8b-reasoning-q4_k_m",
        ];
        for id in KEPT {
            let m = model_by_id(id).unwrap_or_else(|| panic!("missing kept {id}"));
            assert!(m.abliterated.is_some(), "{id}");
            assert!(file_is_uncensored(m.file), "{id}");
        }
        for id in DEDICATED {
            let m = model_by_id(id).unwrap();
            assert!(
                m.uncensored,
                "{id} stays a dedicated uncensored route target"
            );
        }
        for id in OFFICIAL {
            let m = model_by_id(id).unwrap_or_else(|| panic!("missing official {id}"));
            assert!(!m.uncensored, "{id} must not be an uncensored route target");
            assert!(m.abliterated.is_none(), "{id}");
            assert!(!file_is_uncensored(m.file), "{id}");
            assert!(is_official_build(m), "{id}");
        }
        let tagged: Vec<_> = local_models()
            .iter()
            .filter(|m| m.is_chat() && m.uncensored)
            .map(|m| m.id)
            .collect();
        for id in OFFICIAL {
            assert!(!tagged.contains(id), "{id} leaked into uncensored fallback");
        }
        for id in DEDICATED {
            assert!(tagged.contains(id), "{id} missing from uncensored fallback");
        }
    }

    #[test]
    fn every_chat_model_ships_with_a_profile() {
        for m in standard_models() {
            let p = m.profile;
            let ctx = p
                .ctx_max
                .unwrap_or_else(|| panic!("{} has no ctx_max", m.id));
            assert!(
                ctx >= m.ctx_default,
                "{} trained window under its default",
                m.id
            );
            if m.run_mb <= 20_000 {
                assert!(p.tok_s_tier.t4.is_some(), "{} fits a 24 GB card", m.id);
            }
            // Speeds rise with the tier, and a tier it fits implies every bigger one.
            let tiers = [
                p.tok_s_tier.t1,
                p.tok_s_tier.t2,
                p.tok_s_tier.t3,
                p.tok_s_tier.t4,
            ];
            for pair in tiers.windows(2) {
                if let Some(low) = pair[0] {
                    assert!(
                        pair[1].is_some_and(|high| high > low),
                        "{}: {tiers:?}",
                        m.id
                    );
                }
            }
            if p.gaming_safe {
                assert!(
                    m.run_mb <= 4_608,
                    "{} is too heavy to share with a game",
                    m.id
                );
            }
            assert!(
                !m.best_for.is_empty() && m.why.is_some(),
                "{}: selection metadata required",
                m.id
            );
            assert!(
                matches!(m.speed_tier, Some("instant" | "fast" | "standard" | "slow")),
                "{}: speed_tier {:?}",
                m.id,
                m.speed_tier
            );
        }
        assert!(
            standard_models().any(|m| m.profile.gaming_safe && !m.optional),
            "a game always has a recommended model to swap to"
        );
        // Dedicated uncensored route subset: tagged, and never every chat/big row.
        let chat_rows: Vec<_> = local_models().iter().filter(|m| m.is_chat()).collect();
        let tagged: Vec<_> = chat_rows.iter().copied().filter(|m| m.uncensored).collect();
        assert!(
            !tagged.is_empty() && tagged.len() < chat_rows.len(),
            "uncensored route tag must be a dedicated subset, got {} of {}",
            tagged.len(),
            chat_rows.len()
        );
        assert!(
            tagged.iter().all(|m| m.abliterated.is_some()),
            "uncensored route targets must be abliterated builds"
        );
        assert!(
            !chat_rows
                .iter()
                .any(|m| m.uncensored && use_case(m.id) == UseCase::Coding),
            "coding specialists are not uncensored route targets"
        );
        assert_eq!(
            model_by_id("gemma-4-e2b-it-abliterated-q4_k").map(|m| m.tools()),
            Some(true)
        );
    }

    #[test]
    fn the_catalog_stays_inside_12_standard_chat_models_and_checks_big_rows() {
        let all = local_models();
        assert_eq!(all.len(), 51, "catalog parsed");
        // Literal floor: count() == CAP alone would pass for any matching pair.
        assert_eq!(STANDARD_MODEL_CAP, 12);
        let chat: Vec<_> = standard_models().map(|m| m.id).collect();
        assert_eq!(chat.len(), 12, "exactly twelve standard chat models");
        assert_eq!(
            chat.len(),
            STANDARD_MODEL_CAP,
            "the big, drafter, speech, picture and guard models don't count"
        );
        // Every uncensored model that writes replies (`chat`, `big`,
        // `drafter`) is abliterated or Heretic; a speech or image model only
        // reads or draws. Exceptions: publisher stock (Qwen4 draft heads,
        // Meta Muse Glimmer 1.5, official coding rows, official Ministral
        // 3 8B and 14B Reasoning).
        const OFFICIAL_STOCK: &[&str] = &[
            "qwen3.6-35b-a3b-cad-ud-q4_k_m",
            "qwen3.6-35b-a3b-cad-ud-iq3_s",
            "qwen3.5-9b-cad-q4_k_m",
            "qwen3-vl-8b-instruct-cad-q4_k_m",
            "nvidia-nemotron3.5-lightning-30b-a3b-q4_0",
            "nvidia-nemotron3.5-lightning-30b-a3b-mtp",
            "qwen4-35b-a3b-mtp",
            "muse-glimmer-1.5-30b-q4_k",
            "muse-glimmer-1.5-30b-dflash",
            "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
            "qwen2.5-coder-7b-instruct-q4_k_m",
            "devstral-small2-24b-q4_k_m",
            "mistral-ministral3-14b-reasoning-q4_k_m",
            "mistral-ministral3-8b-reasoning-q4_k_m",
            "qwen3-coder-next-80b-a3b-q4_k_m",
            "qwen3-coder-next-80b-a3b-iq4_xs",
            "qwen3-coder-next-80b-a3b-ud-iq4_xs",
            "qwen3-coder-30b-a3b-instruct-q4_k_m",
            "qwen3-4b-q4_k_m",
            "qwen2.5-coder-3b-instruct-q4_k_m",
            "nanbeige4.3-33b-q4_k_m",
            "nanbeige4.3-33b-iq4_xs",
            "qwen2.5-coder-14b-instruct-q4_k_m",
        ];
        for m in all.iter().filter(|m| {
            matches!(
                m.kind,
                ModelKind::Chat | ModelKind::Big | ModelKind::Drafter
            )
        }) {
            // No row claims vision: a picture is read only once the
            // projector is on disk, and the router loads it then.
            assert!(!m.badges.contains(&"vision"), "{}", m.id);
            if OFFICIAL_STOCK.contains(&m.id) {
                assert!(m.abliterated.is_none(), "{}", m.id);
                let want = match m.id {
                    "muse-glimmer-1.5-30b-q4_k" | "muse-glimmer-1.5-30b-dflash" => "meta-models",
                    "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"
                    | "qwen2.5-coder-7b-instruct-q4_k_m"
                    | "nanbeige4.3-33b-q4_k_m"
                    | "nanbeige4.3-33b-iq4_xs"
                    | "qwen2.5-coder-14b-instruct-q4_k_m" => "bartowski",
                    "qwen4-35b-a3b-mtp"
                    | "nvidia-nemotron3.5-lightning-30b-a3b-q4_0"
                    | "nvidia-nemotron3.5-lightning-30b-a3b-mtp" => "ggml-org",
                    "qwen3-vl-8b-instruct-cad-q4_k_m" => "Qwen",
                    "qwen3.6-35b-a3b-cad-ud-q4_k_m"
                    | "qwen3.6-35b-a3b-cad-ud-iq3_s"
                    | "qwen3.5-9b-cad-q4_k_m" => "unsloth",
                    "devstral-small2-24b-q4_k_m"
                    | "qwen3-coder-next-80b-a3b-q4_k_m"
                    | "qwen3-coder-next-80b-a3b-iq4_xs"
                    | "qwen3-coder-next-80b-a3b-ud-iq4_xs"
                    | "qwen3-coder-30b-a3b-instruct-q4_k_m"
                    | "qwen3-4b-q4_k_m"
                    | "qwen2.5-coder-3b-instruct-q4_k_m" => "unsloth",
                    "mistral-ministral3-14b-reasoning-q4_k_m"
                    | "mistral-ministral3-8b-reasoning-q4_k_m" => "mistralai",
                    other => panic!("unexpected official stock id {other}"),
                };
                assert_eq!(m.uploader, Some(want), "{}", m.id);
                continue;
            }
            let a = m
                .abliterated
                .unwrap_or_else(|| panic!("{} must be an uncensored build", m.id));
            assert!(
                matches!(a.method, "abliteration" | "heretic"),
                "{}: {}",
                m.id,
                a.method
            );
        }
        // Any explicit `disk_mb` must stay in lockstep with `total_download_mb`.
        for m in all.iter() {
            if let Some(disk_mb) = m.disk_mb {
                assert_eq!(
                    disk_mb,
                    total_download_mb(m),
                    "{}: disk_mb drifted from total_download_mb",
                    m.id
                );
            }
        }
        // The defaults stay huihui-ai's Gemma 4 builds.
        for m in all.iter().filter(|m| m.is_chat() && !m.optional) {
            assert_eq!(m.abliterated.map(|a| a.by), Some("huihui-ai"), "{}", m.id);
        }
        // Chat rows run biggest first (the picker and the step-down read them
        // in order).
        let sizes: Vec<u64> = all
            .iter()
            .filter(|m| m.is_chat())
            .map(|m| m.run_mb)
            .collect();
        assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "{sizes:?}");
        // Every drafter names the chat model it drafts for, and that model
        // names it back.
        for d in all.iter().filter(|m| m.kind == ModelKind::Drafter) {
            let t = model_by_id(d.pairs_with.unwrap()).unwrap();
            assert_eq!(t.drafter, Some(d.id), "{}", d.id);
        }
        // Every drafter a chat row names is in the catalog.
        for m in all.iter().filter(|m| m.is_chat()) {
            if let Some(d) = m.drafter {
                assert!(
                    model_by_id(d).is_some_and(|d| d.kind == ModelKind::Drafter),
                    "{d}"
                );
            }
        }
        // Every projector names the chat model it reads pictures for, and
        // that model names it back.
        let projectors: Vec<_> = all
            .iter()
            .filter(|m| m.kind == ModelKind::VisionProjector)
            .collect();
        assert_eq!(projectors.len(), 11);
        for v in &projectors {
            let t = model_by_id(v.pairs_with.unwrap()).unwrap();
            assert_eq!(t.projector, Some(v.id), "{}", v.id);
            // Pinned by hash and exact size, which the launcher checks.
            assert_eq!(v.sha256.len(), 64, "{}", v.id);
            let mb = v.bytes.unwrap().div_ceil(1 << 20);
            assert!(mb.abs_diff(v.download_mb) <= 1, "{}: {mb} MB", v.id);
            // Gemma repos share `mmproj-model-bf16.gguf`; Unsloth ships
            // `mmproj-BF16.gguf`. Muse and Ministral ship their own names.
            if v.id.starts_with("gemma-") {
                assert_eq!(v.remote_name(), "mmproj-model-bf16.gguf", "{}", v.id);
            } else if v.id == "devstral-small2-24b-mmproj" {
                assert_eq!(v.remote_name(), "mmproj-BF16.gguf", "{}", v.id);
            } else if v.id.starts_with("qwen3.6-") || v.id.starts_with("qwen3.5-") {
                assert_eq!(v.remote_name(), "mmproj-F16.gguf", "{}", v.id);
            } else if v.id.starts_with("qwen3-vl-8b-instruct-cad-") {
                assert_eq!(
                    v.remote_name(),
                    "mmproj-Qwen3VL-8B-Instruct-F16.gguf",
                    "{}",
                    v.id
                );
            } else if v.id == "mistral-ministral3-14b-reasoning-mmproj" {
                assert_eq!(
                    v.remote_name(),
                    "Ministral-3-14B-Reasoning-2512-BF16-mmproj.gguf",
                    "{}",
                    v.id
                );
            } else if v.id == "mistral-ministral3-8b-reasoning-mmproj" {
                assert_eq!(
                    v.remote_name(),
                    "Ministral-3-8B-Reasoning-2512-BF16-mmproj.gguf",
                    "{}",
                    v.id
                );
            } else {
                assert_eq!(v.remote_name(), v.file, "{}", v.id);
            }
            // Every folder scan skips a file led by `mmproj`.
            assert!(v.file.starts_with("mmproj-"), "{}", v.file);
        }
        // Every projector a chat row names is in the catalog, under a file
        // of its own.
        for m in all.iter().filter(|m| m.is_chat()) {
            if let Some(v) = m.projector {
                let v = model_by_id(v).unwrap_or_else(|| panic!("{v}"));
                assert_eq!(v.kind, ModelKind::VisionProjector, "{}", v.id);
                assert_eq!(v.pairs_with, Some(m.id), "{}", v.id);
                assert_eq!(
                    all.iter().filter(|o| o.file == v.file).count(),
                    1,
                    "{}",
                    v.file
                );
            }
        }
        assert_eq!(
            model_by_id("gemma-4-e2b-it-abliterated-q4_k").and_then(|m| m.projector),
            Some("gemma-4-e2b-it-abliterated-mmproj")
        );
    }

    #[test]
    fn every_row_names_a_job_and_the_coding_and_video_rows_are_pinned() {
        let text = include_str!("../data/local_catalog.toml");
        for block in text.split("[[model]]").skip(1) {
            let id = block
                .lines()
                .find_map(|line| {
                    line.strip_prefix("id = \"")
                        .map(|rest| rest.trim_end_matches('"'))
                })
                .expect("id");
            let head = block.split("[[model.parts]]").next().unwrap();
            assert!(head.contains("use_case = \""), "{id} has no job");
        }
        assert!(model_by_id("bytedance-seed-oss-36b-heretic-q4_k_m").is_none());
        assert!(model_by_id("allenai-olmo3-7b-instruct-heretic-q4_k_s").is_none());
        assert!(model_by_id("hf-smollm3-3b-heretic-q4_k_m").is_none());
        assert_eq!(
            model_by_id("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m").map(|m| {
                (
                    m.tier,
                    m.optional,
                    m.sha256,
                    use_case(m.id),
                    m.abliterated.is_none(),
                )
            }),
            Some((
                "T4",
                true,
                "03a38c83897fe361cd2f30dd0e53c86dcbe76049191f590ef5c2ab279415501a",
                UseCase::Coding,
                true,
            ))
        );
        assert_eq!(
            model_by_id("devstral-small2-24b-q4_k_m").map(|m| {
                (
                    m.tier,
                    m.sha256,
                    m.ctx_default,
                    use_case(m.id),
                    m.abliterated.is_none(),
                )
            }),
            Some((
                "T3",
                "d14ba9edee1bb4c4996a726deb81e49ae81800a3216f0774634238c380aee496",
                16_384,
                UseCase::Coding,
                true,
            ))
        );
        assert_eq!(
            model_by_id("devstral-small2-24b-q4_k_m").and_then(|m| m.projector),
            Some("devstral-small2-24b-mmproj")
        );
        assert_eq!(
            model_by_id("devstral-small2-24b-mmproj").map(|m| (m.sha256, m.remote_name())),
            Some((
                "7fbd63a14ed6642370f7a8c276fdb3c1061f3349468dc7bb3a0a9e803e70926b",
                "mmproj-BF16.gguf",
            ))
        );
        assert_eq!(
            model_by_id("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m").map(|m| m.ctx_default),
            Some(32_768)
        );
        // AC-3: Muse 1.5 (official Meta GGUF) and Hermes stay in the catalog.
        let muse = model_by_id("muse-glimmer-1.5-30b-q4_k").unwrap();
        assert_eq!(muse.kind, ModelKind::Chat);
        assert_eq!(
            muse.sha256,
            "ded20b3bb3e98b9872a53e6e4c59b4b2e4c77d793c9559ac5c534d415addeb91"
        );
        assert_eq!(muse.download_mb, 14_959);
        assert_eq!(muse.drafter, Some("muse-glimmer-1.5-30b-dflash"));
        assert_eq!(muse.projector, Some("muse-glimmer-1.5-30b-mmproj"));
        assert_eq!(muse.uploader, Some("meta-models"));
        assert!(muse.abliterated.is_none());
        assert_eq!(use_case(muse.id), UseCase::GeneralChat);
        let dflash = model_by_id("muse-glimmer-1.5-30b-dflash").unwrap();
        assert_eq!(dflash.kind, ModelKind::Drafter);
        assert_eq!(
            dflash.sha256,
            "f60ab6dee1087d830cea161e8b9aa0190fe4e1dd857a78caa892aa2664f461d2"
        );
        assert_eq!(dflash.download_mb, 1_796);
        let mmproj = model_by_id("muse-glimmer-1.5-30b-mmproj").unwrap();
        assert_eq!(mmproj.kind, ModelKind::VisionProjector);
        assert_eq!(
            mmproj.sha256,
            "7b7ccaf0d05732d42c6c41add16616086cffdf426c7c55b9460db82429da2827"
        );
        assert_eq!(mmproj.download_mb, 1_587);
        let hermes43 = model_by_id("hermes-4.3-36b-heretic-i1-iq4_xs").unwrap();
        assert_eq!(hermes43.kind, ModelKind::Chat);
        assert_eq!(
            hermes43.sha256,
            "1da8dbcb7855a2bfdd3050fd6ace24b37c394e31f79d068d35064a67110abd77"
        );
        assert_eq!(use_case(hermes43.id), UseCase::Reasoning);
        let heads = model_by_id("qwen4-35b-a3b-mtp").unwrap();
        assert_eq!(heads.kind, ModelKind::Drafter);
        assert_eq!(
            model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").and_then(|m| m.drafter),
            Some(heads.id)
        );
        assert_eq!(
            model_by_id("mistral-ministral3-8b-reasoning-q4_k_m").map(|m| (
                m.tier,
                m.sha256,
                use_case(m.id),
                m.abliterated.is_none(),
                m.projector,
            )),
            Some((
                "T2",
                "894aa3645ef8708a81dbe201c26105ce37c4c741252c89c5a78f81b49ac438c6",
                UseCase::Reasoning,
                true,
                Some("mistral-ministral3-8b-reasoning-mmproj"),
            ))
        );
        assert_eq!(
            model_by_id("qwen2.5-coder-7b-instruct-q4_k_m").map(|m| (
                m.tier,
                m.sha256,
                use_case(m.id),
                m.abliterated.is_none(),
            )),
            Some((
                "T2",
                "1664fccab734674a50763490a8c6931b70e3f2f8ec10031b54806d30e5f956b6",
                UseCase::Coding,
                true,
            ))
        );
        assert!(model_by_id("nvidia-nemotron3.5-bolt-e4b-heretic-q4_k_xl").is_none());
        assert!(model_by_id("ibm-granite4.2-3b-heretic-q4_k_m").is_none());
        let video = model_by_id("wan2.2-ti2v-5b-q4_k_m").unwrap();
        assert_eq!(video.kind, ModelKind::Image);
        assert!(!video.optional);
        assert_eq!(use_case(video.id), UseCase::VideoGen);
        assert_eq!(
            video.sha256,
            "95b19697b7f98e65b0a543640e9ca7b4dfec32e2a6e3731e8e10708be52655e2"
        );
        assert_eq!(video.parts.len(), 2);
        assert_eq!(
            video.parts[0].check,
            FileCheck::Sha256("eaea358bb438c5d211721a4feecc162000e3636e9cb96f51e216f1f44ebd12ce")
        );
        assert_eq!(
            video.parts[1].check,
            FileCheck::Sha256("e40321bd36b9709991dae2530eb4ac303dd168276980d3e9bc4b6e2b75fed156")
        );
        assert_eq!(
            use_case("gemma-4-26b-a4b-it-abliterated-q4_k"),
            UseCase::GeneralChat
        );
        assert_eq!(
            use_case("gemma-4-26b-a4b-it-abliterated-mmproj"),
            UseCase::Vision
        );
        assert_eq!(use_case("z-image-turbo-q4_k"), UseCase::ImageGen);
        assert_eq!(use_case("parakeet-tdt-0.6b-v3-int8"), UseCase::Voice);
        assert_eq!(
            use_case("mistral-ministral3-14b-reasoning-q4_k_m"),
            UseCase::Reasoning
        );
        let reasoner = model_by_id("mistral-ministral3-14b-reasoning-q4_k_m").unwrap();
        assert_eq!(
            reasoner.sha256,
            "fe08ca2158cd7438211ec6a4e5256d31bc980f016e3f5b635fe91fe6848d461c"
        );
        assert!(reasoner.abliterated.is_none());
        assert_eq!(
            reasoner.projector,
            Some("mistral-ministral3-14b-reasoning-mmproj")
        );
        assert_eq!(
            model_by_id("mistral-ministral3-14b-reasoning-mmproj")
                .map(|m| (m.sha256, m.remote_name())),
            Some((
                "d2be75b7f374b964656ca69e7f5b0e8a99729c0a3a9e4c163b6de01551558adb",
                "Ministral-3-14B-Reasoning-2512-BF16-mmproj.gguf",
            ))
        );
        assert!(model_by_id("qwen3-coder-30b-a3b-heretic-q4_k_m").is_none());
        assert!(model_by_id("devstral-small2-24b-abliterated-q4_k_m").is_none());
        assert!(model_by_id("mistral-ministral3-14b-reasoning-heretic-q4_k_m").is_none());
        // CUT rows stay out of the curated catalog.
        assert!(model_by_id("gpt-oss-120b-heretic-v2-mxfp4").is_none());
        assert!(model_by_id("qwen4-35b-a3b-q4_k_m").is_none());
        assert!(model_by_id("gemma-4-31b-it-abliterated-q4_k").is_none());
        assert!(model_by_id("gemma-4-12b-it-abliterated-q4_k").is_none());
    }

    #[test]
    fn specialty_models_never_count_toward_the_25() {
        let mut m = *model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
        assert!(counts_toward_cap(&m));
        for kind in [
            ModelKind::Drafter,
            ModelKind::VisionProjector,
            ModelKind::Image,
            ModelKind::ImageGuard,
            ModelKind::SpeechToText,
            ModelKind::TextToSpeech,
            ModelKind::Embed,
            ModelKind::Rerank,
            ModelKind::Ocr,
            ModelKind::Guard,
        ] {
            m.kind = kind;
            assert!(!counts_toward_cap(&m), "{kind:?}");
        }
        assert_eq!(ModelKind::Drafter.tab().label(), "Drafts");
        assert_eq!(ModelKind::TextToSpeech.tab().label(), "Voice");
        assert_eq!(ModelKind::ImageGuard.tab().label(), "Image");
        assert_eq!(ModelKind::Embed.tab().label(), "Other");
    }

    #[test]
    fn a_kind_row_and_the_older_role_row_both_parse() {
        let toml = r#"
[[model]]
id = "x-drafter"
name = "X drafter"
repo = "acme/x"
file = "x.gguf"
sha256 = "00"
download_mb = 1
quant = "Q4_K"
license = "Apache-2.0"
badges = []
tier = "T1"
route = "local:tiny"
ctx_default = 1
run_mb = 1
needs_avx2 = false
kind = "drafter"
pairs_with = "x-chat"
min_budget = {}
tok_s = { gpu = 1, unified = 1, cpu = 1 }
"#;
        let f: CatalogFile = toml::from_str(toml).expect("parses");
        let r = &f.model[0];
        assert_eq!(r.kind, Some(ModelKind::Drafter));
        assert_eq!(r.pairs_with.as_deref(), Some("x-chat"));
        let bad = toml.replace("kind = \"drafter\"", "kind = \"toaster\"");
        assert!(toml::from_str::<CatalogFile>(&bad).is_err());
    }

    #[test]
    fn a_part_needs_exactly_one_check_or_its_row_never_loads() {
        let row = |part: &str| {
            format!(
                r#"
[[model]]
id = "x-stt"
name = "X speech"
repo = "acme/x"
file = "x/encoder.onnx"
sha256 = "00"
download_mb = 1
quant = "int8"
license = "CC-BY-4.0"
badges = []
tier = "T1"
route = "local:voice"
ctx_default = 0
run_mb = 1
needs_avx2 = false
kind = "speech-to-text"
min_budget = {{}}
tok_s = {{ gpu = 0, unified = 0, cpu = 0 }}
[[model.parts]]
remote_file = "tokens.txt"
file = "x/tokens.txt"
bytes = 9
{part}
"#
            )
        };
        let load = |part: &str| {
            let f: CatalogFile = toml::from_str(&row(part)).expect("parses");
            f.model
                .into_iter()
                .filter_map(|row| to_parsed(row).map(|(model, _, _)| model))
                .collect::<Vec<_>>()
        };
        let m = load(r#"git_oid = "ab""#);
        assert_eq!(m.len(), 1);
        assert!(!m[0].is_chat());
        assert_eq!(
            m[0].parts,
            &[ModelPart {
                repo: "acme/x",
                remote_file: "tokens.txt",
                file: "x/tokens.txt",
                check: FileCheck::GitOid("ab"),
                bytes: 9,
            }]
        );
        assert_eq!(m[0].parts.len(), load(r#"sha256 = "cd""#)[0].parts.len());
        assert!(load("").is_empty(), "no check");
        assert!(
            load("sha256 = \"cd\"\ngit_oid = \"ab\"").is_empty(),
            "two checks"
        );
    }

    #[test]
    fn the_wizard_suggests_the_gemma_4_tier_default_for_its_reading() {
        let pick = |h: &Hardware| suggest_for(h, CpuSimd::Avx2).map(|m| m.name);
        assert_eq!(
            pick(&hw("NVIDIA GeForce RTX 4070", 12_282, 32_768, 225_000)),
            Some("Gemma 4 E4B")
        );
        assert_eq!(pick(&hw("", 0, 16_384, 7_105)), Some("Gemma 4 E4B"));
        // 1 MB short of the E4B's download plus headroom.
        assert_eq!(pick(&hw("", 0, 16_384, 7_104)), Some("Gemma 4 E2B"));
        // A 6 GB GPU carries the E4B on a 4 GB laptop.
        assert_eq!(
            pick(&hw(
                "NVIDIA GeForce RTX 3060 Laptop GPU",
                6_144,
                4_096,
                100_000
            )),
            Some("Gemma 4 E4B")
        );
        assert_eq!(pick(&hw("", 0, 8_192, 100_000)), Some("Gemma 4 E2B"));
        // RAM minus the 4 GB the OS keeps must hold 3 GB.
        assert_eq!(pick(&hw("", 0, 7_168, 100_000)), Some("Gemma 4 E2B"));
        assert_eq!(pick(&hw("", 0, 7_167, 100_000)), None);
        assert_eq!(pick(&hw("", 0, 65_536, 5_305)), None, "no room on disk");
        assert_eq!(pick(&Hardware::default()), None, "nothing read");
        assert_eq!(
            suggest_for(&hw("", 0, 8_192, 100_000), CpuSimd::NoAvx),
            None,
            "no AVX: cloud only"
        );
        assert_eq!(
            suggest_for(&hw("", 0, 16_384, 100_000), CpuSimd::Avx2).map(|m| (m.id, m.route)),
            Some(("gemma-4-e4b-it-abliterated-q4_k", "local:small"))
        );
        assert_eq!(
            suggest_for(&hw("", 0, 8_192, 100_000), CpuSimd::Avx2).map(|m| m.route),
            Some("local:tiny")
        );
        // An older Qwen 2.5 or stock Gemma 4 install isn't in the catalog any more.
        assert_eq!(model_by_id("qwen2.5-7b-instruct-q4_k_m"), None);
        assert_eq!(model_by_id("gemma-4-e4b-it-q4_k_m"), None);
    }

    #[test]
    fn low_end_is_under_8_gb_ram_with_no_4_gb_gpu() {
        assert!(low_end(&hw("", 0, 4_096, 0)));
        assert!(low_end(&hw("Intel UHD", 2_048, 8_191, 0)));
        assert!(!low_end(&hw("", 0, 8_192, 0)));
        assert!(!low_end(&hw("NVIDIA GeForce GTX 1650", 4_096, 4_096, 0)));
    }

    #[test]
    fn sizes_hardware_and_suggestion_read_in_plain_words() {
        assert_eq!(size_label(512), "512 MB");
        assert_eq!(size_label(1_024), "1 GB");
        assert_eq!(size_label(5_089), "5 GB");
        assert_eq!(size_label(6_728), "6.6 GB");
        assert_eq!(size_label(32_768), "32 GB");
        assert_eq!(
            hardware_line(&hw("NVIDIA GeForce RTX 4070", 12_282, 32_768, 225_280)),
            "NVIDIA GeForce RTX 4070 (12 GB), 32 GB RAM, 220 GB free"
        );
        assert_eq!(
            hardware_line(&hw("", 0, 8_192, 40_960)),
            "No GPU found, 8 GB RAM, 40 GB free"
        );
        assert_eq!(
            hardware_line(&Hardware::default()),
            "No GPU found, RAM unknown, free disk unknown"
        );
        assert_eq!(
            suggestion_line_for(&hw("", 0, 32_768, 225_280), CpuSimd::Avx2),
            "Gemma 4 E4B fits this machine: a 4.9 GB download that needs 6.9 GB free."
        );
        assert_eq!(
            suggestion_line_for(&hw("", 0, 2_048, 225_280), CpuSimd::Avx2),
            "No on-device model fits this machine. The smallest needs 7 GB of RAM and 5.2 GB free. You can skip this."
        );
        assert_eq!(
            suggestion_line_for(&hw("", 0, 32_768, 225_280), CpuSimd::NoAvx),
            "This CPU has no AVX, so no on-device model can run here. Nyx Agent uses the cloud; you can skip this."
        );
    }

    #[test]
    fn the_hardware_parsers_read_meminfo_nvidia_smi_df_and_sysctl() {
        assert_eq!(
            parse_meminfo("MemTotal:       16314252 kB\nMemFree:  1 kB\n"),
            Some(15_931)
        );
        assert_eq!(parse_meminfo("MemFree: 1 kB\n"), None);
        assert_eq!(
            parse_nvidia_smi("NVIDIA GeForce RTX 4070, 12282\nNVIDIA T400, 2048\n"),
            Some(("NVIDIA GeForce RTX 4070".into(), 12_282))
        );
        assert_eq!(parse_nvidia_smi("NVIDIA-SMI has failed\n"), None);
        assert_eq!(parse_nvidia_smi(""), None);
        let df = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n/dev/nvme0n1p2  490617784 250000000 230686720      53% /\n";
        assert_eq!(parse_df_avail_mb(df), Some(225_280));
        assert_eq!(parse_df_avail_mb("Filesystem 1024-blocks\n"), None);
        assert_eq!(parse_memsize_bytes("17179869184\n"), Some(16_384));
        assert_eq!(parse_memsize_bytes("n/a"), None);
        // RDNA4-class 16 GB as DRM bytes.
        assert_eq!(parse_drm_vram_total_bytes("17179869184\n"), Some(16_384));
        assert_eq!(parse_drm_vram_total_bytes("0\n"), None);
        assert_eq!(
            max_drm_vram_mb(&["8589934592", "17179869184", "bad"]),
            Some(16_384)
        );
        assert_eq!(
            parse_dxgi_dedicated_mb(
                "Name,DedicatedVideoMemory\n\"AMD Radeon RX 9070 XT\",17179869184\n"
            ),
            Some(("AMD Radeon RX 9070 XT".into(), 16_384))
        );
        assert_eq!(
            parse_dxgi_dedicated_mb("Name,DedicatedVideoMemory\nIntel UHD,0\n"),
            None
        );
        assert_eq!(
            parse_dxgi_dedicated_mb(
                "Name,DedicatedVideoMemory\nIntel UHD Graphics,134217728\nNVIDIA GeForce RTX 4070,12884901888\n"
            ),
            Some(("NVIDIA GeForce RTX 4070".into(), 12_288))
        );
        assert_eq!(
            parse_dxgi_dedicated_mb("Name,DedicatedVideoMemory\nAdapter,512\n"),
            None
        );
    }

    #[test]
    fn big_rows_stay_outside_the_standard_12_model_cap() {
        let (v_base, catalog) = parse_catalog(CATALOG_TOML).expect("bundled catalog loads");
        assert_eq!(v_base, 28);
        assert!(
            standard_models_in(&catalog).count() <= STANDARD_MODEL_CAP,
            "standard chat models stay within the 12-model cap"
        );
        assert_eq!(big_models_in(&catalog).count(), 14);
        for m in big_models_in(&catalog) {
            assert_eq!(m.kind, ModelKind::Big);
            assert!(m.is_chat());
            assert_eq!(m.kind.tab(), ModelTab::Chat);
            assert!(!counts_toward_cap(m));
        }

        let (v_big, big) = parse_catalog(include_str!("../data/test_catalog/big_catalog.toml"))
            .expect("test big_catalog.toml loads");
        assert_eq!(v_big, 9);
        assert_eq!(big.len(), 2);
        let mut combined = catalog;
        combined.extend(big);
        assert!(
            standard_models_in(&combined).count() <= STANDARD_MODEL_CAP,
            "standard chat models stay within the 12-model cap"
        );
        assert_eq!(big_models_in(&combined).count(), 16);
    }

    #[test]
    fn sharded_disk_needed_mb_sums_all_shards_plus_headroom() {
        let toml = r#"
version = 9

[[model]]
id = "three-shard-big"
name = "Three Shard Big"
kind = "big"
repo = "bartowski/three-shard-GGUF"
revision = "abc123"
uploader = "bartowski"
quant = "Q4_K_M"
license = "Apache 2.0"
tier = "T4"
route = "chat"
ctx_default = 8192
run_mb = 8000
mem_mb = 8000
needs_avx2 = true
min_budget = { gpu = 4096 }
tok_s = { gpu = 20, unified = 15, cpu = 8 }

[[model.shards]]
file = "s1.gguf"
sha256 = "01"
bytes = 1073741824

[[model.shards]]
file = "s2.gguf"
sha256 = "02"
bytes = 2147483648

[[model.shards]]
file = "s3.gguf"
sha256 = "03"
bytes = 3221225472
"#;
        let (_, rows) = parse_catalog(toml).expect("3-shard row parses");
        let m = &rows[0];
        assert_eq!(m.shards.len(), 3);
        assert_eq!(total_download_mb(m), 1024 + 2048 + 3072);
        assert_eq!(disk_needed_mb(m), 6144 + DISK_HEADROOM_MB);
    }

    #[test]
    fn new_rows_must_use_trusted_uploaders() {
        const GRANDFATHERED: &[&str] = &[
            "mistral-ministral3-14b-reasoning-q4_k_m",
            "mistral-ministral3-3b-heretic-drafter-q4_k_m",
            "parakeet-tdt-0.6b-v3-int8",
            "kokoro-82m-multi-lang-v1_0",
            "z-image-turbo-q4_k",
            "chroma1-hd-q4_k_m",
            "wan2.2-ti2v-5b-q4_k_m",
        ];
        assert_eq!(
            validate_trusted_uploaders(local_models(), 9, GRANDFATHERED),
            Ok(())
        );
        let (_, big_rows) =
            parse_catalog(include_str!("../data/test_catalog/big_catalog.toml")).unwrap();
        assert_eq!(
            validate_trusted_uploaders(&big_rows, 9, GRANDFATHERED),
            Ok(())
        );

        let mut bad = local_models().to_vec();
        let mut spoofed = *model_by_id("muse-glimmer-1.5-30b-q4_k").unwrap();
        spoofed.id = "bad-new-big-row";
        spoofed.kind = ModelKind::Big;
        spoofed.repo = "Meta-muse/bad-model-GGUF";
        spoofed.uploader = Some("Meta-muse");
        bad.push(spoofed);
        let err = validate_trusted_uploaders(&bad, 9, GRANDFATHERED).unwrap_err();
        assert!(
            err.contains("bad-new-big-row"),
            "expected error naming offending id, got: {err}"
        );
    }

    #[test]
    fn big_row_parses_fit_and_disk_shard() {
        let toml = r#"
version = 9

[[model]]
id = "big-fit-test"
name = "Big Fit Test"
kind = "big"
repo = "unsloth/test-GGUF"
revision = "abc123"
uploader = "unsloth"
quant = "Q4_K_M"
license = "Apache-2.0"
tier = "T4"
route = "chat"
ctx_default = 16384
run_mb = 8000
mem_mb = 8000
needs_avx2 = true
fit = true
optional = false
min_budget = { gpu = 8192 }
tok_s = { gpu = 20, unified = 15, cpu = 8 }

[model.abliterated]
by = "unsloth"
method = "heretic"

[[model.shards]]
file = "m-00001.gguf"
sha256 = "01"
bytes = 1073741824
place = "mem"

[[model.shards]]
file = "m-ple.gguf"
sha256 = "02"
bytes = 2147483648
place = "disk"
"#;
        let (_, rows) = parse_catalog(toml).expect("parses");
        let m = &rows[0];
        assert!(m.fit);
        assert_eq!(m.disk_shard().map(|s| s.file), Some("m-ple.gguf"));
    }

    #[test]
    fn s6_big_catalog_rows_pin_shards_build_and_trusted_uploaders() {
        // Flash-Next was curated out.
        assert!(model_by_id("qwen3.8-flash-next-abliterated-iq4_xs").is_none());
        assert!(model_by_id("qwen3.5-0.8b-heretic-drafter-q4_k_m").is_none());

        // AC-2: curated Big rows stay outside STANDARD_MODEL_CAP and pass TRUSTED_UPLOADERS.
        assert_eq!(STANDARD_MODEL_CAP, 12);
        assert_eq!(standard_models().count(), 12);
        assert_eq!(standard_models().count(), STANDARD_MODEL_CAP);
        assert_eq!(big_models().count(), 14);
        for big in big_models() {
            assert!(big.optional, "{} must stay optional", big.id);
            let owner = big.repo.split('/').next().unwrap_or("");
            assert!(
                TRUSTED_UPLOADERS
                    .iter()
                    .any(|u| u.eq_ignore_ascii_case(owner)),
                "{} owner {owner} not in TRUSTED_UPLOADERS",
                big.id
            );
            if let Some(up) = big.uploader {
                assert!(
                    TRUSTED_UPLOADERS.iter().any(|u| u.eq_ignore_ascii_case(up)),
                    "{} uploader {up} not in TRUSTED_UPLOADERS",
                    big.id
                );
            }
        }

        // The uncensored Qwen4-35B-A3B is one pinned AtomicChat build, an
        // optional pool candidate that no lineup preselects.
        let q4u = model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").expect("uncensored qwen4 row");
        assert_eq!(q4u.kind, ModelKind::Big);
        assert_eq!(q4u.repo, "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF");
        assert_eq!(
            q4u.revision,
            Some("95e7771c7eddf10c46201b6f425bf03d353b175c")
        );
        // Two parts, both counted in memory: a "disk" part would launch with `--ple`.
        let parts: Vec<_> = q4u
            .shards
            .iter()
            .map(|s| (s.file, s.sha256, s.bytes, s.place))
            .collect();
        assert_eq!(
            parts,
            [
                (
                    "Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00001-of-00002.gguf",
                    "783b5d4598a9ee4f171f9a5d72396ec992c4f76d076c804d22f149a438d9aace",
                    24_496_398_624,
                    ShardPlace::Mem,
                ),
                (
                    "Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00002-of-00002.gguf",
                    "4efe6316660dd33f098820555c7f94b5c4d8c895421185b228314be08c8fd651",
                    14_080_315_584,
                    ShardPlace::Mem,
                ),
            ]
        );
        assert_eq!(q4u.download_mb, 36_790);
        assert_eq!(q4u.min_llama_build, Some(12_969));
        assert_eq!(q4u.drafter, Some("qwen4-35b-a3b-mtp"));
        assert_eq!(q4u.abliterated.map(|a| a.by), Some("AtomicChat"));
        assert_eq!(q4u.evidence, Evidence::Published);
        assert!(q4u.optional);

        // AC-3: Muse 1.5 official Meta GGUF + Hermes stay in the catalog.
        assert_eq!(
            model_by_id("muse-glimmer-1.5-30b-q4_k").map(|m| m.repo),
            Some("meta-models/Muse-Glimmer-1.5-30B-GGUF")
        );
        assert!(model_by_id("muse-glimmer-30b-heretic-q4_k_m").is_none());
        assert_eq!(
            model_by_id("hermes-4.3-36b-heretic-i1-iq4_xs").map(|m| m.repo),
            Some("mradermacher/Hermes-4.3-36B-heretic-i1-GGUF")
        );
    }

    #[test]
    fn qwen4_uncensored_stays_and_official_stock_is_curated_out() {
        let un = model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").expect("uncensored row");
        assert_eq!(un.kind, ModelKind::Big);
        assert_eq!(un.min_llama_build, Some(12_969));
        assert!(un.optional);
        assert_eq!(un.license, "Apache-2.0");
        assert_eq!(un.uploader, Some("AtomicChat"));
        assert!(un.uncensored());
        assert_eq!(un.drafter, Some("qwen4-35b-a3b-mtp"));
        assert_eq!(un.sha256.len(), 64);
        assert!(model_by_id("qwen4-35b-a3b-q4_k_m").is_none());
        assert!(model_by_id("qwen4-35b-a3b-q8_0").is_none());
        assert!(model_by_id("qwen4-35b-a3b-miniplus-abliterated").is_none());
        assert!(model_by_id("qwen4-35b-a3b-mmproj").is_none());
        assert!(model_by_id("qwen4-35b-a3b-q2_k").is_none());
    }

    #[test]
    fn qwen4_mtp_pairs_with_uncensored_only() {
        let chat = "qwen4-35b-a3b-uncensored-q4_k_m";
        let mtp = "qwen4-35b-a3b-mtp";
        let m = model_by_id(chat).unwrap();
        assert_eq!((m.drafter, m.projector), (Some(mtp), None));
        let d = model_by_id(mtp).unwrap();
        assert_eq!((d.kind, d.pairs_with), (ModelKind::Drafter, Some(chat)));
        assert_eq!(d.remote_name(), "mtp-Qwen4-35B-A3B-Q4_0.gguf");
        assert_eq!(d.min_llama_build, Some(12_969));
        assert_eq!(
            d.sha256,
            "8dd9648352fd1f95c83998acac8850aa993dc24ced00209708212c1aa08a35a1"
        );
        assert!(model_by_id("qwen4-35b-a3b-miniplus-mtp").is_none());
        assert!(model_by_id("qwen4-35b-a3b-miniplus-mmproj").is_none());
    }

    #[test]
    fn qwen4_rows_download_from_their_pinned_revision() {
        assert_eq!(
            crate::model_download::download_url(model_by_id("qwen4-35b-a3b-mtp").unwrap()),
            "https://huggingface.co/ggml-org/Qwen4-35B-A3B-GGUF/resolve/06c1bf24df22f0045948928730f4ac8169a81f30/mtp-Qwen4-35B-A3B-Q4_0.gguf"
        );
        assert_eq!(
            crate::model_download::download_url(
                model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").unwrap()
            ),
            "https://huggingface.co/AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF/resolve/95e7771c7eddf10c46201b6f425bf03d353b175c/Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00001-of-00002.gguf"
        );
    }

    #[test]
    fn lightning_stock_and_its_heads_use_verified_pinned_artifacts() {
        let target = model_by_id("nvidia-nemotron3.5-lightning-30b-a3b-q4_0").unwrap();
        let draft = model_by_id(target.drafter.unwrap()).unwrap();
        let base = "https://huggingface.co/ggml-org/NVIDIA-Nemotron-3.5-Lightning-30B-A3B-GGUF/resolve/75d8aba6a80eb9481ae3802f39ed8abb06d6e2e0/";
        assert_eq!(
            crate::model_download::download_url(target),
            format!("{base}{}", target.file)
        );
        assert_eq!(
            crate::model_download::download_url(draft),
            format!("{base}{}", draft.file)
        );
        assert_eq!(
            target.sha256,
            "b09a3de2c7459c63590e23f4ddc52670d12dc7c28fd834e71cb6c917423b133b"
        );
        assert_eq!(
            draft.sha256,
            "04a4dd5c6fe79d12683be47faf186885fa1bc6930ce3eed0585d3038c1cad0f1"
        );
        assert_eq!((target.download_mb, draft.download_mb), (18_023, 1_103));
        assert_eq!(
            (target.min_llama_build, draft.min_llama_build),
            (Some(13_560), Some(13_560))
        );
        assert_eq!(draft.pairs_with, Some(target.id));
        assert_eq!(draft.kind, ModelKind::Drafter);
        assert_eq!(target.profile.ctx_max, Some(262_144));
        assert!(!target.uncensored);
        assert!(is_official_build(target));
    }

    #[test]
    fn cad_catalog_is_optional_pinned_and_vision_paired() {
        let cad: Vec<_> = local_models()
            .iter()
            .filter(|m| use_case(m.id) == UseCase::Cad3d)
            .collect();
        assert_eq!(UseCase::Cad3d.label(), "3D & CAD");
        assert_eq!(cad.len(), 4);
        assert_eq!(standard_models().count(), 12);
        assert!(!TRUSTED_UPLOADERS
            .iter()
            .any(|u| u.eq_ignore_ascii_case("prithivMLmods")));
        for m in cad {
            assert!(m.optional && m.is_chat() && !counts_toward_cap(m));
            assert!(!m.uncensored && m.abliterated.is_none());
            assert_eq!(m.license, "Apache-2.0");
            assert_eq!(m.evidence, Evidence::None);
            assert_eq!(m.revision.unwrap().len(), 40);
            assert_eq!(m.sha256.len(), 64);
            assert_eq!(m.min_llama_build, Some(13_695));
            assert!(
                m.drafter.is_none(),
                "no speculative pairing without evidence"
            );
            assert!(!m.fit, "leave placement to the measured tuner");
            let v = model_by_id(m.projector.unwrap()).unwrap();
            assert_eq!(v.kind, ModelKind::VisionProjector);
            assert_eq!(v.pairs_with, Some(m.id));
            assert_eq!(v.repo, m.repo);
            assert_eq!(v.revision, m.revision);
            assert_eq!(v.sha256.len(), 64);
            assert!(m.mem_mb.unwrap() >= m.run_mb + v.run_mb);
            assert!(m.min_budget.gpu.unwrap() >= m.mem_mb.unwrap());
            assert!(crate::model_library::good_for(m).contains("does not generate meshes"));
        }
    }

    #[test]
    fn curated_chat_and_big_ids_match_the_keep_list() {
        assert_eq!(STANDARD_MODEL_CAP, 12);
        const KEEP: &[&str] = &[
            "qwen3-coder-next-80b-a3b-q4_k_m",
            "qwen3-coder-next-80b-a3b-iq4_xs",
            "qwen3-coder-next-80b-a3b-ud-iq4_xs",
            "qwen4-35b-a3b-uncensored-q4_k_m",
            "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
            "qwen3.6-35b-a3b-cad-ud-q4_k_m",
            "nanbeige4.3-33b-q4_k_m",
            "hermes-4.3-36b-heretic-i1-iq4_xs",
            "nanbeige4.3-33b-iq4_xs",
            "qwen3-coder-30b-a3b-instruct-q4_k_m",
            "nvidia-nemotron3.5-lightning-30b-a3b-q4_0",
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            "muse-glimmer-1.5-30b-q4_k",
            "devstral-small2-24b-q4_k_m",
            "qwen3.6-35b-a3b-cad-ud-iq3_s",
            "qwen2.5-coder-14b-instruct-q4_k_m",
            "nous-hermes4-14b-abliterated-q4_k_m",
            "mistral-ministral3-14b-reasoning-q4_k_m",
            "qwen3.5-9b-cad-q4_k_m",
            "mistral-ministral3-8b-reasoning-q4_k_m",
            "qwen3-vl-8b-instruct-cad-q4_k_m",
            "gemma-4-e4b-it-abliterated-q4_k",
            "qwen2.5-coder-7b-instruct-q4_k_m",
            "gemma-4-e2b-it-abliterated-q4_k",
            "qwen3-4b-q4_k_m",
            "qwen2.5-coder-3b-instruct-q4_k_m",
        ];
        let got: Vec<&str> = local_models()
            .iter()
            .filter(|m| m.is_chat())
            .map(|m| m.id)
            .collect();
        assert_eq!(got, KEEP);
        assert_eq!(
            got.iter()
                .filter(|id| model_by_id(id).is_some_and(|m| m.kind == ModelKind::Chat))
                .count(),
            12
        );
        for id in KEEP {
            let m = model_by_id(id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(!m.repo.is_empty(), "{id}");
            assert!(!m.file.is_empty() || !m.shards.is_empty(), "{id}");
            assert_eq!(m.sha256.len(), 64, "{id}");
        }
    }
}
