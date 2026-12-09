//! Matter bridge command forwarding to Home Assistant or Matter backends.
//!
//! Commands arriving through the bridge from Apple Home or Google Home are the
//! user acting in another app, not an agent step, so the physical-security gate
//! does not apply. The bridge forwards them to the backend as is.

use nyx_core::home_devices::MatterEndpoint;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::tools::{home_assistant, home_matter};

/// A device selected for exposure on the Matter bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDeviceSpec {
    pub id: String,
    pub name: String,
    pub kind: String,
}

/// Live status returned by `bridge.start` / `bridge.stop` / `bridge.status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatus {
    pub running: bool,
    pub qr_pairing_code: String,
    pub manual_pairing_code: String,
    pub endpoints: usize,
}

/// A Matter command received by the bridge from an external controller (Apple Home / Google Home).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgedCommand {
    pub device_id: String,
    pub cluster: String,
    pub command: String,
    #[serde(default)]
    pub args: Value,
}

/// Forward a command arriving through the Matter bridge straight to the owning
/// backend without passing through `hard_class` or `elicit` physical-security
/// prompts.
pub fn forward_command(cmd: &BridgedCommand) -> Result<String, String> {
    let raw_id = cmd.device_id.trim();
    if raw_id.is_empty() {
        return Err("bridged command missing deviceId".into());
    }

    if let Some(matter_id) = raw_id.strip_prefix("matter:") {
        let ep = MatterEndpoint::parse(matter_id)?;
        let host = home_matter::host_arc()
            .ok_or_else(|| "Matter backend is not registered".to_string())?;
        return host.invoke(
            &ep.node_id,
            ep.endpoint,
            &cmd.cluster,
            &cmd.command,
            &cmd.args,
        );
    }

    let entity_id = raw_id.strip_prefix("ha:").unwrap_or(raw_id);
    let entity_domain = entity_id
        .split_once('.')
        .map(|(d, _)| d)
        .filter(|d| !d.is_empty())
        .unwrap_or("homeassistant");
    let (domain, service, data) =
        map_ha_command(entity_domain, &cmd.cluster, &cmd.command, &cmd.args)?;
    let host = home_assistant::host_arc()
        .ok_or_else(|| "Home Assistant backend is not registered".to_string())?;
    host.call_service(domain, service, Some(entity_id), data.as_ref())
}

type HaServiceCall<'a> = (&'a str, &'static str, Option<Map<String, Value>>);

fn map_ha_command<'a>(
    entity_domain: &'a str,
    cluster: &str,
    command: &str,
    args: &Value,
) -> Result<HaServiceCall<'a>, String> {
    match (cluster, command) {
        ("OnOff", "On" | "on") => Ok((entity_domain, "turn_on", None)),
        ("OnOff", "Off" | "off") => Ok((entity_domain, "turn_off", None)),
        ("OnOff", "Toggle" | "toggle") => Ok((entity_domain, "toggle", None)),
        ("LevelControl", "MoveToLevel" | "MoveToLevelWithOnOff") => {
            let level = args
                .get("level")
                .and_then(Value::as_u64)
                .unwrap_or(254)
                .min(254);
            let pct = ((level * 100) / 254).min(100);
            let mut map = Map::new();
            if entity_domain == "cover" {
                map.insert("position".into(), Value::from(pct));
                Ok(("cover", "set_cover_position", Some(map)))
            } else {
                map.insert("brightness_pct".into(), Value::from(pct));
                Ok((entity_domain, "turn_on", Some(map)))
            }
        }
        ("WindowCovering", "UpOrOpen") => Ok(("cover", "open_cover", None)),
        ("WindowCovering", "DownOrClose") => Ok(("cover", "close_cover", None)),
        ("WindowCovering", "GoToLiftPercentage") => {
            let raw = args
                .get("liftPercent100thsValue")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(10_000);
            // Matter liftPercent100ths is 0 = open, 10000 = closed; HA position is 100 = open.
            let closed_pct = raw / 100;
            let open_pct = 100u64.saturating_sub(closed_pct);
            let mut map = Map::new();
            map.insert("position".into(), Value::from(open_pct));
            Ok(("cover", "set_cover_position", Some(map)))
        }
        ("DoorLock", "LockDoor") => Ok(("lock", "lock", None)),
        ("DoorLock", "UnlockDoor") => Ok(("lock", "unlock", None)),
        ("ArmDisarm", "Arm") => Ok(("alarm_control_panel", "alarm_arm_away", None)),
        ("ArmDisarm", "Disarm") => Ok(("alarm_control_panel", "alarm_disarm", None)),
        _ => Err(format!(
            "unsupported bridged command {cluster}.{command} for {entity_domain}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{with_elicit, ElicitView};
    use crate::tools::home_assistant::{HomeAssistantOps, TestHost};
    use std::sync::{Arc, Mutex};

    struct FakeHaBackend {
        calls: Mutex<Vec<String>>,
    }

    impl FakeHaBackend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl HomeAssistantOps for FakeHaBackend {
        fn list_entities(&self, _: Option<&str>, _: Option<&str>) -> Result<String, String> {
            Ok(String::new())
        }
        fn get_state(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn list_services(&self, _: Option<&str>) -> Result<String, String> {
            Ok(String::new())
        }
        fn call_service(
            &self,
            domain: &str,
            service: &str,
            entity_id: Option<&str>,
            _data: Option<&Map<String, Value>>,
        ) -> Result<String, String> {
            self.calls.lock().unwrap().push(format!(
                "call:{domain}.{service}:{}",
                entity_id.unwrap_or("")
            ));
            Ok("ok".into())
        }
    }

    #[test]
    fn acceptance_bridged_onoff_write_reaches_backend_as_call_light_turn_on() {
        let fake = FakeHaBackend::new();
        let _g = TestHost::set(fake.clone());

        let out = forward_command(&BridgedCommand {
            device_id: "light.kitchen".into(),
            cluster: "OnOff".into(),
            command: "On".into(),
            args: Value::Null,
        })
        .expect("forward bridged OnOff");

        assert_eq!(out, "ok");
        assert_eq!(
            fake.calls.lock().unwrap().as_slice(),
            &["call:light.turn_on:light.kitchen"]
        );
    }

    #[test]
    fn bridged_command_does_not_trigger_physical_security_gate_even_unattended() {
        let fake = FakeHaBackend::new();
        let _g = TestHost::set(fake.clone());

        let mut emit = |_v: ElicitView| panic!("bridge command must not elicit");
        let mut wait = |_id: &str| panic!("bridge command must not wait");
        let out = with_elicit(false, "bridge-unlock", &mut emit, &mut wait, || {
            forward_command(&BridgedCommand {
                device_id: "ha:lock.front".into(),
                cluster: "DoorLock".into(),
                command: "UnlockDoor".into(),
                args: Value::Null,
            })
        })
        .expect("bridge unlock forwards directly");

        assert_eq!(out, "ok");
        assert_eq!(
            fake.calls.lock().unwrap().as_slice(),
            &["call:lock.unlock:lock.front"]
        );
    }
}
