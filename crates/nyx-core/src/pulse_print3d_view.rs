//! Data for Pulse's 3D Prints view and the provider requests that fetch a model.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use super::{
    contains, detect_tech, normalize, outbound_only, search_chips, value_of, Price, Provider,
    Request, SearchChip, Settings,
};
use crate::print3d::session::PrinterInUse;
use crate::pulse_models::visual::PrintTechnology;
use crate::pulse_models::{IndexedModel, ModelIndex};
use crate::pulse_sources::query_value;
use crate::update_feed::UpdateCard;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterBadge {
    pub label: String,
    /// `fits`, `suggested`, `unknown` or `too_large`.
    pub fit: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Handoff {
    /// A local file or a provider download.
    Auto,
    /// The provider does not offer a download; the user chooses the downloaded file.
    ChooseFile,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub price: String,
    pub creator: String,
    pub explanation: String,
    pub tags: Vec<String>,
    pub printers: Vec<PrinterBadge>,
    pub search_chips: Vec<SearchChip>,
    pub handoff: Handoff,
}

pub fn is_print_card(card: &UpdateCard) -> bool {
    card.pulse.print3d.is_some() || card.source_id.starts_with("model-drop:")
}

pub fn supported(name: &str) -> Option<&'static str> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    ["stl", "3mf", "obj", "glb"]
        .into_iter()
        .find(|allowed| *allowed == ext)
}

fn usable(model: &IndexedModel) -> bool {
    supported(&model.path.to_string_lossy()).is_some()
        && std::fs::symlink_metadata(&model.path).is_ok_and(|m| m.is_file())
}

/// The local index, read once for a whole Pulse page.
pub struct LocalIndex {
    pub index: ModelIndex,
    pub models: Vec<IndexedModel>,
}

impl LocalIndex {
    pub fn open(config: &Path) -> Option<Self> {
        let path = config.join(crate::pulse_models::DB_FILE);
        if !path.is_file() {
            return None;
        }
        let index = ModelIndex::open(&path).ok()?;
        let models = index.models().ok()?;
        Some(Self { index, models })
    }

    /// The downloaded file behind a local card.
    pub fn find(&self, card: &UpdateCard) -> Option<&IndexedModel> {
        if card.source_id.starts_with("model-drop:") {
            let (hash, format) = self.index.card_model(&card.source_id).ok()??;
            let name = card
                .source_id
                .strip_prefix("model-drop:")
                .unwrap_or_default();
            let same = |m: &&IndexedModel| m.hash == hash && m.format == format;
            return self
                .models
                .iter()
                .filter(same)
                .find(|m| {
                    m.path.file_name().and_then(|n| n.to_str()) == Some(name) && m.path.is_file()
                })
                .or_else(|| self.models.iter().filter(same).find(|m| m.path.is_file()))
                .or_else(|| self.models.iter().find(same));
        }
        // A discovered model is linked to a file only by an explicit handoff.
        None
    }
}

/// Printing features named by a model listing.
pub fn features(text: &str) -> Vec<String> {
    let n = normalize(text);
    let mut out = Vec::new();
    let any = |words: &[&str]| words.iter().any(|w| contains(&n, w));
    if any(&[
        "multicolor",
        "multicolour",
        "multi color",
        "multi colour",
        "multimaterial",
        "multi material",
        "cfs",
        "ams",
    ]) {
        out.push("multicolor".to_string());
    }
    let unsupported = any(&[
        "not pre supported",
        "not presupported",
        "non presupported",
        "no pre supported",
        "unsupported",
    ]);
    if !unsupported
        && any(&[
            "pre supported",
            "presupported",
            "pre supports",
            "presupports",
            "with supports",
            "supports included",
        ])
    {
        out.push("pre-supported".to_string());
    }
    out
}

fn size_of(local: &LocalIndex, model: &IndexedModel) -> Option<[f64; 3]> {
    if let Some(g) = &model.profile.geometry {
        return Some(g.bounds.extents);
    }
    if model.format == "glb" {
        let rendered = local
            .index
            .card_visual(&model.hash, &model.format)
            .ok()?
            .geometry?;
        return Some(rendered.size.map(|m| m * 1000.0));
    }
    None
}

fn badge(label: String, fit: &'static str) -> PrinterBadge {
    PrinterBadge { label, fit }
}

pub fn view(card: &UpdateCard, local: Option<&LocalIndex>, printer: &PrinterInUse) -> Option<View> {
    if !is_print_card(card) {
        return None;
    }
    let model = local.and_then(|l| l.find(card));
    let info = card.pulse.print3d.as_ref();
    let mut traits = card.pulse.traits.clone();
    let visual = match (local, model) {
        (Some(l), Some(m)) => l.index.card_visual(&m.hash, &m.format).ok(),
        _ => None,
    };
    if info.is_none() {
        if let Some(m) = model {
            let current =
                super::model_traits(&m.profile, visual.as_ref().and_then(|v| v.tags.as_ref()));
            if !current.is_empty() {
                traits = current;
            }
        }
    }

    let mut text = format!("{} {}", card.title, card.body.as_deref().unwrap_or(""));
    if let Some(m) = model {
        if let Some(name) = m.path.file_stem().and_then(|s| s.to_str()) {
            text.push(' ');
            text.push_str(name);
        }
        if let Some(meta) = &m.profile.metadata {
            for part in [&meta.title, &meta.description].into_iter().flatten() {
                text.push(' ');
                text.push_str(part);
            }
        }
    }
    if let Some(tags) = visual.as_ref().and_then(|v| v.tags.as_ref()) {
        text.push(' ');
        text.push_str(&tags.tags.join(" "));
    }
    let mut feats = features(&text);
    if let Some(info) = info {
        for f in &info.features {
            if !feats.contains(f) {
                feats.push(f.clone());
            }
        }
    }
    let multicolor = feats.iter().any(|f| f == "multicolor")
        || model
            .and_then(|m| m.profile.metadata.as_ref())
            .is_some_and(|m| m.colors.multicolor || m.colors.painted);
    let pre_supported = feats.iter().any(|f| f == "pre-supported");

    let tech = match value_of(&traits, "tech") {
        Some("fdm") => Some(PrintTechnology::Fdm),
        Some("resin") => Some(PrintTechnology::Resin),
        _ => detect_tech(&text),
    };
    let size = match (local, model) {
        (Some(l), Some(m)) => size_of(l, m),
        _ => None,
    };
    let obj = model.is_some_and(|m| m.format == "obj");

    let mut printers = Vec::new();
    if tech != Some(PrintTechnology::Resin) && (tech.is_some() || size.is_some()) {
        let [x, y, z] = printer.volume_mm;
        let mut label = if x == y && y == z {
            format!("{} FDM / {x}³", printer.name)
        } else {
            format!("{} FDM / {x} × {y} × {z}", printer.name)
        };
        if multicolor {
            label.push_str(if printer.has_cfs {
                " / CFS multicolor"
            } else {
                " / multicolor"
            });
        }
        let fit = match size {
            Some(s) if (0..3).all(|i| s[i] <= printer.volume_mm[i]) => "fits",
            Some(_) => {
                label.push_str(" / too large");
                "too_large"
            }
            None => {
                label.push_str(" / size unknown");
                "suggested"
            }
        };
        if obj {
            label.push_str(" / check OBJ units");
        }
        printers.push(badge(label, fit));
    }
    if tech == Some(PrintTechnology::Resin)
        || (tech.is_none()
            && size.is_some_and(|s| {
                let [x, y, z] = crate::pulse_models::SMALL_RESIN_BUILD_MM;
                s[2] <= z && ((s[0] <= x && s[1] <= y) || (s[0] <= y && s[1] <= x))
            }))
    {
        let mut label = String::from("Halot resin");
        let fit = match size {
            Some(s) => {
                let [x, y, z] = crate::pulse_models::SMALL_RESIN_BUILD_MM;
                if s[2] <= z && ((s[0] <= x && s[1] <= y) || (s[0] <= y && s[1] <= x)) {
                    "fits"
                } else {
                    label.push_str(" / check build volume");
                    "unknown"
                }
            }
            None => "suggested",
        };
        if pre_supported {
            label.push_str(" / pre-supported");
        } else if model
            .and_then(|m| m.profile.geometry.as_ref())
            .is_some_and(|g| g.has_overhangs)
        {
            label.push_str(" / supports may be needed");
        }
        if obj {
            label.push_str(" / check OBJ units");
        }
        printers.push(badge(label, fit));
    }
    if printers.is_empty() {
        printers.push(badge("Printer fit unknown".into(), "unknown"));
    }

    let subject = value_of(&traits, "subject").map(str::to_string);
    let explanation = match (&subject, info) {
        (Some(s), Some(_)) => format!(
            "Because you have {}",
            card.pulse
                .because
                .as_deref()
                .filter(|b| !b.trim().is_empty())
                .unwrap_or(s)
        ),
        (Some(s), None) => format!("Because you have {s}"),
        (None, _) => card
            .pulse
            .because
            .clone()
            .unwrap_or_else(|| "From your downloaded models".into()),
    };

    let mut tags: Vec<String> = Vec::new();
    for kind in ["subject", "style"] {
        if let Some(v) = value_of(&traits, kind) {
            if !tags.iter().any(|t| t == v) {
                tags.push(v.to_string());
            }
        }
    }

    let mut chips = info.map(|i| i.search_chips.clone()).unwrap_or_default();
    if chips.is_empty() {
        chips = search_chips(&traits);
    }
    if chips.is_empty() {
        let raw = model
            .and_then(|m| m.path.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or_else(|| {
                card.title
                    .strip_prefix("New model: ")
                    .unwrap_or(&card.title)
            });
        let q = normalize(raw);
        if crate::redact::is_plain_text(raw) && !q.is_empty() {
            chips = search_chips(&[format!("print3d:subject:{q}")]);
        }
    }

    let handoff = match (model, info) {
        (Some(m), _) if usable(m) => Handoff::Auto,
        (_, Some(i)) => {
            if i.price != Price::Paid
                && matches!(i.provider, Provider::Github | Provider::Thingiverse)
            {
                Handoff::Auto
            } else {
                Handoff::ChooseFile
            }
        }
        _ => Handoff::Unavailable,
    };

    Some(View {
        price: match info.map(|i| i.price) {
            Some(Price::Free) => "free",
            Some(Price::Paid) => "paid",
            Some(Price::Unknown) => "unknown",
            None => "local",
        }
        .into(),
        creator: info
            .map(|i| i.creator.clone())
            .or_else(|| {
                model
                    .and_then(|m| m.profile.metadata.as_ref())
                    .and_then(|m| m.designer.clone())
            })
            .unwrap_or_default(),
        explanation,
        tags,
        printers,
        search_chips: chips,
        handoff,
    })
}

fn host_is(url: &url::Url, domain: &str) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

fn github_repo(raw: &str) -> Option<(String, String)> {
    let url = url::Url::parse(raw).ok()?;
    if url.host_str()? != "github.com" {
        return None;
    }
    let parts: Vec<&str> = url.path_segments()?.filter(|p| !p.is_empty()).collect();
    if parts.len() != 2 {
        return None;
    }
    let ok = |p: &str| {
        p != "."
            && p != ".."
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (ok(parts[0]) && ok(parts[1])).then(|| (parts[0].to_string(), parts[1].to_string()))
}

fn digits(s: &str) -> Option<&str> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    (end > 0).then(|| &s[..end])
}

/// The official API request that lists a discovered model's files.
pub fn files_request(card: &UpdateCard, settings: &Settings) -> Result<Request, String> {
    let info = card
        .pulse
        .print3d
        .as_ref()
        .ok_or("This card is not a discovered 3D model.")?;
    let raw = card
        .citations
        .first()
        .ok_or("This model has no source link.")?;
    let page = url::Url::parse(raw).map_err(|_| "This model's source link is invalid.")?;
    let missing = || "This model's source link has no model id.".to_string();
    let mut headers = vec![("accept".to_string(), "application/json".to_string())];
    let url = match info.provider {
        Provider::Github => {
            let (owner, repo) = github_repo(raw).ok_or_else(missing)?;
            headers[0].1 = "application/vnd.github+json".into();
            format!("https://api.github.com/repos/{owner}/{repo}/git/trees/HEAD?recursive=1")
        }
        Provider::Thingiverse => {
            if !host_is(&page, "thingiverse.com") {
                return Err(missing());
            }
            let id = page
                .path()
                .split("thing:")
                .nth(1)
                .or_else(|| page.path().split("thing%3A").nth(1))
                .and_then(digits)
                .ok_or_else(missing)?;
            if settings.thingiverse_token.is_empty() {
                return Err("Add a Thingiverse token to download this model.".into());
            }
            headers.push((
                "authorization".into(),
                format!("Bearer {}", settings.thingiverse_token),
            ));
            format!("https://api.thingiverse.com/things/{id}/files")
        }
        Provider::MyMiniFactory | Provider::Cults3d => {
            return Err(format!(
                "{} does not offer this download through its API. Download the model from its page first.",
                info.provider.label()
            ));
        }
    };
    Ok(Request {
        provider: info.provider,
        url,
        headers,
        body: None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub name: String,
    pub url: String,
}

/// Choose one supported model file from a provider's file list. A file whose
/// name matches the card wins, then the shallowest path.
pub fn choose_file(card: &UpdateCard, body: &str) -> Result<RemoteFile, String> {
    let info = card
        .pulse
        .print3d
        .as_ref()
        .ok_or("This card is not a discovered 3D model.")?;
    let v: Value = serde_json::from_str(body)
        .map_err(|_| format!("{} returned an invalid file list.", info.provider.label()))?;
    let cap = crate::attach::MODEL_FILE_CAP;
    let mut candidates: Vec<(usize, RemoteFile)> = Vec::new();
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    match info.provider {
        Provider::Github => {
            let raw = card.citations.first().map(String::as_str).unwrap_or("");
            let (owner, repo) =
                github_repo(raw).ok_or("This model's source link is not a GitHub repository.")?;
            // The tree response's SHA identifies a tree, not a commit.
            let reference = "HEAD";
            for entry in v["tree"].as_array().into_iter().flatten() {
                let path = s(&entry["path"]);
                if entry["type"] != "blob"
                    || entry["mode"] == "120000"
                    || supported(&path).is_none()
                    || entry["size"].as_u64().is_some_and(|n| n == 0 || n > cap)
                {
                    continue;
                }
                let segments: Vec<&str> = path.split('/').collect();
                if segments
                    .iter()
                    .any(|p| p.is_empty() || *p == "." || *p == "..")
                {
                    continue;
                }
                let encoded = segments
                    .iter()
                    .map(|p| query_value(p))
                    .collect::<Vec<_>>()
                    .join("/");
                candidates.push((
                    segments.len(),
                    RemoteFile {
                        name: segments[segments.len() - 1].to_string(),
                        url: format!(
                            "https://raw.githubusercontent.com/{owner}/{repo}/{reference}/{encoded}"
                        ),
                    },
                ));
            }
        }
        Provider::Thingiverse => {
            for entry in v.as_array().into_iter().flatten() {
                let name = s(&entry["name"]);
                if supported(&name).is_none() || entry["size"].as_u64().is_some_and(|n| n > cap) {
                    continue;
                }
                let direct = s(&entry["direct_url"]);
                let download = s(&entry["download_url"]);
                let url = [download, direct]
                    .into_iter()
                    .find(|u| crate::update_feed::public_http_url(u) && !outbound_only(u));
                if let Some(url) = url {
                    let base = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_string();
                    candidates.push((1, RemoteFile { name: base, url }));
                }
            }
        }
        Provider::MyMiniFactory | Provider::Cults3d => {}
    }
    let title = normalize(&card.title);
    let subject = value_of(&card.pulse.traits, "subject").unwrap_or("");
    candidates.sort_by_key(|(depth, f)| {
        let stem = normalize(
            Path::new(&f.name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
        );
        let rank = if stem == title {
            0
        } else if !subject.is_empty() && contains(&stem, subject) {
            1
        } else {
            2
        };
        (rank, *depth)
    });
    candidates
        .into_iter()
        .next()
        .map(|(_, f)| f)
        .ok_or_else(|| {
            "No STL, 3MF, OBJ or GLB file under 32 MiB was found for this model.".to_string()
        })
}

/// A file name the Print Lab library accepts.
pub fn library_name(name: &str) -> Result<String, String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let format = supported(base).ok_or("Print Lab opens STL, 3MF, OBJ and GLB files.")?;
    let stem = Path::new(base)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let mut clean: String = stem
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(100)
        .collect();
    clean = clean.trim().trim_end_matches('.').trim().to_string();
    let first = clean
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((first.starts_with("COM") || first.starts_with("LPT"))
            && first.len() == 4
            && first.as_bytes()[3].is_ascii_digit());
    if clean.is_empty() {
        clean = "model".into();
    } else if reserved {
        clean.insert(0, '_');
    }
    Ok(format!("{clean}.{format}"))
}

/// Reject error pages and files that do not contain the named model format.
pub fn check_model_bytes(name: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("The model file is empty.".into());
    }
    if bytes.len() as u64 > crate::attach::MODEL_FILE_CAP {
        return Err("That model is over 32 MiB.".into());
    }
    let ok = match supported(name) {
        Some("3mf") => bytes.starts_with(b"PK\x03\x04"),
        Some("glb") => bytes.starts_with(b"glTF"),
        Some("stl") => {
            let binary = bytes.len() >= 84 && {
                let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]);
                84u64 + u64::from(count) * 50 == bytes.len() as u64
            };
            binary || crate::model_drop::parse_stl(bytes).is_some()
        }
        Some("obj") => std::str::from_utf8(bytes)
            .ok()
            .and_then(crate::model_drop::parse_obj)
            .is_some(),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err("The downloaded or selected file is not a readable 3D model.".into())
    }
}

/// Credentials for a file download, sent only to Thingiverse's own API.
pub fn download_headers(
    card: &UpdateCard,
    settings: &Settings,
    file: &RemoteFile,
) -> Vec<(String, String)> {
    let thingiverse = card
        .pulse
        .print3d
        .as_ref()
        .is_some_and(|i| i.provider == Provider::Thingiverse);
    let api = url::Url::parse(&file.url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str() == Some("api.thingiverse.com")
            && u.port().is_none()
            && u.username().is_empty()
            && u.password().is_none()
    });
    if thingiverse && api && !settings.thingiverse_token.is_empty() {
        vec![(
            "authorization".into(),
            format!("Bearer {}", settings.thingiverse_token.trim()),
        )]
    } else {
        Vec::new()
    }
}

pub fn resolve_redirect(from: &str, location: &str) -> Result<String, String> {
    url::Url::parse(from)
        .and_then(|u| u.join(location))
        .map(|u| u.to_string())
        .map_err(|_| "The model download redirected to an invalid address.".to_string())
}

/// The path of a local model, for callers that read it.
pub fn local_path(local: Option<&LocalIndex>, card: &UpdateCard) -> Option<PathBuf> {
    local
        .and_then(|l| l.find(card))
        .filter(|m| usable(m))
        .map(|m| m.path.clone())
}
