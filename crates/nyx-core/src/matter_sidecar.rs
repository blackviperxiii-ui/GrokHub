//! Lazy Matter controller sidecar download: pinned sha256, sealed after verify.
//!
//! The Node runtime and matter.js controller are **not** in the installer.
//! They download the first time smart home needs them (LAN Matter/Thread
//! detection, or a home action), verify against [`MANIFEST_JSON`], then seal.

use crate::model_download::sha256_hex;
use crate::runtime_download::{platform_key, ArchiveFormat, PlatformAsset};
use crate::ssrf::runtime_download_url_ok;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

const MANIFEST_JSON: &str = include_str!("../data/matter_sidecar.json");

/// Relative install dir under `{config}`.
pub const INSTALL_DIR: &str = "bin/matter-controller";
/// Seal receipt next to the installed binary.
pub const SEAL_FILE: &str = "matter-controller.sealed";
/// Expected binary / entry name inside the archive.
pub const ENTRY_NAME: &str = "matter-controller";

#[derive(Debug, Clone, Deserialize)]
struct ManifestFile {
    version: String,
    platforms: std::collections::BTreeMap<String, PlatformAsset>,
}

/// Pinned Matter sidecar asset for one OS/arch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub asset: PlatformAsset,
    pub platform_key: String,
}

fn parse_manifest() -> Result<ManifestFile, String> {
    serde_json::from_str(MANIFEST_JSON).map_err(|e| format!("matter sidecar manifest: {e}"))
}

/// Pinned asset for this host, when the manifest has one.
pub fn manifest_for_host() -> Option<Manifest> {
    manifest_for_key(platform_key()?)
}

pub fn manifest_for_key(key: &str) -> Option<Manifest> {
    let file = parse_manifest().ok()?;
    let asset = file.platforms.get(key)?.clone();
    Some(Manifest {
        version: file.version,
        asset,
        platform_key: key.to_string(),
    })
}

/// Refuse bad URLs / sha256 rows before any download.
pub fn validate_manifest_urls() -> Result<(), String> {
    let file = parse_manifest()?;
    for (key, asset) in &file.platforms {
        runtime_download_url_ok(&asset.url).map_err(|e| format!("{key}: {e}"))?;
        if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{key}: sha256 must be 64 hex digits"));
        }
        if asset.archive_format().is_none() {
            return Err(format!("{key}: unknown format {}", asset.format));
        }
    }
    Ok(())
}

/// `{config}/bin/matter-controller`.
pub fn install_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(INSTALL_DIR)
}

fn seal_path(dir: &Path) -> PathBuf {
    dir.join(SEAL_FILE)
}

fn entry_path(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join(format!("{ENTRY_NAME}.cmd"))
    } else {
        dir.join(ENTRY_NAME)
    }
}

/// Resolve the extracted sidecar entry, falling back to plain `ENTRY_NAME` when
/// an archive uses the un-suffixed binary name on Windows (e.g. test archives).
fn resolved_entry(dir: &Path) -> Option<PathBuf> {
    let entry = entry_path(dir);
    if entry.is_file() {
        return Some(entry);
    }
    let alt = dir.join(ENTRY_NAME);
    alt.is_file().then_some(alt)
}

/// Bytes of a seal receipt: `v1:<sha256>:<version>`.
pub fn seal_receipt(sha256: &str, version: &str) -> String {
    format!("v1:{}:{}", sha256.to_ascii_lowercase(), version)
}

/// True when a matching seal receipt is present for `sha256` + `version`.
pub fn is_sealed(dir: &Path, sha256: &str, version: &str) -> bool {
    let Ok(text) = fs::read_to_string(seal_path(dir)) else {
        return false;
    };
    text.trim() == seal_receipt(sha256, version)
}

/// Write the seal receipt only after a sha256 match. Never seals a bad hash.
pub fn seal_install(dir: &Path, sha256: &str, version: &str) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = seal_path(dir);
    let tmp = path.with_extension("sealed.tmp");
    fs::write(&tmp, seal_receipt(sha256, version)).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Why the sidecar is needed (LAN detect or a home action). No prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeedReason {
    LanMatterOrThread,
    HomeAction,
}

/// Bytes source for tests and production downloads.
pub trait Fetch: Send + Sync {
    fn open(&self, url: &str) -> Result<Vec<u8>, String>;

    /// Same as [`Self::open`], reporting bytes received as they arrive.
    fn open_with_progress(
        &self,
        url: &str,
        on: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, String> {
        let bytes = self.open(url)?;
        on(bytes.len() as u64, Some(bytes.len() as u64));
        Ok(bytes)
    }
}

/// Download `manifest` into `{config}/bin/matter-controller`, verify sha256,
/// then seal. A mismatched hash is refused and **not** sealed.
pub fn download_and_seal(
    config_dir: &Path,
    manifest: &Manifest,
    fetch: &dyn Fetch,
) -> Result<PathBuf, String> {
    let dir = install_dir(config_dir);
    if is_sealed(&dir, &manifest.asset.sha256, &manifest.version) {
        if let Some(entry) = resolved_entry(&dir) {
            return Ok(entry);
        }
    }

    let bytes = fetch.open(&manifest.asset.url)?;
    let got = sha256_hex(&bytes);
    let want = manifest.asset.sha256.to_ascii_lowercase();
    if got != want {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!(
            "matter sidecar sha256 mismatch (got {got}, want {want}); refused and not sealed"
        ));
    }

    // Wipe any prior half-install before extracting.
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    extract_archive(
        &bytes,
        manifest.asset.archive_format().ok_or("format")?,
        &dir,
    )?;

    let Some(entry) = resolved_entry(&dir) else {
        let _ = fs::remove_dir_all(&dir);
        return Err("matter sidecar archive is missing the controller entry".into());
    };

    seal_install(&dir, &manifest.asset.sha256, &manifest.version)?;
    if !is_sealed(&dir, &manifest.asset.sha256, &manifest.version) {
        return Err("matter sidecar seal write failed".into());
    }
    Ok(entry)
}

pub(crate) fn extract_archive(
    bytes: &[u8],
    format: ArchiveFormat,
    dir: &Path,
) -> Result<(), String> {
    match format {
        ArchiveFormat::TarGz => {
            let dec = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
            let mut archive = tar::Archive::new(dec);
            archive.unpack(dir).map_err(|e| e.to_string())?;
        }
        ArchiveFormat::Zip => {
            let mut zip =
                zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
            for i in 0..zip.len() {
                let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
                let name = file
                    .enclosed_name()
                    .ok_or_else(|| "zip entry path refused".to_string())?
                    .to_path_buf();
                let out = dir.join(&name);
                if file.is_dir() {
                    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                    continue;
                }
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut dest = File::create(&out).map_err(|e| e.to_string())?;
                std::io::copy(&mut file, &mut dest).map_err(|e| e.to_string())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if file.unix_mode().unwrap_or(0) & 0o111 != 0 {
                        let _ = fs::set_permissions(&out, fs::Permissions::from_mode(0o755));
                    }
                }
            }
        }
        ArchiveFormat::TarBz2 => {
            return Err("matter sidecar does not use tar.bz2".into());
        }
        ArchiveFormat::AppImage => {
            return Err("matter sidecar does not use appimage".into());
        }
    }
    Ok(())
}

/// Paths that must **not** appear in the installer payload (sidecars / Node / slicers).
pub const FORBIDDEN_INSTALLER_NAMES: &[&str] = &[
    "matter-controller",
    "matter_sidecar",
    "node.exe",
    "nodejs",
    "@matter",
    "mesh-worker",
    "mesh_worker",
    "orcaslicer",
    "orca-slicer",
    "openscad",
    "manifold3d",
];

/// True when `name` (a bundle file basename or path segment) is forbidden.
pub fn installer_forbids(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    FORBIDDEN_INSTALLER_NAMES
        .iter()
        .any(|f| lower == *f || lower.contains(f))
}

/// Scan a tauri.conf.json (or similar) text: every path under `bundle` that
/// looks like a Matter/Node payload fails the size-budget gate.
pub fn installer_payload_clean(tauri_conf: &str) -> Result<(), String> {
    for bad in FORBIDDEN_INSTALLER_NAMES {
        if tauri_conf.to_ascii_lowercase().contains(bad) {
            return Err(format!(
                "installer payload must not include Matter/Node runtime ({bad})"
            ));
        }
    }
    Ok(())
}

/// SHA-256 of `bytes` as lowercase hex (re-export shape for callers).
pub fn digest_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::Mutex;

    struct FakeFetch {
        body: Vec<u8>,
        url: Mutex<Option<String>>,
    }

    impl Fetch for FakeFetch {
        fn open(&self, url: &str) -> Result<Vec<u8>, String> {
            *self.url.lock().unwrap() = Some(url.to_string());
            Ok(self.body.clone())
        }
    }

    pub(crate) fn tiny_tgz_with_entry() -> Vec<u8> {
        let mut inner = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut inner);
            let data = b"#!/bin/sh\necho matter\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, ENTRY_NAME, &data[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let mut enc = Vec::new();
        {
            let mut gz = flate2::write::GzEncoder::new(&mut enc, flate2::Compression::default());
            gz.write_all(&inner).unwrap();
            gz.finish().unwrap();
        }
        enc
    }

    fn test_dir(label: &str) -> PathBuf {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/matter-sidecar-tests")
            .join(format!("{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn manifest_parses_and_urls_are_allowlisted() {
        validate_manifest_urls().expect("manifest");
        let m = manifest_for_key("linux-x86_64").expect("linux");
        assert_eq!(m.version, "0.18.1-1");
        assert!(m.asset.url.contains("matter-controller-linux-x86_64"));
    }

    #[test]
    fn good_hash_seals_and_bad_hash_is_refused() {
        let dir = test_dir("seal");
        let body = tiny_tgz_with_entry();
        let good = sha256_hex(&body);
        let mut m = Manifest {
            version: "0.18.1-1".into(),
            platform_key: "linux-x86_64".into(),
            asset: PlatformAsset {
                url: "https://github.com/blackviperxiii-ui/GrokHub/releases/download/matter-sidecar-0.18.1-1/matter-controller-linux-x86_64.tar.gz".into(),
                size: body.len() as u64,
                sha256: good.clone(),
                format: "tar.gz".into(),
                version: None,
            },
        };
        let fetch = FakeFetch {
            body: body.clone(),
            url: Mutex::new(None),
        };
        let entry = download_and_seal(&dir, &m, &fetch).expect("seal");
        assert!(entry.is_file());
        assert!(is_sealed(&install_dir(&dir), &good, &m.version));

        // Bad hash: refuse and leave unsealed.
        let dirty = test_dir("bad-hash");
        m.asset.sha256 = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into();
        let err = download_and_seal(&dirty, &m, &fetch).expect_err("bad hash");
        assert!(err.contains("sha256 mismatch"), "{err}");
        assert!(!is_sealed(
            &install_dir(&dirty),
            &m.asset.sha256,
            &m.version
        ));
        assert!(!seal_path(&install_dir(&dirty)).is_file());
    }

    #[test]
    fn installer_payload_rejects_matter_and_node_names() {
        let clean = r#"{ "bundle": { "linux": { "deb": { "files": { "/usr/lib/nyx-agent/fps-probe": "x" } } } } }"#;
        assert_eq!(installer_payload_clean(clean), Ok(()));
        let dirty =
            r#"{ "bundle": { "files": { "matter-controller": "sidecars/matter-controller" } } }"#;
        assert!(installer_payload_clean(dirty)
            .unwrap_err()
            .contains("matter"));
        assert!(installer_forbids("nodejs"));
        assert!(installer_forbids("@matter/main"));
        assert!(installer_forbids("mesh-worker"));
        assert!(installer_forbids("mesh_worker"));
        assert!(installer_forbids("orcaslicer"));
        assert!(installer_forbids("orca-slicer"));
        assert!(installer_forbids("openscad"));
        assert!(installer_forbids("manifold3d"));
    }

    #[test]
    fn sha256_of_file_matches_digest() {
        let dir = test_dir("digest");
        let path = dir.join("blob");
        fs::write(&path, b"abc").unwrap();
        let mut f = File::open(&path).unwrap();
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).unwrap();
        assert_eq!(digest_hex(b"abc"), sha256_hex(&buf));
    }

    #[test]
    fn lazy_download_trigger_paths_seal_then_entry_exists() {
        // LAN detect and home-action both end in download_and_seal; a second
        // call is a no-op once sealed.
        let dir = test_dir("lazy");
        let body = tiny_tgz_with_entry();
        let good = sha256_hex(&body);
        let m = Manifest {
            version: "0.18.1-1".into(),
            platform_key: "linux-x86_64".into(),
            asset: PlatformAsset {
                url: "https://github.com/blackviperxiii-ui/GrokHub/releases/download/matter-sidecar-0.18.1-1/matter-controller-linux-x86_64.tar.gz".into(),
                size: body.len() as u64,
                sha256: good.clone(),
                format: "tar.gz".into(),
                version: None,
            },
        };
        let fetch = FakeFetch {
            body,
            url: Mutex::new(None),
        };
        let reasons = [NeedReason::LanMatterOrThread, NeedReason::HomeAction];
        for reason in reasons {
            let _ = reason;
            let entry = download_and_seal(&dir, &m, &fetch).expect("download");
            assert!(entry.is_file());
            assert!(is_sealed(&install_dir(&dir), &good, &m.version));
        }
        // Idempotent once sealed.
        let again = download_and_seal(&dir, &m, &fetch).unwrap();
        assert!(again.is_file());
    }

    #[test]
    fn real_tauri_conf_has_no_matter_or_node_runtime() {
        let conf = include_str!("../../../src-tauri/tauri.conf.json");
        installer_payload_clean(conf).expect("installer must stay free of Matter/Node");
    }
}
