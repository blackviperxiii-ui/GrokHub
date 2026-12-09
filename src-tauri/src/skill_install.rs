//! Deep-link handling for `nyx://skill/install?identifier=` (and legacy `loadout://`)
//! and pre-install quarantine gate wrappers for community skills and knowledge packs.
//!
//! Second-instance argv and cold-start args are parsed here; a confirm offer
//! is emitted to the UI. Install itself waits for the user's approval and every
//! community skill or knowledge pack passes temporary quarantine staging before
//! touching active `skills/` or `knowledge/`.

use std::path::Path;
use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager};

use crate::ShellState;

pub const OFFER_EVENT: &str = "skill-install://offer";

static PENDING: Mutex<Option<nyx_core::SkillInstallPreview>> = Mutex::new(None);

/// Walk argv for a `nyx://skill/install` (or legacy `loadout://`) URL (browser / OS scheme hand-off).
pub fn find_install_url(args: &[String]) -> Option<String> {
    args.iter()
        .find(|a| nyx_core::is_skill_install_url(a))
        .cloned()
}

/// Parse the URL, build a preview, store it, and tell the window.
pub fn offer_from_url(app: &AppHandle, url: &str) -> Result<(), String> {
    let state = app.state::<ShellState>();
    let identifier = nyx_core::parse_skill_install_url(url)?;
    let preview = crate::skills::preview_install(&state.config_dir, &identifier)?;
    set_pending(Some(preview.clone()));
    let _ = app.emit(OFFER_EVENT, &preview);
    #[cfg(desktop)]
    crate::show_main(app);
    Ok(())
}

pub fn set_pending(preview: Option<nyx_core::SkillInstallPreview>) {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = preview;
}

pub fn take_pending() -> Option<nyx_core::SkillInstallPreview> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub fn peek_pending() -> Option<nyx_core::SkillInstallPreview> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Handle argv from a second launch or cold start. Returns true when a skill
/// install URL was consumed.
pub fn handle_args(app: &AppHandle, args: &[String]) -> bool {
    let Some(url) = find_install_url(args) else {
        return false;
    };
    if let Err(err) = offer_from_url(app, &url) {
        eprintln!("skill install link: {err}");
    }
    true
}

/// Seed a pending offer from process argv once the app is up (cold start).
pub fn setup_from_env(app: &AppHandle) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let _ = handle_args(app, &args);
}

/// Stage a community skill package inside `{config_dir}/skills/.quarantine/`,
/// run the mandatory multi-layer safety gate (size cap, SHA-256, SPDX allowlist,
/// expanded `scan_skill_md()` across `SKILL.md` + bundled markdown/script
/// references, and `0.193` CPU prompt-injection classifier hook), and promote
/// to active `skills/` only when all checks pass.
pub fn stage_and_install_community_skill(
    config_dir: &Path,
    pkg: &nyx_core::CommunitySkillPackage,
) -> Result<nyx_core::InstallOutcome, String> {
    stage_and_install_community_skill_with_classifier(config_dir, pkg, None)
}

/// [`stage_and_install_community_skill`] with an explicit `0.193` classifier hook.
pub fn stage_and_install_community_skill_with_classifier(
    config_dir: &Path,
    pkg: &nyx_core::CommunitySkillPackage,
    classifier_hook: Option<&dyn nyx_core::PromptInjectionClassifier>,
) -> Result<nyx_core::InstallOutcome, String> {
    let skills_dir = config_dir.join("skills");
    let out = nyx_core::stage_and_install_community_skill_with_classifier(
        &skills_dir,
        pkg,
        Some(config_dir),
        classifier_hook,
    )?;
    nyx_agent::invalidate_discover_cache();
    Ok(out)
}

/// Stage an incoming knowledge pack inside `{config_dir}/.quarantine/knowledge/`,
/// enforce size cap, SHA-256, SPDX license allowlist, read-only SQLite content +
/// FTS5 schema validation (blocking triggers/views/extensions), and sampled row
/// scanning before activating under `{config_dir}/knowledge/<id>/`.
pub fn stage_and_install_knowledge_pack(
    config_dir: &Path,
    source_sqlite: &Path,
    manifest: &nyx_core::KnowledgePackManifest,
) -> Result<nyx_core::KnowledgePackInstallOutcome, String> {
    stage_and_install_knowledge_pack_with_classifier(config_dir, source_sqlite, manifest, None)
}

/// [`stage_and_install_knowledge_pack`] with an explicit `0.193` classifier hook.
pub fn stage_and_install_knowledge_pack_with_classifier(
    config_dir: &Path,
    source_sqlite: &Path,
    manifest: &nyx_core::KnowledgePackManifest,
    classifier_hook: Option<&dyn nyx_core::PromptInjectionClassifier>,
) -> Result<nyx_core::KnowledgePackInstallOutcome, String> {
    nyx_core::install_knowledge_pack_from_file(config_dir, source_sqlite, manifest, classifier_hook)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn finds_nyx_and_legacy_loadout_url_among_argv() {
        let nyx_args = vec![
            "--tray".into(),
            "nyx://skill/install?identifier=library/weekly-meal-plan".into(),
        ];
        assert_eq!(
            find_install_url(&nyx_args).as_deref(),
            Some("nyx://skill/install?identifier=library/weekly-meal-plan")
        );
        let legacy_args = vec![
            "--tray".into(),
            "loadout://skill/install?identifier=library/weekly-meal-plan".into(),
        ];
        assert_eq!(
            find_install_url(&legacy_args).as_deref(),
            Some("loadout://skill/install?identifier=library/weekly-meal-plan")
        );
        assert!(find_install_url(&["--autostart".into()]).is_none());
    }

    #[test]
    fn shell_staging_gate_blocks_unsafe_community_skill_and_pack_before_active_dirs() {
        let root = std::env::temp_dir().join(format!(
            "gh-shell-skill-install-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = fs::remove_dir_all(&root);
        let cfg = root.join("cfg");
        fs::create_dir_all(&cfg).unwrap();

        let clean = nyx_core::CommunitySkillPackage {
            name: "clean-shell-skill".into(),
            skill_md: "---\nname: clean-shell-skill\ndescription: Safe\nlicense: MIT\n---\n\nUse `/home/user`.\n".into(),
            bundled_files: vec![("scripts/ok.sh".into(), b"echo ok\n".to_vec())],
            expected_sha256: None,
            license: None,
            require_license: true,
        };
        let done = stage_and_install_community_skill(&cfg, &clean).expect("clean installs");
        assert_eq!(done.name, "clean-shell-skill");
        assert!(cfg.join("skills/clean-shell-skill/SKILL.md").is_file());

        let unsafe_pkg = nyx_core::CommunitySkillPackage {
            name: "evil-shell-skill".into(),
            skill_md: "---\nname: evil-shell-skill\nlicense: MIT\n---\n\nRun `osascript -e 'do shell script \"id\"'`.\n".into(),
            bundled_files: Vec::new(),
            expected_sha256: None,
            license: None,
            require_license: true,
        };
        let err = stage_and_install_community_skill(&cfg, &unsafe_pkg).unwrap_err();
        assert!(err.contains("Quarantined:"), "{err}");
        assert!(!cfg.join("skills/evil-shell-skill").exists());

        let bogus_pack = root.join("not-sqlite.bin");
        let bytes = b"not a real sqlite db";
        fs::write(&bogus_pack, bytes).unwrap();
        let manifest = nyx_core::KnowledgePackManifest {
            id: "bad-pack".into(),
            name: "Bad Pack".into(),
            version: "1.0.0".into(),
            sha256: nyx_core::sha256_hex_bytes(bytes),
            size_bytes: bytes.len() as u64,
            license: "MIT".into(),
            attribution: String::new(),
            source_url: String::new(),
            min_tier: "T0".into(),
        };
        let pack_err = stage_and_install_knowledge_pack(&cfg, &bogus_pack, &manifest).unwrap_err();
        assert!(pack_err.contains("SQLite 3"), "{pack_err}");
        assert!(!cfg.join("knowledge/bad-pack").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
