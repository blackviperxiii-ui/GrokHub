//! GGUF models already on this PC: LM Studio's folders, Ollama's blobs and
//! any folder the user adds. Read-only: files are listed where they are and
//! never copied, moved or written.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    LmStudio,
    Ollama,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundModel {
    /// `publisher/file.gguf` (LM Studio), `name:tag` (Ollama) or the file name.
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub source: Source,
    /// Ollama names each blob by its SHA-256.
    pub sha256: Option<String>,
    /// Why the GGUF safety scanner blocked this file, if any.
    pub blocked: Option<String>,
    /// It has what it needs to read pictures: a vision projector beside it,
    /// in its Ollama manifest, or built into the file.
    pub vision: bool,
}

/// Folders deeper than this under a root are not walked.
const MAX_DEPTH: usize = 4;

/// LM Studio's model folders under `home`.
pub fn lm_studio_roots(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".lmstudio").join("models"),
        home.join(".cache").join("lm-studio").join("models"),
    ]
}

/// Ollama's models folder: `OLLAMA_MODELS` when set, else `~/.ollama/models`.
pub fn ollama_root(home: &Path, env: Option<&str>) -> PathBuf {
    match env.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home.join(".ollama").join("models"),
    }
}

fn is_model_gguf(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // Vision projectors ride along with a model; they are not one.
    name.ends_with(".gguf") && !name.starts_with("mmproj")
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(kind) = e.file_type() else {
            continue;
        };
        let path = e.path();
        if kind.is_dir() && depth < MAX_DEPTH {
            if e.file_name() == "quarantine" {
                continue;
            }
            walk(&path, depth + 1, out);
        } else if kind.is_file()
            && is_model_gguf(&path)
            // A split model loads from its first part.
            && crate::gguf::split_shard_paths(&path)
                .is_none_or(|all| all.first() == Some(&path))
        {
            out.push(path);
        }
    }
}

/// `name` in lower-case letters and digits, without `.gguf`.
fn squash(name: &str) -> String {
    name.to_ascii_lowercase()
        .trim_end_matches(".gguf")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// A vision projector for `model` sits beside it. LM Studio keeps one model
/// per folder, so any projector there is its own. A shared folder holds many
/// models, so there the projector has to name this one.
fn projector_beside(model: &Path, source: Source) -> bool {
    let (Some(dir), Some(name)) = (model.parent(), model.file_name().and_then(|n| n.to_str()))
    else {
        return false;
    };
    let model = squash(name);
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let file = e.file_name().to_string_lossy().to_ascii_lowercase();
        if !file.ends_with(".gguf") || !file.contains("mmproj") {
            return false;
        }
        if source == Source::LmStudio {
            return true;
        }
        let squashed = squash(&file).replace("mmproj", "");
        let base = ["bf16", "f16", "f32", "q80"]
            .iter()
            .find_map(|q| squashed.strip_suffix(q))
            .unwrap_or(&squashed);
        !matches!(base, "" | "model") && model.starts_with(base)
    })
}

fn found(root: &Path, path: PathBuf, source: Source) -> Option<FoundModel> {
    fs::metadata(&path).ok()?;
    let bytes = crate::gguf::model_bytes(&path);
    let name = path
        .strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| path.display().to_string());
    let blocked = crate::gguf_scan::scan_file(&path).err();
    let vision = projector_beside(&path, source);
    Some(FoundModel {
        name,
        path,
        bytes,
        source,
        sha256: None,
        blocked,
        vision,
    })
}

/// One model file the user added, wherever it is.
pub fn added_file(path: &Path) -> Option<FoundModel> {
    let mut model = found(path.parent()?, path.to_path_buf(), Source::Folder)?;
    if let Some(name) = ollama_name(path) {
        model.name = name;
        model.source = Source::Ollama;
        model.sha256 = blob_digest(path).map(str::to_ascii_lowercase);
    }
    Some(model)
}

/// Every model GGUF under `roots`, named by its path under the root. A
/// split model is listed once, by its first part, with its whole size.
pub fn scan_folders(roots: &[PathBuf], source: Source) -> Vec<FoundModel> {
    let mut out = Vec::new();
    for root in roots {
        let mut files = Vec::new();
        walk(root, 0, &mut files);
        out.extend(files.into_iter().filter_map(|p| found(root, p, source)));
    }
    out
}

/// The GGUF header at `path` lists vision layers of its own.
fn has_vision(path: &Path) -> bool {
    fs::File::open(path).is_ok_and(|f| {
        crate::gguf::parse_header_scan(
            &mut std::io::BufReader::new(f),
            false,
            crate::gguf::GgufExpect::Llm,
        )
        .is_ok_and(|info| info.vision)
    })
}

/// The manifest at `m` under `root`: the model's `name:tag`, its blob's
/// SHA-256 and the manifest's layers.
fn manifest(root: &Path, m: &Path) -> Option<(String, String, Vec<serde_json::Value>)> {
    let rel = m.strip_prefix(root.join("manifests")).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let [_, ns, name, tag] = &parts[..] else {
        return None;
    };
    let mut json: serde_json::Value = serde_json::from_str(&fs::read_to_string(m).ok()?).ok()?;
    let serde_json::Value::Array(layers) = json.get_mut("layers")?.take() else {
        return None;
    };
    let digest = layers
        .iter()
        .find(|l| layer_is(l, "application/vnd.ollama.image.model"))?
        .get("digest")?
        .as_str()?;
    let hex = digest.strip_prefix("sha256:")?;
    if !is_digest(hex) {
        return None;
    }
    let name = if ns == "library" {
        format!("{name}:{tag}")
    } else {
        format!("{ns}/{name}:{tag}")
    };
    Some((name, hex.to_ascii_lowercase(), layers))
}

fn layer_is(layer: &serde_json::Value, kind: &str) -> bool {
    layer.get("mediaType").and_then(|t| t.as_str()) == Some(kind)
}

fn is_digest(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The SHA-256 in an Ollama blob's path (`…/blobs/sha256-<64 hex>`).
fn blob_digest(path: &Path) -> Option<&str> {
    if path.parent()?.file_name()? != "blobs" {
        return None;
    }
    path.file_name()?
        .to_str()?
        .strip_prefix("sha256-")
        .filter(|hex| is_digest(hex))
}

/// `path` is named like an Ollama blob, whether or not it is there.
pub fn ollama_blob_path(path: &Path) -> bool {
    blob_digest(path).is_some()
}

/// `path` is an Ollama blob that holds a GGUF model.
pub fn is_ollama_model(path: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    ollama_blob_path(path)
        && fs::File::open(path).is_ok_and(|mut f| f.read_exact(&mut magic).is_ok())
        && &magic == b"GGUF"
}

/// The `name:tag` Ollama knows the blob at `path` by.
pub fn ollama_name(path: &Path) -> Option<String> {
    let hex = blob_digest(path)?.to_ascii_lowercase();
    let root = path.parent()?.parent()?;
    let mut manifests = Vec::new();
    walk_all(&root.join("manifests"), 0, &mut manifests);
    manifests
        .iter()
        .filter_map(|m| manifest(root, m))
        .find(|(_, digest, _)| *digest == hex)
        .map(|(name, ..)| name)
}

/// Ollama models: each manifest under `manifests/<registry>/<namespace>/<name>/<tag>`
/// points at its weights blob (`application/vnd.ollama.image.model`).
pub fn scan_ollama(root: &Path) -> Vec<FoundModel> {
    let mut manifests = Vec::new();
    walk_all(&root.join("manifests"), 0, &mut manifests);
    manifests
        .into_iter()
        .filter_map(|m| {
            let (name, hex, layers) = manifest(root, &m)?;
            let path = root.join("blobs").join(format!("sha256-{hex}"));
            let bytes = fs::metadata(&path).ok()?.len();
            let blocked = crate::gguf_scan::scan_file(&path).err();
            let vision = layers
                .iter()
                .any(|l| layer_is(l, "application/vnd.ollama.image.projector"))
                || has_vision(&path);
            Some(FoundModel {
                name,
                path,
                bytes,
                source: Source::Ollama,
                sha256: Some(hex),
                blocked,
                vision,
            })
        })
        .collect()
}

fn walk_all(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        match e.file_type() {
            Ok(k) if k.is_dir() && depth < MAX_DEPTH => walk_all(&e.path(), depth + 1, out),
            Ok(k) if k.is_file() => out.push(e.path()),
            _ => {}
        }
    }
}

/// LM Studio, then Ollama, then the user's folders.
pub fn discover(home: &Path, ollama_env: Option<&str>, user_dirs: &[PathBuf]) -> Vec<FoundModel> {
    let mut out = scan_folders(&lm_studio_roots(home), Source::LmStudio);
    out.extend(scan_ollama(&ollama_root(home, ollama_env)));
    out.extend(scan_folders(user_dirs, Source::Folder));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(label: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("grokhub-discover-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(path: &Path, body: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn tiny_gguf(arch: &str) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"GGUF");
        v.extend_from_slice(&3u32.to_le_bytes());
        v.extend_from_slice(&0u64.to_le_bytes());
        v.extend_from_slice(&1u64.to_le_bytes());
        v.extend_from_slice(&("general.architecture".len() as u64).to_le_bytes());
        v.extend_from_slice(b"general.architecture");
        v.extend_from_slice(&8u32.to_le_bytes());
        v.extend_from_slice(&(arch.len() as u64).to_le_bytes());
        v.extend_from_slice(arch.as_bytes());
        v
    }

    #[test]
    fn lm_studio_ollama_and_user_folders_are_listed_in_place() {
        let home = tmp("home");
        let g1 = tiny_gguf("gemma4");
        let g2 = tiny_gguf("llama");
        let g3 = tiny_gguf("ollama");
        let g4 = tiny_gguf("picked");
        put(
            &home.join(".lmstudio/models/lmstudio-community/gemma-4-E4B-it-GGUF/gemma-4-E4B-it-Q4_K_M.gguf"),
            &g1,
        );
        put(
            &home.join(".lmstudio/models/lmstudio-community/gemma-4-E4B-it-GGUF/mmproj-gemma-4-E4B-it-BF16.gguf"),
            b"proj",
        );
        put(&home.join(".lmstudio/models/notes.txt"), b"x");
        put(
            &home.join(".cache/lm-studio/models/meta-models/Muse-Glimmer-30B-GGUF/m.gguf"),
            &g2,
        );
        let hex = "a".repeat(64);
        put(
            &home.join(format!(".ollama/models/blobs/sha256-{hex}")),
            &g3,
        );
        let manifest = format!(
            r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.template","digest":"sha256:{t}"}},
                {{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{hex}"}}]}}"#,
            t = "b".repeat(64)
        );
        put(
            &home.join(".ollama/models/manifests/registry.ollama.ai/library/gemma4/e4b"),
            manifest.as_bytes(),
        );
        put(
            &home.join(".ollama/models/manifests/registry.ollama.ai/someone/tiny/latest"),
            manifest.as_bytes(),
        );
        // A manifest whose blob is gone lists nothing.
        put(
            &home.join(".ollama/models/manifests/registry.ollama.ai/library/gone/latest"),
            format!(
                r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{}"}}]}}"#,
                "c".repeat(64)
            )
            .as_bytes(),
        );
        let mine = tmp("mine");
        put(&mine.join("Picked.GGUF"), &g4);

        let got = discover(&home, None, std::slice::from_ref(&mine));
        let rows: Vec<(&str, u64, Source, bool)> = got
            .iter()
            .map(|m| (m.name.as_str(), m.bytes, m.source, m.blocked.is_none()))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "lmstudio-community/gemma-4-E4B-it-GGUF/gemma-4-E4B-it-Q4_K_M.gguf",
                    g1.len() as u64,
                    Source::LmStudio,
                    true
                ),
                (
                    "meta-models/Muse-Glimmer-30B-GGUF/m.gguf",
                    g2.len() as u64,
                    Source::LmStudio,
                    true
                ),
                ("gemma4:e4b", g3.len() as u64, Source::Ollama, true),
                ("someone/tiny:latest", g3.len() as u64, Source::Ollama, true),
                ("Picked.GGUF", g4.len() as u64, Source::Folder, true),
            ]
        );
        assert_eq!(got[2].sha256.as_deref(), Some(hex.as_str()));
        assert_eq!(
            got[2].path,
            home.join(".ollama/models/blobs")
                .join(format!("sha256-{hex}"))
        );
        // Read-only: nothing new appeared in the scanned folders.
        assert!(!home.join(".lmstudio/models/installed.json").exists());
        let _ = fs::remove_dir_all(home);
        let _ = fs::remove_dir_all(mine);
    }

    #[test]
    fn ollama_models_env_moves_the_root_and_missing_folders_list_nothing() {
        let home = Path::new("/nowhere/home");
        assert_eq!(
            ollama_root(home, Some("/srv/ollama")),
            PathBuf::from("/srv/ollama")
        );
        assert_eq!(ollama_root(home, Some("  ")), home.join(".ollama/models"));
        assert_eq!(
            discover(home, None, &[PathBuf::from("/nowhere/else")]),
            vec![]
        );
    }

    #[test]
    fn a_catalog_vision_projector_in_a_models_folder_is_never_listed_as_a_model() {
        let home = tmp("projector");
        let models = home.join("models");
        let chat = crate::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
        let eyes = crate::local_setup::model_by_id("gemma-4-e2b-it-abliterated-mmproj").unwrap();
        put(&models.join(chat.file), b"gguf-1");
        put(&models.join(eyes.file), b"proj");
        let found: Vec<_> = discover(&home, None, std::slice::from_ref(&models))
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(found, vec![models.join(chat.file)]);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_model_reads_pictures_only_with_a_projector_of_its_own() {
        let home = tmp("vision");
        let lm = home.join(".lmstudio/models/maker");
        put(&lm.join("Eyes-GGUF/Eyes-8B-Q4_K_M.gguf"), b"m");
        put(&lm.join("Eyes-GGUF/mmproj-F16.gguf"), b"p");
        put(&lm.join("Text-GGUF/Text-8B-Q4_K_M.gguf"), b"m");
        // A folder with many models: only the one the projector names.
        let mine = home.join("mine");
        put(&mine.join("Look3VL-8B-Instruct-Q4_K_M.gguf"), b"m");
        put(&mine.join("mmproj-Look3VL-8B-Instruct-F16.gguf"), b"p");
        put(&mine.join("mmproj-model-f16.gguf"), b"p");
        put(&mine.join("Plain-7B.gguf"), b"m");

        // Ollama: a projector layer, a reader inside the file, and neither.
        let ollama = home.join(".ollama/models");
        let mut built_in = tiny_gguf("sees");
        built_in[16] = 2;
        let key = "sees.vision.block_count";
        built_in.extend_from_slice(&(key.len() as u64).to_le_bytes());
        built_in.extend_from_slice(key.as_bytes());
        built_in.extend_from_slice(&4u32.to_le_bytes());
        built_in.extend_from_slice(&27u32.to_le_bytes());
        for (name, hex, body, projector) in [
            ("layered", "a", tiny_gguf("llama"), true),
            ("built-in", "b", built_in, false),
            ("text", "c", tiny_gguf("llama"), false),
        ] {
            let digest = hex.repeat(64);
            put(&ollama.join(format!("blobs/sha256-{digest}")), &body);
            let extra = if projector {
                r#",{"mediaType":"application/vnd.ollama.image.projector","digest":"sha256:d"}"#
            } else {
                ""
            };
            put(
                &ollama.join(format!("manifests/registry.ollama.ai/library/{name}/8b")),
                format!(
                    r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{digest}"}}{extra}]}}"#
                )
                .as_bytes(),
            );
        }

        let got: Vec<(String, bool)> = discover(&home, None, std::slice::from_ref(&mine))
            .into_iter()
            .map(|m| (m.name, m.vision))
            .collect();
        let want = [
            ("maker/Eyes-GGUF/Eyes-8B-Q4_K_M.gguf", true),
            ("maker/Text-GGUF/Text-8B-Q4_K_M.gguf", false),
            ("built-in:8b", true),
            ("layered:8b", true),
            ("text:8b", false),
            ("Look3VL-8B-Instruct-Q4_K_M.gguf", true),
            ("Plain-7B.gguf", false),
        ];
        assert_eq!(got, want.map(|(name, vision)| (name.to_string(), vision)));
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn ollama_uppercase_digest_resolves_lowercase_blob() {
        let root = tmp("ollama-upper");
        let lower_hex = "ab".repeat(32);
        let upper_hex = lower_hex.to_ascii_uppercase();
        put(
            &root.join(format!("blobs/sha256-{lower_hex}")),
            b"blob-upper",
        );
        let manifest = format!(
            r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{upper_hex}"}}]}}"#
        );
        put(
            &root.join("manifests/registry.ollama.ai/library/qwen/7b"),
            manifest.as_bytes(),
        );
        let got = scan_ollama(&root);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "qwen:7b");
        assert_eq!(got[0].sha256.as_deref(), Some(lower_hex.as_str()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn hostile_gguf_is_marked_blocked_and_quarantine_dir_is_skipped() {
        let dir = tmp("blocked");
        let mut hostile = tiny_gguf("llama");
        // Header ends at 69 bytes (mod 32 = 5); alignment padding allows 27.
        hostile.extend_from_slice(&[0xEF; 28]);
        put(&dir.join("evil.gguf"), &hostile);
        put(
            &dir.join("quarantine/already-quarantined.gguf"),
            &tiny_gguf("llama"),
        );
        let found = scan_folders(std::slice::from_ref(&dir), Source::Folder);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "evil.gguf");
        assert_eq!(
            found[0].blocked.as_deref(),
            Some("Blocked: 28 bytes sit after the last tensor.")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_split_model_is_listed_once_with_its_whole_size() {
        let dir = tmp("split");
        put(&dir.join("big-00001-of-00002.gguf"), &[0; 30]);
        put(&dir.join("big-00002-of-00002.gguf"), &[0; 12]);
        put(&dir.join("small.gguf"), &[0; 5]);
        let got: Vec<(String, u64)> = scan_folders(std::slice::from_ref(&dir), Source::Folder)
            .into_iter()
            .map(|m| (m.name, m.bytes))
            .collect();
        assert_eq!(
            got,
            [
                ("big-00001-of-00002.gguf".to_string(), 42),
                ("small.gguf".to_string(), 5)
            ]
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_ollama_blob_is_a_model_known_by_its_name() {
        let root = tmp("blob");
        let hex = "d".repeat(64);
        let blob = root.join(format!("blobs/sha256-{hex}"));
        put(&blob, &tiny_gguf("llama"));
        put(
            &root.join("manifests/registry.ollama.ai/library/llama3/8b"),
            format!(
                r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{hex}"}}]}}"#
            )
            .as_bytes(),
        );
        assert!(is_ollama_model(&blob));
        assert_eq!(ollama_name(&blob).as_deref(), Some("llama3:8b"));
        let added = added_file(&blob).unwrap();
        assert_eq!(added.name, "llama3:8b");
        assert_eq!(added.source, Source::Ollama);

        let text = root.join(format!("blobs/sha256-{}", "e".repeat(64)));
        put(&text, b"not a model");
        assert!(!is_ollama_model(&text));
        assert_eq!(ollama_name(&text), None);
        let elsewhere = root.join(format!("other/sha256-{hex}"));
        put(&elsewhere, &tiny_gguf("llama"));
        assert!(!is_ollama_model(&elsewhere));
        let _ = fs::remove_dir_all(root);
    }
}
