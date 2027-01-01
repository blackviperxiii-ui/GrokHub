//! `/inhabit`: hands SOUL.md, enabled skill names, and the goal pin to one
//! paired computer. It carries personal data off this computer, so it passes
//! the EgressGuard first. While no computer is paired or sharing is off,
//! nothing is sent or logged.
//!
//! Plaintext `/sync` snapshots are retired; `/sync` now runs over the E2EE mesh
//! (`hub_join::sync_all_peers`).

use std::path::Path;

use nyx_agent::harness as hx;
use nyx_core::{now_ms, redact_for_share, state::Peer, InhabitBundle};

use crate::hub_share::{HubPeers, HubShare};
use crate::slash::{Effect, HubSend};

pub const NO_PEERS: &str = "Nothing is paired yet. Pair a computer on Devices first.";
pub const SHARE_OFF: &str = "Sharing is off. Start share on Devices first.";
pub const NO_GRANT: &str = "Nothing was sent. /inhabit needs an active hub hand-off grant.";
pub const NOTHING_TO_HAND: &str =
    "There's nothing to hand off yet: SOUL.md, your skills and the goal pin are all empty.";
const PHONE: &str = "A phone can't pick up a hand-off.";

/// What `/inhabit` carries: SOUL.md is memory, and skill names and the goal
/// pin say what you work on. No chat goes with it.
const INHABIT_DATA: &[hx::DataClass] = &[hx::DataClass::Personal];

fn handed(name: &str) -> String {
    format!("Handed off to {name}. It can pick this up once while sharing is on.")
}

/// The paired computer `/inhabit` names: its device id first, else its name,
/// either ignoring case.
fn find_peer<'a>(peers: &'a [Peer], want: &str) -> Option<&'a Peer> {
    let want = want.trim();
    peers
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(want))
        .or_else(|| peers.iter().find(|p| p.name.eq_ignore_ascii_case(want)))
}

/// Someone to send to for `/inhabit`, or the line that says why there is nobody.
fn target(hub: &HubPeers, peer: &str) -> Result<Peer, String> {
    if hub.peers.is_empty() {
        return Err(NO_PEERS.into());
    }
    if !hub.sharing {
        return Err(SHARE_OFF.into());
    }
    let Some(found) = find_peer(&hub.peers, peer) else {
        return Err(format!("No paired computer is named {}.", peer.trim()));
    };
    if nyx_core::is_phone_name(&found.name) {
        return Err(PHONE.into());
    }
    Ok(found.clone())
}

/// A send must be logged to go, and the log is sealed with the private-data
/// key: while that key can't be had, nothing is sent.
fn unlocked(config_dir: &Path, ledger: &hx::ConsentLedger) -> Result<(), String> {
    let why = match ledger.locked() {
        Some(why) => why.message(),
        None => match hx::read_key(config_dir, true) {
            Some(Err(why)) => why.message(),
            _ => return Ok(()),
        },
    };
    Err(format!("Nothing was sent. {why}"))
}

/// Retire standing `ConsentLedger` grants that existed only for legacy
/// plaintext `/sync` uploads (`dest == "hub"` covering `DataClass::Chat`).
/// `/inhabit`-only grants (`[DataClass::Personal]`) and all other grants stay.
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

/// The `/inhabit` slash line: hands off at once under a hub hand-off grant,
/// else nothing goes and the line says why. Legacy `HubSend::Sync` is routed
/// through `hub_join::sync_all_peers` instead of this function.
pub fn check(config_dir: &Path, share: &HubShare, send: HubSend) -> Result<Effect, String> {
    let HubSend::Inhabit { peer } = send else {
        return Err("Legacy /sync snapshot uploads are retired.".into());
    };
    let hub = share.peers();
    let peer = target(&hub, &peer)?;
    let ledger = hx::ConsentLedger::load(config_dir);
    unlocked(config_dir, &ledger)?;
    let step = hx::Step::Egress {
        dest: hx::HUB_DEST,
        data: INHABIT_DATA,
        ledger: &ledger,
    };
    match hx::decide(step) {
        hx::GateOutcome::Allow | hx::GateOutcome::AutoBackup { .. } => Ok(Effect::Notice {
            text: send_now(config_dir, share, &hub, &peer)?,
        }),
        hx::GateOutcome::Park { hard: Some(_), .. } => Err(NO_GRANT.into()),
        hx::GateOutcome::Park { reason, .. } | hx::GateOutcome::Refuse { reason } => {
            Err(format!("Nothing was sent: {reason}"))
        }
    }
}

/// Builds what goes, logs the send (or sends nothing), then hands it to the
/// hub. Building comes first, so a file that can't be read logs no send.
fn send_now(
    config_dir: &Path,
    share: &HubShare,
    hub: &HubPeers,
    peer: &Peer,
) -> Result<String, String> {
    let req = hx::EgressReq::new(hx::HUB_DEST, INHABIT_DATA);
    let bundle = hand_off(config_dir, hub, peer)?;
    log(config_dir, &req)?;
    share.stage(bundle);
    Ok(handed(&peer.name))
}

/// One `egress.jsonl` line, or nothing goes: a grant revoked since the check
/// stops here, and a log that can't be written sends nothing.
fn log(config_dir: &Path, req: &hx::EgressReq<'_>) -> Result<(), String> {
    match hx::guard_egress(config_dir, req) {
        hx::GateOutcome::Allow | hx::GateOutcome::AutoBackup { .. } => Ok(()),
        hx::GateOutcome::Park { reason, .. } | hx::GateOutcome::Refuse { reason } => {
            Err(format!("Nothing was sent: {reason}"))
        }
    }
}

/// `/inhabit`: SOUL.md, the names of your skills that are on, and the goal
/// pin, addressed to `peer` by its device id, with keys, tokens and
/// passwords masked. Only SOUL.md is read of the memory tabs.
fn hand_off(config_dir: &Path, hub: &HubPeers, peer: &Peer) -> Result<InhabitBundle, String> {
    let soul = {
        let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
        redact_for_share(&crate::memory::tab_file("SOUL.md")?.0)
    };
    let goal = redact_for_share(&crate::slash_ops::goal_pin(config_dir));
    let bundle = InhabitBundle {
        soul,
        skill_ids: crate::skills::shared(config_dir)
            .into_iter()
            .map(|(name, _)| redact_for_share(&name))
            .collect(),
        goal: (!goal.trim().is_empty()).then_some(goal),
        project_snapshot_id: None,
        from_id: Some(hub.device_id.clone()),
        from_name: Some(hub.device_name.clone()),
        to_id: Some(peer.id.clone()),
        to_name: Some(peer.name.clone()),
        at: Some(now_ms()),
    };
    if !nyx_core::inhabit_bundle_usable(&bundle) {
        return Err(NOTHING_TO_HAND.into());
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
    use serde_json::{json, Value};
    use std::path::PathBuf;
    use std::sync::Arc;

    const KEY: &str = "sk-abcdefghijklmnopqrstuv";
    /// A password the key prefixes alone would miss.
    const PASSWORD: &str = "hunter2fake";

    struct Hub {
        cfg: PathBuf,
        share: HubShare,
        keys: Arc<MemoryKeyStore>,
    }

    impl Drop for Hub {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.cfg);
        }
    }

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(path, body).expect("write");
    }

    fn hub(name: &str) -> Hub {
        let cfg = std::env::temp_dir().join(format!(
            "grokhub-shell-hub-send-{name}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&cfg);
        std::fs::create_dir_all(&cfg).expect("cfg");
        std::fs::create_dir_all(cfg.join("sessions")).expect("sessions");
        let keys = Arc::new(MemoryKeyStore::new());
        use_key_store_for(&cfg, keys.clone());
        write(
            &cfg.join("memory/SOUL.md"),
            &format!("Be brief. API_KEY={PASSWORD}"),
        );
        write(&cfg.join("memory/USER.md"), "Likes tea.");
        write(&cfg.join("memory/MEMORY.md"), &format!("deploy key {KEY}"));
        write(
            &cfg.join("skills/tidy/SKILL.md"),
            "---\nname: tidy\ndescription: Tidy the repo\n---\n",
        );
        write(
            &cfg.join("app.json"),
            &format!(r#"{{"goalPin":"ship the harbor app with {KEY}"}}"#),
        );
        let share = HubShare::on_loopback(&cfg);
        Hub { cfg, share, keys }
    }

    fn call(port: u16, method: &str, path: &str, token: &str, body: &str) -> (u16, Value) {
        let (agent, _) =
            nyx_core::http::agent_capturing_tls(nyx_core::http::Opts::default()).expect("tls");
        let url = format!("https://127.0.0.1:{port}{path}");
        let mut req = match method {
            "GET" => agent.get(&url),
            "POST" => agent.post(&url),
            "PUT" => agent.put(&url),
            other => panic!("unsupported method {other}"),
        }
        .any_status();
        if !token.is_empty() {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        let resp = if body.is_empty() {
            req.call().expect("call")
        } else {
            req.header("Content-Type", "application/json")
                .send_string(body)
                .expect("send")
        };
        let status = resp.status();
        let json = resp.into_json::<Value>().unwrap_or(Value::Null);
        (status, json)
    }

    fn pair(hub: &Hub, id: &str, name: &str) -> (u16, String) {
        let on = hub.share.start().expect("start");
        let body = format!(
            r#"{{"code":"{}","deviceId":"{id}","deviceName":"{name}"}}"#,
            on.code
        );
        let (status, v) = call(on.port, "POST", "/v1/pair", "", &body);
        assert_eq!(status, 200, "{v}");
        (on.port, v["token"].as_str().expect("token").to_string())
    }

    fn allow_inhabit(hub: &Hub) -> String {
        hx::grant_destination(
            &hub.cfg,
            hx::HUB_DEST,
            INHABIT_DATA,
            hx::UserClick::from_click(),
        )
        .expect("grant")
        .id
    }

    fn sent(cfg: &Path) -> Vec<(String, String)> {
        hx::read_egress(cfg)
            .into_iter()
            .map(|l| (l.dest, l.grant_id))
            .collect()
    }

    #[test]
    fn nobody_paired_or_sharing_off_sends_nothing_for_inhabit() {
        let hub = hub("nobody");
        allow_inhabit(&hub);
        assert_eq!(
            check(
                &hub.cfg,
                &hub.share,
                HubSend::Inhabit {
                    peer: "desk".into()
                }
            ),
            Err(NO_PEERS.into())
        );
        let (port, token) = pair(&hub, "d-desk", "Desk");
        hub.share.stop();
        assert_eq!(
            check(
                &hub.cfg,
                &hub.share,
                HubSend::Inhabit {
                    peer: "desk".into()
                }
            ),
            Err(SHARE_OFF.into())
        );
        assert_eq!(sent(&hub.cfg), Vec::<(String, String)>::new());
        hub.share.start().expect("start");
        assert_eq!(call(port, "GET", "/v1/snapshot", &token, "").0, 410);
    }

    #[test]
    fn retire_legacy_sync_grants_revokes_only_hub_chat_grants() {
        let hub = hub("retire-grants");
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
            INHABIT_DATA,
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

    #[test]
    fn sync_command_creates_no_consent_card() {
        let hub = hub("no-consent");
        assert_eq!(
            check(&hub.cfg, &hub.share, HubSend::Sync),
            Err("Legacy /sync snapshot uploads are retired.".into())
        );
        assert!(sent(&hub.cfg).is_empty());
        assert!(hx::ConsentLedger::load(&hub.cfg).all().is_empty());
    }

    #[test]
    fn a_locked_ledger_sends_nothing_for_inhabit_and_says_why() {
        let hub = hub("locked");
        pair(&hub, "d-desk", "Desk");
        allow_inhabit(&hub);
        check(
            &hub.cfg,
            &hub.share,
            HubSend::Inhabit {
                peer: "d-desk".into(),
            },
        )
        .expect("first send");
        assert_eq!(sent(&hub.cfg).len(), 1);
        let log = std::fs::read(hx::egress_path(&hub.cfg)).expect("log");
        hub.keys.forget();
        use_key_store_for(&hub.cfg, hub.keys.clone());
        let refused = check(
            &hub.cfg,
            &hub.share,
            HubSend::Inhabit {
                peer: "d-desk".into(),
            },
        )
        .expect_err("locked");
        assert!(refused.starts_with("Nothing was sent. "), "{refused}");
        assert_ne!(refused, NO_GRANT);
        assert_eq!(std::fs::read(hx::egress_path(&hub.cfg)).expect("log"), log);
    }

    #[test]
    fn inhabit_hands_soul_skills_and_goal_to_the_computer_named_once() {
        let hub = hub("inhabit");
        let (port, desk) = pair(&hub, "d-desk", "Desk PC");
        assert_eq!(
            check(
                &hub.cfg,
                &hub.share,
                HubSend::Inhabit {
                    peer: "nope".into()
                }
            ),
            Err("No paired computer is named nope.".into())
        );
        assert_eq!(
            check(
                &hub.cfg,
                &hub.share,
                HubSend::Inhabit {
                    peer: "desk pc".into()
                }
            ),
            Err(NO_GRANT.into())
        );
        assert_eq!(sent(&hub.cfg), Vec::<(String, String)>::new());
        let grant = allow_inhabit(&hub);
        // Only SOUL.md goes, so a MEMORY.md that can't be read doesn't matter.
        std::fs::remove_file(hub.cfg.join("memory/MEMORY.md")).expect("memory");
        std::fs::create_dir(hub.cfg.join("memory/MEMORY.md")).expect("not a file");
        // By name, ignoring case; it goes to that computer's id.
        assert_eq!(
            check(
                &hub.cfg,
                &hub.share,
                HubSend::Inhabit {
                    peer: "desk pc".into()
                }
            ),
            Ok(Effect::Notice {
                text: "Handed off to Desk PC. It can pick this up once while sharing is on.".into()
            })
        );
        assert_eq!(sent(&hub.cfg), vec![("hub".to_string(), grant)]);
        let (status, got) = call(port, "GET", "/v1/inhabit", &desk, "");
        assert_eq!(status, 200);
        let bundle = &got["bundle"];
        assert_eq!(bundle["soul"], "Be brief. API_KEY=[redacted]");
        assert_eq!(bundle["skillIds"], json!(["tidy"]));
        assert_eq!(bundle["goal"], "ship the harbor app with [redacted]");
        assert_eq!(bundle["toId"], "d-desk");
        assert_eq!(bundle["toName"], "Desk PC");
        // Claimed once.
        assert_eq!(
            call(port, "GET", "/v1/inhabit", &desk, "").1["bundle"],
            Value::Null
        );
    }

    #[test]
    fn inhabit_with_nothing_to_hand_logs_no_send() {
        let hub = hub("empty");
        pair(&hub, "d-desk", "Desk");
        std::fs::write(hub.cfg.join("memory/SOUL.md"), "").expect("soul");
        std::fs::remove_dir_all(hub.cfg.join("skills")).expect("skills");
        std::fs::write(hub.cfg.join("app.json"), "{}").expect("app");
        allow_inhabit(&hub);
        assert_eq!(
            check(
                &hub.cfg,
                &hub.share,
                HubSend::Inhabit {
                    peer: "d-desk".into()
                }
            ),
            Err(NOTHING_TO_HAND.into())
        );
        assert_eq!(sent(&hub.cfg), Vec::<(String, String)>::new());
    }
}
