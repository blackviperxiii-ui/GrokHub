//! What is left of the retired plaintext hub sends. `/sync` now runs over the
//! E2EE mesh (`hub_join::sync_all_peers`), and `/inhabit` is retired.

use std::path::Path;

use nyx_agent::harness as hx;

/// Retire standing `ConsentLedger` grants that existed only for legacy
/// plaintext `/sync` uploads (`dest == "hub"` covering `DataClass::Chat`).
/// Grants from the retired `/inhabit` (`[DataClass::Personal]`) and all
/// other grants stay.
pub fn retire_legacy_sync_grants(config_dir: &Path) -> usize {
    let ledger = hx::ConsentLedger::load(config_dir);
    if ledger.locked().is_some() {
        return 0;
    }
    let ids: Vec<String> = ledger
        .active()
        .filter(|g| {
            g.destination.eq_ignore_ascii_case(hx::HUB_DEST)
                && g.data_classes.contains(&hx::DataClass::Chat)
        })
        .map(|g| g.id.clone())
        .collect();
    let mut revoked = 0usize;
    for id in ids {
        if hx::revoke_grant(config_dir, &id).is_ok() {
            revoked += 1;
        }
    }
    revoked
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
    use std::path::PathBuf;
    use std::sync::Arc;

    struct Hub {
        cfg: PathBuf,
    }

    impl Drop for Hub {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.cfg);
        }
    }

    fn hub() -> Hub {
        let cfg = std::env::temp_dir().join(format!(
            "grokhub-shell-hub-send-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&cfg);
        std::fs::create_dir_all(&cfg).expect("cfg");
        use_key_store_for(&cfg, Arc::new(MemoryKeyStore::new()));
        Hub { cfg }
    }

    #[test]
    fn retire_legacy_sync_grants_revokes_only_hub_chat_grants() {
        let hub = hub();
        let legacy = hx::grant_destination(
            &hub.cfg,
            hx::HUB_DEST,
            hx::HUB_SYNC_DATA,
            hx::UserClick::from_click(),
        )
        .expect("legacy grant");
        let inhabit_only = hx::grant_destination(
            &hub.cfg,
            hx::HUB_DEST,
            &[hx::DataClass::Personal],
            hx::UserClick::from_click(),
        )
        .expect("inhabit grant");
        let other = hx::grant_destination(
            &hub.cfg,
            "example.org",
            hx::HUB_SYNC_DATA,
            hx::UserClick::from_click(),
        )
        .expect("other grant");

        assert_eq!(retire_legacy_sync_grants(&hub.cfg), 1);
        // Idempotent second run.
        assert_eq!(retire_legacy_sync_grants(&hub.cfg), 0);

        let ledger = hx::ConsentLedger::load(&hub.cfg);
        let active_ids: Vec<&str> = ledger.active().map(|g| g.id.as_str()).collect();
        assert!(!active_ids.contains(&legacy.id.as_str()));
        assert!(active_ids.contains(&inhabit_only.id.as_str()));
        assert!(active_ids.contains(&other.id.as_str()));
    }
}
