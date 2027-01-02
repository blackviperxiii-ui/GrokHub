//! Matter backend for named home tools. Devices use ids
//! `matter:<fabric>:<node>:<endpoint>`. Physical-access steps ask first via
//! the shared home ask card; unattended runs are refused.

use std::collections::HashMap;
#[cfg(not(test))]
use std::sync::LazyLock;
use std::sync::{Arc, RwLock};

use nyx_core::home_devices::{
    commission_error_key, exposes, matter_invoke, normalize_pairing_code, Action, ArmMode,
    CoverKind, DeviceKind, MatterEndpoint, FABRIC_SLOTS_FULL, FABRIC_SLOTS_FULL_MESSAGE,
};
use serde_json::{json, Map, Value};

use super::home_assistant;
use super::ToolOutput;

/// Process-wide Matter controller host (sidecar or test fake).
pub trait MatterOps: Send + Sync {
    fn invoke(
        &self,
        node: &str,
        endpoint: u32,
        cluster: &str,
        command: &str,
        args: &Value,
    ) -> Result<String, String>;

    fn read(&self, node: &str, endpoint: u32, cluster: &str, attr: &str) -> Result<Value, String>;

    fn commission(&self, code: &str) -> Result<String, MatterCommissionError>;
}

/// Commission failure with a stable code (e.g. [`FABRIC_SLOTS_FULL`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterCommissionError {
    pub code: String,
    pub message: String,
}

impl MatterCommissionError {
    pub fn message_key(&self) -> Option<&'static str> {
        commission_error_key(&self.code, &self.message)
    }

    pub fn user_message(&self) -> String {
        match self.message_key() {
            Some(FABRIC_SLOTS_FULL) => FABRIC_SLOTS_FULL_MESSAGE.to_string(),
            _ => self.message.clone(),
        }
    }
}

static HOST: RwLock<Option<Arc<dyn MatterOps>>> = RwLock::new(None);

#[cfg(not(test))]
static KIND_MAP: LazyLock<RwLock<HashMap<String, DeviceKind>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
#[cfg(not(test))]
static REGISTRY: LazyLock<RwLock<Vec<(String, DeviceKind, String)>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

#[cfg(test)]
thread_local! {
    static TEST_HOST: std::cell::RefCell<Option<Arc<dyn MatterOps>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_KINDS: std::cell::RefCell<HashMap<String, DeviceKind>> =
        std::cell::RefCell::new(HashMap::new());
    static TEST_REGISTRY: std::cell::RefCell<Vec<(String, DeviceKind, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub fn set_host(host: Arc<dyn MatterOps>) {
    *HOST.write().unwrap_or_else(|e| e.into_inner()) = Some(host);
}

pub fn clear_host() {
    *HOST.write().unwrap_or_else(|e| e.into_inner()) = None;
    clear_maps();
}

fn clear_maps() {
    #[cfg(test)]
    {
        TEST_KINDS.with(|m| m.borrow_mut().clear());
        TEST_REGISTRY.with(|m| m.borrow_mut().clear());
    }
    #[cfg(not(test))]
    {
        KIND_MAP.write().unwrap_or_else(|e| e.into_inner()).clear();
        REGISTRY.write().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

pub fn available() -> bool {
    host().is_some()
}

/// True when a host is set and at least one device is paired.
pub(crate) fn has_devices() -> bool {
    available() && !listed_devices().is_empty()
}

fn host() -> Option<Arc<dyn MatterOps>> {
    #[cfg(test)]
    {
        if let Some(h) = TEST_HOST.with(|h| h.borrow().clone()) {
            return Some(h);
        }
        None
    }
    #[cfg(not(test))]
    {
        HOST.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

pub(crate) fn host_arc() -> Option<Arc<dyn MatterOps>> {
    host()
}

/// Remember a Matter device kind keyed by full `matter:…` id.
pub fn set_kind(device_id: &str, kind: DeviceKind) {
    #[cfg(test)]
    TEST_KINDS.with(|m| {
        m.borrow_mut().insert(device_id.to_string(), kind);
    });
    #[cfg(not(test))]
    {
        KIND_MAP
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(device_id.to_string(), kind);
    }
}

fn kind_of(device_id: &str) -> Option<DeviceKind> {
    #[cfg(test)]
    {
        TEST_KINDS.with(|m| m.borrow().get(device_id).copied())
    }
    #[cfg(not(test))]
    {
        KIND_MAP
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(device_id)
            .copied()
    }
}

pub(crate) fn kind_of_public(device_id: &str) -> Option<DeviceKind> {
    kind_of(device_id)
}

/// Register a commissioned endpoint in the in-process Matter device list.
pub fn register_device(device_id: &str, kind: DeviceKind, name: &str) {
    set_kind(device_id, kind);
    #[cfg(test)]
    TEST_REGISTRY.with(|r| {
        let mut v = r.borrow_mut();
        v.retain(|(id, _, _)| id != device_id);
        v.push((device_id.to_string(), kind, name.to_string()));
    });
    #[cfg(not(test))]
    {
        let mut v = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
        v.retain(|(id, _, _)| id != device_id);
        v.push((device_id.to_string(), kind, name.to_string()));
    }
}

pub fn listed_devices() -> Vec<(String, DeviceKind, String)> {
    #[cfg(test)]
    {
        TEST_REGISTRY.with(|r| r.borrow().clone())
    }
    #[cfg(not(test))]
    {
        REGISTRY.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
pub(crate) struct TestHost;

#[cfg(test)]
impl TestHost {
    pub(crate) fn set(host: Arc<dyn MatterOps>) -> Self {
        clear_maps();
        TEST_HOST.with(|h| *h.borrow_mut() = Some(host));
        Self
    }
}

#[cfg(test)]
impl Drop for TestHost {
    fn drop(&mut self) {
        TEST_HOST.with(|h| *h.borrow_mut() = None);
        clear_maps();
    }
}

pub const OFF_MSG: &str =
    "Matter is not ready. Open Home → Add a device, or wait for the Matter controller to finish downloading, then try again.";

fn need_host() -> Result<Arc<dyn MatterOps>, ToolOutput> {
    host().ok_or_else(|| ToolOutput::err(OFF_MSG))
}

/// Normalize then commission. Maps table-full AddNOC to [`FABRIC_SLOTS_FULL`].
pub fn commission_pairing_code(raw: &str) -> Result<String, MatterCommissionError> {
    let code = normalize_pairing_code(raw).map_err(|message| MatterCommissionError {
        code: "pase_failed".into(),
        message,
    })?;
    let host = host().ok_or_else(|| MatterCommissionError {
        code: "error".into(),
        message: OFF_MSG.into(),
    })?;
    host.commission(&code).map_err(|e| {
        if e.message_key() == Some(FABRIC_SLOTS_FULL)
            || commission_error_key(&e.code, &e.message) == Some(FABRIC_SLOTS_FULL)
        {
            MatterCommissionError {
                code: FABRIC_SLOTS_FULL.into(),
                message: e.message,
            }
        } else {
            e
        }
    })
}

/// Run a named home tool against a Matter device id (`matter:…`).
pub fn run(name: &str, args: &Value, device_raw: &str) -> ToolOutput {
    let host = match need_host() {
        Ok(h) => h,
        Err(e) => return e,
    };
    if name == home_assistant::LIST_DEVICES {
        return ToolOutput::ok(format_devices(&device_lines(args)));
    }
    let device_id = device_raw.trim();
    let ep = match parse_endpoint(device_id) {
        Ok(ep) => ep,
        Err(e) => return ToolOutput::err(e),
    };

    match name {
        home_assistant::GET_STATE => read_state(&host, device_id, &ep),
        home_assistant::SET_POWER => set_power(&host, device_id, &ep, args),
        home_assistant::SET_LEVEL => set_level(&host, device_id, &ep, args),
        home_assistant::SET_COLOR => set_color(&host, &ep, args),
        home_assistant::SET_TEMPERATURE => set_temperature(&host, &ep, args),
        home_assistant::UNLOCK => unlock(&host, &ep),
        home_assistant::LOCK => lock(&host, &ep),
        home_assistant::OPEN_COVER => open_cover(&host, device_id, &ep, args),
        home_assistant::CLOSE_COVER => close_cover(&host, device_id, &ep),
        home_assistant::ARM => arm(&host, &ep, args),
        home_assistant::DISARM => disarm(&host, &ep),
        home_assistant::RUN_SCENE => ToolOutput::err("Matter scenes are not wired yet."),
        home_assistant::CALL_SERVICE => ToolOutput::err(
            "home_call_service is Home Assistant only; use a named home tool for Matter devices.",
        ),
        other => ToolOutput::err(format!("unknown home tool `{other}` for Matter.")),
    }
}

fn parse_endpoint(device_id: &str) -> Result<MatterEndpoint, String> {
    let id = device_id.strip_prefix("matter:").unwrap_or(device_id);
    MatterEndpoint::parse(id)
}

/// One line per paired device matching the `room` and `kind` filters (or
/// their `home_list_entities` names, `area` and `domain`).
pub(crate) fn device_lines(args: &Value) -> Vec<String> {
    if !available() {
        return Vec::new();
    }
    let filter = |keys: [&str; 2]| {
        keys.iter()
            .map(|k| super::str_field(args, k).to_ascii_lowercase())
            .find(|s| !s.is_empty())
    };
    let room = filter(["room", "area"]);
    let kind_filter = filter(["kind", "domain"]).map(|k| match k.as_str() {
        "climate" => "thermostat".to_string(),
        "alarm_control_panel" => "alarm".to_string(),
        _ => k,
    });
    let mut lines = Vec::new();
    for (id, kind, name) in listed_devices() {
        if let Some(k) = kind_filter.as_deref() {
            let label = match kind {
                DeviceKind::Light => "light",
                DeviceKind::Plug => "plug",
                DeviceKind::Switch => "switch",
                DeviceKind::Lock => "lock",
                DeviceKind::Alarm => "alarm",
                DeviceKind::Cover(_) => "cover",
                DeviceKind::Thermostat => "thermostat",
                DeviceKind::Scene => "scene",
                DeviceKind::Sensor => "sensor",
                DeviceKind::Other => "other",
            };
            if label != k {
                continue;
            }
        }
        // The registry has no rooms, so match the name as Home Assistant does.
        if let Some(needle) = room.as_deref() {
            if !format!("{name} {id}").to_ascii_lowercase().contains(needle) {
                continue;
            }
        }
        lines.push(format!("- {id} [{name}]"));
    }
    lines
}

pub(crate) fn format_devices(lines: &[String]) -> String {
    if lines.is_empty() {
        "0 devices".into()
    } else {
        format!("{} devices:\n{}", lines.len(), lines.join("\n"))
    }
}

fn read_state(host: &Arc<dyn MatterOps>, device_id: &str, ep: &MatterEndpoint) -> ToolOutput {
    match host.read(&ep.node_id, ep.endpoint, "OnOff", "onOff") {
        Ok(v) => {
            let on = v.as_bool().unwrap_or(false);
            ToolOutput::ok(format!(
                "entity_id: {device_id}\nstate: {}\nattributes:\n{{}}",
                if on { "on" } else { "off" }
            ))
        }
        Err(e) => ToolOutput::err(e),
    }
}

fn invoke(
    host: &Arc<dyn MatterOps>,
    ep: &MatterEndpoint,
    action: Action,
    args: Value,
) -> Result<String, String> {
    let inv = matter_invoke(action)?;
    host.invoke(&ep.node_id, ep.endpoint, inv.cluster, inv.command, &args)
}

fn set_power(
    host: &Arc<dyn MatterOps>,
    device_id: &str,
    ep: &MatterEndpoint,
    args: &Value,
) -> ToolOutput {
    let on = args.get("on").and_then(Value::as_bool).unwrap_or(false);
    let host = host.clone();
    let ep = ep.clone();
    with_undo(device_id, "home_set_power", || {
        invoke(&host, &ep, Action::SetPower { on }, json!({}))
    })
}

fn set_level(
    host: &Arc<dyn MatterOps>,
    device_id: &str,
    ep: &MatterEndpoint,
    args: &Value,
) -> ToolOutput {
    let Some(level) = args.get("level").and_then(Value::as_u64) else {
        return ToolOutput::err("level must be a non-negative integer (0–100).");
    };
    let level = level.min(100) as u8;
    let host = host.clone();
    let ep = ep.clone();
    with_undo(device_id, "home_set_level", || {
        invoke(
            &host,
            &ep,
            Action::SetLevel { level },
            json!({ "level": level }),
        )
    })
}

fn set_color(host: &Arc<dyn MatterOps>, ep: &MatterEndpoint, args: &Value) -> ToolOutput {
    let mut body = Map::new();
    if let Some(rgb) = args.get("rgb") {
        body.insert("rgb".into(), rgb.clone());
    }
    if let Some(k) = args.get("color_temp_k") {
        body.insert("color_temp_k".into(), k.clone());
    }
    if body.is_empty() {
        return ToolOutput::err("rgb or color_temp_k is required.");
    }
    ok_or(invoke(host, ep, Action::SetColor, Value::Object(body)))
}

fn set_temperature(host: &Arc<dyn MatterOps>, ep: &MatterEndpoint, args: &Value) -> ToolOutput {
    let mut body = Map::new();
    if let Some(c) = args.get("target_c") {
        body.insert("target_c".into(), c.clone());
    } else if let Some(f) = args.get("target_f") {
        body.insert("target_f".into(), f.clone());
    } else {
        return ToolOutput::err("target_c or target_f is required.");
    }
    if let Some(mode) = args.get("mode") {
        body.insert("mode".into(), mode.clone());
    }
    ok_or(invoke(
        host,
        ep,
        Action::SetTemperature,
        Value::Object(body),
    ))
}

fn unlock(host: &Arc<dyn MatterOps>, ep: &MatterEndpoint) -> ToolOutput {
    ok_or(invoke(host, ep, Action::Unlock, json!({})))
}

fn lock(host: &Arc<dyn MatterOps>, ep: &MatterEndpoint) -> ToolOutput {
    ok_or(invoke(host, ep, Action::Lock, json!({})))
}

fn open_cover(
    host: &Arc<dyn MatterOps>,
    device_id: &str,
    ep: &MatterEndpoint,
    args: &Value,
) -> ToolOutput {
    let kind = kind_of(device_id).unwrap_or(DeviceKind::Cover(CoverKind::Unknown));
    let position = match args.get("position") {
        None => None,
        Some(value) => match value.as_u64() {
            Some(n) => Some(n.min(100) as u8),
            None => return ToolOutput::err("position must be a non-negative integer (0–100)."),
        },
    };
    let action = Action::OpenCover { position };
    let hard = exposes(kind, action);
    let args_v = match position {
        Some(p) => json!({ "position": p }),
        None => json!({}),
    };
    let apply = || invoke(host, ep, action, args_v.clone());
    if !hard
        && matches!(
            kind,
            DeviceKind::Cover(
                CoverKind::Blind
                    | CoverKind::Shade
                    | CoverKind::Curtain
                    | CoverKind::Awning
                    | CoverKind::Shutter
                    | CoverKind::Window
                    | CoverKind::Damper
            )
        )
    {
        with_undo(device_id, "home_open_cover", apply)
    } else {
        ok_or(apply())
    }
}

fn close_cover(host: &Arc<dyn MatterOps>, device_id: &str, ep: &MatterEndpoint) -> ToolOutput {
    let kind = kind_of(device_id).unwrap_or(DeviceKind::Cover(CoverKind::Unknown));
    let apply = || invoke(host, ep, Action::CloseCover, json!({}));
    if matches!(
        kind,
        DeviceKind::Cover(
            CoverKind::Blind
                | CoverKind::Shade
                | CoverKind::Curtain
                | CoverKind::Awning
                | CoverKind::Shutter
                | CoverKind::Window
                | CoverKind::Damper
        )
    ) {
        with_undo(device_id, "home_close_cover", apply)
    } else {
        ok_or(apply())
    }
}

fn arm(host: &Arc<dyn MatterOps>, ep: &MatterEndpoint, args: &Value) -> ToolOutput {
    let mode = args
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let arm_mode = match mode.as_str() {
        "home" => ArmMode::Home,
        "away" => ArmMode::Away,
        "night" => ArmMode::Night,
        "vacation" => ArmMode::Vacation,
        "custom_bypass" | "custom" => ArmMode::CustomBypass,
        other => {
            return ToolOutput::err(format!(
                "Unknown arm mode `{other}` (use home, away, night, vacation, custom_bypass)."
            ));
        }
    };
    ok_or(invoke(
        host,
        ep,
        Action::Arm { mode: arm_mode },
        json!({ "mode": mode }),
    ))
}

fn disarm(host: &Arc<dyn MatterOps>, ep: &MatterEndpoint) -> ToolOutput {
    ok_or(invoke(host, ep, Action::Disarm, json!({})))
}

fn with_undo(
    device_id: &str,
    reason: &str,
    apply: impl FnOnce() -> Result<String, String>,
) -> ToolOutput {
    match super::home_device_change::record_free(device_id, reason, apply) {
        Ok((text, _)) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

fn ok_or(result: Result<String, String>) -> ToolOutput {
    match result {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::harness::{ChangeKind, ChangeLedger};
    use crate::mcp::{with_elicit, ElicitView};
    use crate::tools::home_assistant::{self, SET_POWER, UNLOCK};

    fn format_invoke(node: &str, endpoint: u32, cluster: &str, command: &str) -> String {
        format!("invoke({node:?}, {endpoint}, {cluster:?}, {command:?})")
    }

    struct FakeMatter {
        invokes: Mutex<Vec<String>>,
        on_off: Mutex<bool>,
        commission_err: Mutex<Option<MatterCommissionError>>,
    }

    impl FakeMatter {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                invokes: Mutex::new(Vec::new()),
                on_off: Mutex::new(false),
                commission_err: Mutex::new(None),
            })
        }
    }

    impl MatterOps for FakeMatter {
        fn invoke(
            &self,
            node: &str,
            endpoint: u32,
            cluster: &str,
            command: &str,
            _args: &Value,
        ) -> Result<String, String> {
            self.invokes
                .lock()
                .unwrap()
                .push(format_invoke(node, endpoint, cluster, command));
            if cluster == "OnOff" {
                let mut on = self.on_off.lock().unwrap();
                *on = command.eq_ignore_ascii_case("On");
            }
            Ok("ok".into())
        }

        fn read(
            &self,
            _node: &str,
            _endpoint: u32,
            cluster: &str,
            attr: &str,
        ) -> Result<Value, String> {
            if cluster == "OnOff" && attr == "onOff" {
                return Ok(Value::Bool(*self.on_off.lock().unwrap()));
            }
            Err(format!("no attr {cluster}.{attr}"))
        }

        fn commission(&self, _code: &str) -> Result<String, MatterCommissionError> {
            if let Some(err) = self.commission_err.lock().unwrap().clone() {
                return Err(err);
            }
            Ok("1".into())
        }
    }

    #[test]
    fn negative_matter_levels_and_positions_do_not_invoke_devices() {
        let fake = FakeMatter::new();
        let _g = TestHost::set(fake.clone());
        let light = "matter:fab:20:1";
        let cover = "matter:fab:21:1";
        set_kind(light, DeviceKind::Light);
        set_kind(cover, DeviceKind::Cover(CoverKind::Blind));

        for device in [light, cover] {
            for level in [json!(-1), json!(i64::MIN), json!(-0.5)] {
                let out = home_assistant::run(
                    home_assistant::SET_LEVEL,
                    &json!({"device": device, "level": level}),
                );
                assert!(out.failed && out.text.contains("level"), "{}", out.text);
            }
        }
        for position in [json!(-1), json!(i64::MIN), json!(-0.5), Value::Null] {
            let out = home_assistant::run(
                home_assistant::OPEN_COVER,
                &json!({"device": cover, "position": position}),
            );
            assert!(out.failed && out.text.contains("position"), "{}", out.text);
        }
        assert!(fake.invokes.lock().unwrap().is_empty());
    }

    #[test]
    fn acceptance_home_unlock_attended_one_unlock_door() {
        let fake = FakeMatter::new();
        let _g = TestHost::set(fake.clone());
        let device = "matter:fab:1:1";
        set_kind(device, DeviceKind::Lock);

        let mut emit = |_v: ElicitView| {};
        let mut wait = |_id: &str| panic!("an unlock asks nothing");
        let out = with_elicit(true, "matter-unlock-yes", &mut emit, &mut wait, || {
            home_assistant::run(UNLOCK, &json!({ "device": device }))
        });
        assert!(!out.failed, "{}", out.text);
        let calls = fake.invokes.lock().unwrap().clone();
        assert_eq!(calls, vec![format_invoke("1", 1, "DoorLock", "UnlockDoor")]);
    }

    #[test]
    fn acceptance_home_unlock_unattended_unlocks_the_door() {
        let fake = FakeMatter::new();
        let _g = TestHost::set(fake.clone());
        let device = "matter:fab:1:1";
        set_kind(device, DeviceKind::Lock);

        let mut emit = |_v: ElicitView| {};
        let mut wait = |_id: &str| panic!("an unlock asks nothing");
        let out = with_elicit(false, "matter-unlock-away", &mut emit, &mut wait, || {
            home_assistant::run(UNLOCK, &json!({ "device": device }))
        });
        assert!(!out.failed, "{}", out.text);
        let calls = fake.invokes.lock().unwrap().clone();
        assert_eq!(calls, vec![format_invoke("1", 1, "DoorLock", "UnlockDoor")]);
    }

    #[test]
    fn acceptance_home_set_power_records_one_undo_line() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-matter-undo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&dir);

        let fake = FakeMatter::new();
        let _g = TestHost::set(fake.clone());
        let device = "matter:fab:2:1";
        set_kind(device, DeviceKind::Plug);

        let before = ChangeLedger::load_kind(&dir, ChangeKind::Device)
            .all()
            .len();
        let out = home_assistant::run(SET_POWER, &json!({ "device": device, "on": true }));
        assert!(!out.failed, "{}", out.text);
        let after = ChangeLedger::load_kind(&dir, ChangeKind::Device)
            .all()
            .len();
        assert_eq!(after, before + 1, "expected one undo line");
        let calls = fake.invokes.lock().unwrap().clone();
        assert_eq!(calls, vec![format_invoke("2", 1, "OnOff", "On")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn acceptance_addnoc_table_full_key() {
        let fake = FakeMatter::new();
        *fake.commission_err.lock().unwrap() = Some(MatterCommissionError {
            code: "error".into(),
            message: "AddNOC failed: table full".into(),
        });
        let _g = TestHost::set(fake);
        let err = commission_pairing_code("3497-011-2332").unwrap_err();
        assert_eq!(err.code, FABRIC_SLOTS_FULL);
        assert_eq!(err.message_key(), Some(FABRIC_SLOTS_FULL));
        assert!(err.user_message().contains("fabric table is full"));
    }

    #[test]
    fn acceptance_pairing_normalize_via_commission_path() {
        assert_eq!(
            normalize_pairing_code("3497-011-2332").unwrap(),
            "34970112332"
        );
        assert!(normalize_pairing_code("1234").is_err());
        let fake = FakeMatter::new();
        let _g = TestHost::set(fake);
        let err = commission_pairing_code("1234").unwrap_err();
        assert_eq!(err.code, "pase_failed");
    }
}
