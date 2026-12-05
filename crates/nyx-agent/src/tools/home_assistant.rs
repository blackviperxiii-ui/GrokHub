//! First-class Home Assistant tools. Offered only when the app registers a
//! host (consent + URL + token). Physical-access steps (unlock, open a
//! garage/gate/door, disarm) ask the person first via [`ask_choice`], even
//! under Always, and refuse when nobody is here.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
#[cfg(not(test))]
use std::sync::LazyLock;

use nyx_core::home_devices::{exposes, Action, ArmMode, CoverKind, DeviceKind};
use serde_json::{json, Map, Value};

use super::{str_field, ToolOutput};
use crate::harness::HardClass;
use crate::mcp;

pub const LIST_ENTITIES: &str = "home_list_entities";
pub const GET_STATE: &str = "home_get_state";
pub const LIST_SERVICES: &str = "home_list_services";
pub const CALL_SERVICE: &str = "home_call_service";
pub const UNLOCK: &str = "home_unlock";
pub const LOCK: &str = "home_lock";
pub const OPEN_COVER: &str = "home_open_cover";
pub const DISARM: &str = "home_disarm";

/// One step inside a script or automation sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptStep {
    pub domain: String,
    pub service: String,
    pub entity_id: Option<String>,
}

/// Known script/automation body. Missing from the map means opaque (fail closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptBody {
    Opaque,
    Steps(Vec<ScriptStep>),
}

/// The app side: already checked consent and credentials.
pub trait HomeAssistantOps: Send + Sync {
    fn list_entities(&self, domain: Option<&str>, area: Option<&str>) -> Result<String, String>;
    fn get_state(&self, entity_id: &str) -> Result<String, String>;
    fn list_services(&self, domain: Option<&str>) -> Result<String, String>;
    fn call_service(
        &self,
        domain: &str,
        service: &str,
        entity_id: Option<&str>,
        data: Option<&Map<String, Value>>,
    ) -> Result<String, String>;
}

static HOST: RwLock<Option<Arc<dyn HomeAssistantOps>>> = RwLock::new(None);
#[cfg(not(test))]
static KIND_MAP: LazyLock<RwLock<HashMap<String, DeviceKind>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
#[cfg(not(test))]
static SCRIPT_MAP: LazyLock<RwLock<HashMap<String, ScriptBody>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
#[cfg(not(test))]
static PENDING_SILENCE: RwLock<Option<String>> = RwLock::new(None);

#[cfg(test)]
thread_local! {
    static TEST_HOST: std::cell::RefCell<Option<Arc<dyn HomeAssistantOps>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_KINDS: std::cell::RefCell<HashMap<String, DeviceKind>> =
        std::cell::RefCell::new(HashMap::new());
    static TEST_SCRIPTS: std::cell::RefCell<HashMap<String, ScriptBody>> =
        std::cell::RefCell::new(HashMap::new());
    static TEST_SILENCE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

pub fn set_host(host: Arc<dyn HomeAssistantOps>) {
    *HOST.write().unwrap_or_else(|e| e.into_inner()) = Some(host);
}

pub fn clear_host() {
    *HOST.write().unwrap_or_else(|e| e.into_inner()) = None;
    clear_kind_and_script_maps();
    let _ = take_pending_silence();
}

fn clear_kind_and_script_maps() {
    #[cfg(test)]
    {
        TEST_KINDS.with(|m| m.borrow_mut().clear());
        TEST_SCRIPTS.with(|m| m.borrow_mut().clear());
    }
    #[cfg(not(test))]
    {
        KIND_MAP.write().unwrap_or_else(|e| e.into_inner()).clear();
        SCRIPT_MAP
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

/// Set or clear the device kind for an entity id (e.g. `cover.garage`).
pub fn set_kind(entity_id: &str, kind: DeviceKind) {
    #[cfg(test)]
    TEST_KINDS.with(|m| {
        m.borrow_mut().insert(entity_id.to_string(), kind);
    });
    #[cfg(not(test))]
    {
        KIND_MAP
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(entity_id.to_string(), kind);
    }
}

/// Remember a script or automation's sequence for physical-access resolution.
pub fn set_script_body(entity_id: &str, body: ScriptBody) {
    #[cfg(test)]
    TEST_SCRIPTS.with(|m| {
        m.borrow_mut().insert(entity_id.to_string(), body);
    });
    #[cfg(not(test))]
    {
        SCRIPT_MAP
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(entity_id.to_string(), body);
    }
}

#[cfg(test)]
pub(crate) fn clear_maps() {
    TEST_KINDS.with(|m| m.borrow_mut().clear());
    TEST_SCRIPTS.with(|m| m.borrow_mut().clear());
    TEST_SILENCE.with(|s| *s.borrow_mut() = None);
}

fn kind_of(entity_id: &str) -> Option<DeviceKind> {
    #[cfg(test)]
    {
        TEST_KINDS.with(|m| m.borrow().get(entity_id).copied())
    }
    #[cfg(not(test))]
    {
        KIND_MAP
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(entity_id)
            .copied()
    }
}

fn script_body(entity_id: &str) -> Option<ScriptBody> {
    #[cfg(test)]
    {
        TEST_SCRIPTS.with(|m| m.borrow().get(entity_id).cloned())
    }
    #[cfg(not(test))]
    {
        SCRIPT_MAP
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(entity_id)
            .cloned()
    }
}

fn set_pending_silence(entity_id: Option<&str>) {
    #[cfg(test)]
    TEST_SILENCE.with(|s| *s.borrow_mut() = entity_id.map(str::to_string));
    #[cfg(not(test))]
    {
        *PENDING_SILENCE.write().unwrap_or_else(|e| e.into_inner()) =
            entity_id.map(str::to_string);
    }
}

fn take_pending_silence() -> Option<String> {
    #[cfg(test)]
    {
        TEST_SILENCE.with(|s| s.borrow_mut().take())
    }
    #[cfg(not(test))]
    {
        PENDING_SILENCE
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

/// One-tap Silence undo after `alarm_trigger`. Sends
/// `alarm_control_panel.alarm_silence` to the pending entity.
pub fn apply_silence_undo() -> Result<String, String> {
    let entity = take_pending_silence().ok_or_else(|| "no Silence undo pending".to_string())?;
    let host = host().ok_or_else(|| OFF_MSG.to_string())?;
    host.call_service(
        "alarm_control_panel",
        "alarm_silence",
        Some(entity.as_str()),
        None,
    )
}

#[cfg(test)]
pub(crate) struct TestHost;

#[cfg(test)]
impl TestHost {
    pub(crate) fn set(host: Arc<dyn HomeAssistantOps>) -> Self {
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

fn host() -> Option<Arc<dyn HomeAssistantOps>> {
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

/// Tools are offered only where the app hosts them with consent.
pub fn available() -> bool {
    host().is_some()
}

pub const OFF_MSG: &str =
    "Home Assistant is off. Turn it on under Settings → Your PC → PC helpers, add the address and a long-lived access token, then try again.";

const SAID_NO: &str = "you said no";
const UNATTENDED: &str =
    "Nobody is at the app to approve physical access, so this step did not run.";

fn need_host() -> Result<Arc<dyn HomeAssistantOps>, ToolOutput> {
    host().ok_or_else(|| ToolOutput::err(OFF_MSG))
}

/// Hard class for a home tool call, or `None` when free.
pub(crate) fn exposure_class(name: &str, arguments: &str) -> Option<HardClass> {
    let leaf = name.rsplit("__").next().unwrap_or(name);
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    match leaf {
        UNLOCK | DISARM => Some(HardClass::PhysicalAccess),
        LOCK => None,
        OPEN_COVER => {
            let device = device_entity(&args).unwrap_or_default();
            let kind = kind_of(&device).unwrap_or(DeviceKind::Cover(CoverKind::Unknown));
            exposes(kind, Action::OpenCover { position: cover_position(&args) })
                .then_some(HardClass::PhysicalAccess)
        }
        CALL_SERVICE => call_service_exposure(&args),
        _ => None,
    }
}

fn call_service_exposure(args: &Value) -> Option<HardClass> {
    let domain = str_field(args, "domain");
    let service = str_field(args, "service");
    if domain.is_empty() || service.is_empty() {
        return None;
    }
    let entity_id = opt_str(args, "entity_id");
    if domain == "script" || (domain == "automation" && service == "trigger") {
        return script_exposure(entity_id.as_deref().unwrap_or(""), &domain, &service);
    }
    let action = service_action(&domain, &service, entity_id.as_deref(), args)?;
    let kind = resolve_kind(entity_id.as_deref(), &domain, action);
    exposes(kind, action).then_some(HardClass::PhysicalAccess)
}

fn script_exposure(entity_id: &str, domain: &str, service: &str) -> Option<HardClass> {
    let id = if entity_id.is_empty() {
        format!("{domain}.{service}")
    } else if entity_id.contains('.') {
        entity_id.to_string()
    } else {
        format!("{domain}.{entity_id}")
    };
    match script_body(&id) {
        None | Some(ScriptBody::Opaque) => Some(HardClass::PhysicalAccess),
        Some(ScriptBody::Steps(steps)) => {
            for step in &steps {
                let args = json!({
                    "domain": step.domain,
                    "service": step.service,
                    "entity_id": step.entity_id,
                });
                if call_service_exposure(&args).is_some() {
                    return Some(HardClass::PhysicalAccess);
                }
            }
            None
        }
    }
}

fn service_action(
    domain: &str,
    service: &str,
    entity_id: Option<&str>,
    args: &Value,
) -> Option<Action> {
    match (domain, service) {
        ("lock", "unlock") | ("lock", "open") => Some(Action::Unlock),
        ("lock", "lock") => Some(Action::Lock),
        ("alarm_control_panel", "alarm_disarm") => Some(Action::Disarm),
        ("alarm_control_panel", "alarm_arm_home") => Some(Action::Arm {
            mode: ArmMode::Home,
        }),
        ("alarm_control_panel", "alarm_arm_away") => Some(Action::Arm {
            mode: ArmMode::Away,
        }),
        ("alarm_control_panel", "alarm_arm_night") => Some(Action::Arm {
            mode: ArmMode::Night,
        }),
        ("alarm_control_panel", "alarm_arm_vacation") => Some(Action::Arm {
            mode: ArmMode::Vacation,
        }),
        ("alarm_control_panel", "alarm_arm_custom_bypass") => Some(Action::Arm {
            mode: ArmMode::CustomBypass,
        }),
        ("alarm_control_panel", "alarm_trigger" | "alarm_silence") => None,
        ("cover", "open_cover") => Some(Action::OpenCover {
            position: cover_position(args),
        }),
        ("cover", "close_cover") => Some(Action::CloseCover),
        ("cover", "toggle") => Some(Action::OpenCover { position: None }),
        ("cover", "set_cover_position") => {
            let pos = cover_position(args).unwrap_or(0);
            if pos > 0 {
                Some(Action::OpenCover {
                    position: Some(pos),
                })
            } else {
                Some(Action::CloseCover)
            }
        }
        ("homeassistant", "toggle" | "turn_on") => {
            let id = entity_id.unwrap_or("");
            if id.starts_with("lock.") {
                Some(Action::Unlock)
            } else if id.starts_with("cover.") {
                Some(Action::OpenCover { position: None })
            } else if id.starts_with("alarm_control_panel.") {
                Some(Action::Disarm)
            } else {
                None
            }
        }
        ("light" | "switch" | "input_boolean", "turn_on") => Some(Action::SetPower { on: true }),
        ("light" | "switch" | "input_boolean", "turn_off") => Some(Action::SetPower { on: false }),
        _ => None,
    }
}

fn resolve_kind(entity_id: Option<&str>, domain: &str, action: Action) -> DeviceKind {
    if let Some(id) = entity_id {
        if let Some(k) = kind_of(id) {
            return k;
        }
        if let Some(k) = kind_from_domain_prefix(id) {
            return k;
        }
    }
    match (domain, action) {
        ("lock", _) => DeviceKind::Lock,
        ("alarm_control_panel", _) => DeviceKind::Alarm,
        ("cover", Action::OpenCover { .. } | Action::CloseCover) => {
            // Missing map entry fails closed for open.
            DeviceKind::Cover(CoverKind::Unknown)
        }
        ("light", _) => DeviceKind::Light,
        ("switch" | "input_boolean", _) => DeviceKind::Switch,
        _ => DeviceKind::Other,
    }
}

fn kind_from_domain_prefix(entity_id: &str) -> Option<DeviceKind> {
    let domain = entity_id.split_once('.')?.0;
    match domain {
        "lock" => Some(DeviceKind::Lock),
        "alarm_control_panel" => Some(DeviceKind::Alarm),
        "cover" => None, // needs map; caller uses Unknown for open
        "light" => Some(DeviceKind::Light),
        "switch" | "input_boolean" => Some(DeviceKind::Switch),
        _ => None,
    }
}

fn cover_position(args: &Value) -> Option<u8> {
    args.get("data")
        .and_then(|d| d.get("position"))
        .or_else(|| args.get("position"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_i64().map(|n| n as u64))
                .or_else(|| v.as_f64().map(|n| n as u64))
        })
        .map(|n| n.min(100) as u8)
}

fn device_entity(args: &Value) -> Option<String> {
    let raw = opt_str(args, "device").or_else(|| opt_str(args, "entity_id"))?;
    if let Some(rest) = raw.strip_prefix("ha:") {
        Some(rest.to_string())
    } else {
        Some(raw)
    }
}

/// Native home tools the physical-access rail allows.
pub(crate) fn is_native_home_tool(name: &str) -> bool {
    let leaf = name.rsplit("__").next().unwrap_or(name);
    matches!(
        leaf,
        CALL_SERVICE | UNLOCK | LOCK | OPEN_COVER | DISARM | LIST_ENTITIES | GET_STATE | LIST_SERVICES
    ) && !name.contains("__")
}

pub fn list_entities_schema() -> Value {
    json!({
        "name": LIST_ENTITIES,
        "description": "List Home Assistant entities (local devices), optionally filtered by domain or area/name.",
        "parameters": {
            "type": "object",
            "properties": {
                "domain": {
                    "type": "string",
                    "description": "Optional domain filter, e.g. light, switch, climate, sensor."
                },
                "area": {
                    "type": "string",
                    "description": "Optional room or friendly-name needle, e.g. kitchen."
                }
            },
            "additionalProperties": false
        }
    })
}

pub fn get_state_schema() -> Value {
    json!({
        "name": GET_STATE,
        "description": "Read one Home Assistant entity's state and attributes.",
        "parameters": {
            "type": "object",
            "properties": {
                "entity_id": {
                    "type": "string",
                    "description": "Entity id, e.g. light.living_room."
                }
            },
            "required": ["entity_id"],
            "additionalProperties": false
        }
    })
}

pub fn list_services_schema() -> Value {
    json!({
        "name": LIST_SERVICES,
        "description": "List Home Assistant services (actions) available for local device control.",
        "parameters": {
            "type": "object",
            "properties": {
                "domain": {
                    "type": "string",
                    "description": "Optional domain filter, e.g. light or climate."
                }
            },
            "additionalProperties": false
        }
    })
}

pub fn call_service_schema() -> Value {
    json!({
        "name": CALL_SERVICE,
        "description": "Call a Home Assistant service to control a local device. Dangerous host/script domains are blocked. Unlock, open garage/gate/door, and disarm ask first.",
        "parameters": {
            "type": "object",
            "properties": {
                "domain": {
                    "type": "string",
                    "description": "Service domain, e.g. light, switch, climate."
                },
                "service": {
                    "type": "string",
                    "description": "Service name, e.g. turn_on, turn_off, set_temperature."
                },
                "entity_id": {
                    "type": "string",
                    "description": "Optional target entity id."
                },
                "data": {
                    "type": "object",
                    "description": "Optional extra service data (brightness, temperature, …)."
                }
            },
            "required": ["domain", "service"],
            "additionalProperties": false
        }
    })
}

pub fn unlock_schema() -> Value {
    json!({
        "name": UNLOCK,
        "description": "Unlock a lock. Asks the person first, even under Always Allow.",
        "parameters": {
            "type": "object",
            "properties": {
                "device": {
                    "type": "string",
                    "description": "Device id, e.g. ha:lock.front."
                }
            },
            "required": ["device"],
            "additionalProperties": false
        }
    })
}

pub fn lock_schema() -> Value {
    json!({
        "name": LOCK,
        "description": "Lock a lock. Runs freely (securing the home).",
        "parameters": {
            "type": "object",
            "properties": {
                "device": {
                    "type": "string",
                    "description": "Device id, e.g. ha:lock.front."
                }
            },
            "required": ["device"],
            "additionalProperties": false
        }
    })
}

pub fn open_cover_schema() -> Value {
    json!({
        "name": OPEN_COVER,
        "description": "Open a cover. Garage, gate, and door ask first; blinds and shades run freely.",
        "parameters": {
            "type": "object",
            "properties": {
                "device": {
                    "type": "string",
                    "description": "Device id, e.g. ha:cover.garage."
                },
                "position": {
                    "type": "integer",
                    "description": "Optional open position 0–100."
                }
            },
            "required": ["device"],
            "additionalProperties": false
        }
    })
}

pub fn disarm_schema() -> Value {
    json!({
        "name": DISARM,
        "description": "Disarm a security system. Asks the person first, even under Always Allow.",
        "parameters": {
            "type": "object",
            "properties": {
                "device": {
                    "type": "string",
                    "description": "Device id, e.g. ha:alarm_control_panel.house."
                }
            },
            "required": ["device"],
            "additionalProperties": false
        }
    })
}

fn ask_physical(message: &str, confirm: &str) -> Result<(), ToolOutput> {
    if !mcp::attended() {
        return Err(ToolOutput::err(UNATTENDED));
    }
    match mcp::ask_choice("home", message, confirm, &[confirm, "Cancel"]) {
        Some(label) if label == confirm => Ok(()),
        Some(_) | None => Err(ToolOutput::err(SAID_NO)),
    }
}

fn confirm_label(domain: &str, service: &str) -> &'static str {
    match (domain, service) {
        ("lock", "unlock") | ("lock", "open") => "Unlock",
        ("alarm_control_panel", "alarm_disarm") => "Disarm",
        ("cover", _) => "Open",
        ("script", _) | ("automation", _) => "Run",
        _ => "Allow",
    }
}

pub fn run(name: &str, args: &Value) -> ToolOutput {
    let host = match need_host() {
        Ok(h) => h,
        Err(e) => return e,
    };
    let result = match name {
        LIST_ENTITIES => {
            let domain = opt_str(args, "domain");
            let area = opt_str(args, "area");
            host.list_entities(domain.as_deref(), area.as_deref())
        }
        GET_STATE => {
            let id = str_field(args, "entity_id");
            if id.is_empty() {
                return ToolOutput::err("entity_id is required.");
            }
            host.get_state(&id)
        }
        LIST_SERVICES => {
            let domain = opt_str(args, "domain");
            host.list_services(domain.as_deref())
        }
        CALL_SERVICE => return run_call_service(&host, args),
        UNLOCK => {
            let entity = match device_entity(args) {
                Some(e) if !e.is_empty() => e,
                _ => return ToolOutput::err("device is required."),
            };
            if let Err(e) = ask_physical(&format!("Unlock {entity}?"), "Unlock") {
                return e;
            }
            host.call_service("lock", "unlock", Some(entity.as_str()), None)
        }
        LOCK => {
            let entity = match device_entity(args) {
                Some(e) if !e.is_empty() => e,
                _ => return ToolOutput::err("device is required."),
            };
            host.call_service("lock", "lock", Some(entity.as_str()), None)
        }
        OPEN_COVER => {
            let entity = match device_entity(args) {
                Some(e) if !e.is_empty() => e,
                _ => return ToolOutput::err("device is required."),
            };
            let args_json = args.to_string();
            if exposure_class(OPEN_COVER, &args_json).is_some() {
                if let Err(e) = ask_physical(&format!("Open {entity}?"), "Open") {
                    return e;
                }
            }
            let mut data = Map::new();
            if let Some(pos) = cover_position(args) {
                data.insert("position".into(), json!(pos));
            }
            let data_ref = if data.is_empty() { None } else { Some(&data) };
            host.call_service("cover", "open_cover", Some(entity.as_str()), data_ref)
        }
        DISARM => {
            let entity = match device_entity(args) {
                Some(e) if !e.is_empty() => e,
                _ => return ToolOutput::err("device is required."),
            };
            if let Err(e) = ask_physical(&format!("Disarm {entity}?"), "Disarm") {
                return e;
            }
            host.call_service(
                "alarm_control_panel",
                "alarm_disarm",
                Some(entity.as_str()),
                None,
            )
        }
        other => return ToolOutput::err(format!("Unknown Home Assistant tool `{other}`.")),
    };
    match result {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

fn run_call_service(host: &Arc<dyn HomeAssistantOps>, args: &Value) -> ToolOutput {
    let domain = str_field(args, "domain");
    let service = str_field(args, "service");
    if domain.is_empty() || service.is_empty() {
        return ToolOutput::err("domain and service are required.");
    }
    let entity_id = opt_str(args, "entity_id");
    let data = args.get("data").and_then(Value::as_object);
    let args_json = args.to_string();
    if exposure_class(CALL_SERVICE, &args_json).is_some() {
        let target = entity_id.as_deref().unwrap_or("device");
        let confirm = confirm_label(&domain, &service);
        if let Err(e) = ask_physical(
            &format!("{confirm} {target}? ({domain}.{service})"),
            confirm,
        ) {
            return e;
        }
    }
    match host.call_service(&domain, &service, entity_id.as_deref(), data) {
        Ok(text) => {
            if domain == "alarm_control_panel" && service == "alarm_trigger" {
                set_pending_silence(entity_id.as_deref());
                ToolOutput::ok(format!(
                    "{text}\nSilence undo ready for {}.",
                    entity_id.as_deref().unwrap_or("alarm")
                ))
            } else {
                ToolOutput::ok(text)
            }
        }
        Err(err) => ToolOutput::err(err),
    }
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    let s = str_field(args, key);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::harness::{hard_class, HardClass};
    use crate::mcp::{with_elicit, ElicitAnswer, ElicitView};

    struct Fake {
        calls: Mutex<Vec<String>>,
    }

    impl HomeAssistantOps for Fake {
        fn list_entities(
            &self,
            domain: Option<&str>,
            area: Option<&str>,
        ) -> Result<String, String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("list:{domain:?}:{area:?}"));
            Ok("1 entities:\n- light.a [on] A".into())
        }
        fn get_state(&self, entity_id: &str) -> Result<String, String> {
            self.calls.lock().unwrap().push(format!("get:{entity_id}"));
            Ok(format!(
                "entity_id: {entity_id}\nstate: on\nattributes:\n{{}}"
            ))
        }
        fn list_services(&self, domain: Option<&str>) -> Result<String, String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("services:{domain:?}"));
            Ok("1 domains:\n- light: turn_on".into())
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
    fn without_a_host_tools_are_off() {
        assert!(!available());
        let out = run(LIST_ENTITIES, &json!({}));
        assert!(out.failed);
        assert!(out.text.contains("Home Assistant is off"));
    }

    #[test]
    fn with_a_host_list_and_call_reach_it() {
        let fake = Arc::new(Fake {
            calls: Mutex::new(Vec::new()),
        });
        let _g = TestHost::set(fake.clone());
        assert!(available());
        let listed = run(LIST_ENTITIES, &json!({"domain":"light"}));
        assert!(!listed.failed);
        assert!(listed.text.contains("light.a"));
        let called = run(
            CALL_SERVICE,
            &json!({"domain":"light","service":"turn_on","entity_id":"light.a"}),
        );
        assert!(!called.failed);
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                "list:Some(\"light\"):None".to_string(),
                "call:light.turn_on:light.a".to_string()
            ]
        );
    }

    #[test]
    fn hard_class_literal_acceptance() {
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"lock","service":"unlock","entity_id":"lock.front"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"light","service":"turn_on","entity_id":"light.kitchen"}"#
            ),
            None
        );
        set_kind("cover.garage", DeviceKind::Cover(CoverKind::Garage));
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"homeassistant","service":"toggle","entity_id":"cover.garage"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        set_kind("cover.living_blind", DeviceKind::Cover(CoverKind::Blind));
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"cover","service":"open_cover","entity_id":"cover.living_blind"}"#
            ),
            None
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"alarm_control_panel","service":"alarm_trigger","entity_id":"alarm_control_panel.house"}"#
            ),
            None
        );
        assert_eq!(
            hard_class(UNLOCK, r#"{"device":"ha:lock.front"}"#),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(hard_class(LOCK, r#"{"device":"ha:lock.front"}"#), None);
        clear_maps();
    }

    #[test]
    fn script_resolve_lights_unlock_and_opaque() {
        set_script_body(
            "script.lights_on",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "light".into(),
                service: "turn_on".into(),
                entity_id: Some("light.kitchen".into()),
            }]),
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"script","service":"turn_on","entity_id":"script.lights_on"}"#
            ),
            None
        );
        set_script_body(
            "script.unlock_front",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "lock".into(),
                service: "unlock".into(),
                entity_id: Some("lock.front".into()),
            }]),
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"script","service":"turn_on","entity_id":"script.unlock_front"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        set_script_body("script.opaque", ScriptBody::Opaque);
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"script","service":"turn_on","entity_id":"script.opaque"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        clear_maps();
    }

    #[test]
    fn always_attended_unlock_cancel_and_unattended() {
        let fake = Arc::new(Fake {
            calls: Mutex::new(Vec::new()),
        });
        let _g = TestHost::set(fake.clone());
        let args = json!({"domain":"lock","service":"unlock","entity_id":"lock.front"});

        let mut emit = |_v: ElicitView| {};
        let mut wait = |_id: &str| ElicitAnswer::Accept(json!({"answer":"Unlock"}));
        let out = with_elicit(true, "home-unlock-yes", &mut emit, &mut wait, || {
            run(CALL_SERVICE, &args)
        });
        assert!(!out.failed);
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec!["call:lock.unlock:lock.front".to_string()]
        );

        fake.calls.lock().unwrap().clear();
        let mut wait = |_id: &str| ElicitAnswer::Accept(json!({"answer":"Cancel"}));
        let out = with_elicit(true, "home-unlock-no", &mut emit, &mut wait, || {
            run(CALL_SERVICE, &args)
        });
        assert!(out.failed);
        assert!(out.text.contains("you said no"));
        assert_eq!(fake.calls.lock().unwrap().clone(), Vec::<String>::new());

        fake.calls.lock().unwrap().clear();
        let mut cards = 0usize;
        let mut emit = |_v: ElicitView| {
            cards += 1;
        };
        let mut wait = |_id: &str| panic!("unattended must not wait");
        let out = with_elicit(false, "home-unlock-away", &mut emit, &mut wait, || {
            run(CALL_SERVICE, &args)
        });
        assert!(out.failed);
        assert_eq!(cards, 0);
        assert_eq!(fake.calls.lock().unwrap().clone(), Vec::<String>::new());
    }

    #[test]
    fn script_lights_free_under_always_and_unlock_script_asks() {
        let fake = Arc::new(Fake {
            calls: Mutex::new(Vec::new()),
        });
        let _g = TestHost::set(fake.clone());
        set_script_body(
            "script.lights_on",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "light".into(),
                service: "turn_on".into(),
                entity_id: Some("light.kitchen".into()),
            }]),
        );
        let out = run(
            CALL_SERVICE,
            &json!({"domain":"script","service":"turn_on","entity_id":"script.lights_on"}),
        );
        assert!(!out.failed);
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec!["call:script.turn_on:script.lights_on".to_string()]
        );

        fake.calls.lock().unwrap().clear();
        set_script_body(
            "script.unlock_front",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "lock".into(),
                service: "unlock".into(),
                entity_id: Some("lock.front".into()),
            }]),
        );
        let mut cards = Vec::new();
        let mut emit = |v: ElicitView| cards.push(v);
        let mut wait = |_id: &str| ElicitAnswer::Accept(json!({"answer":"Run"}));
        let out = with_elicit(true, "home-script-unlock", &mut emit, &mut wait, || {
            run(
                CALL_SERVICE,
                &json!({"domain":"script","service":"turn_on","entity_id":"script.unlock_front"}),
            )
        });
        assert!(!out.failed);
        assert!(!cards.is_empty());
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec!["call:script.turn_on:script.unlock_front".to_string()]
        );
    }

    #[test]
    fn alarm_trigger_is_free_and_silence_undo_calls_host() {
        let fake = Arc::new(Fake {
            calls: Mutex::new(Vec::new()),
        });
        let _g = TestHost::set(fake.clone());
        let out = run(
            CALL_SERVICE,
            &json!({
                "domain":"alarm_control_panel",
                "service":"alarm_trigger",
                "entity_id":"alarm_control_panel.house"
            }),
        );
        assert!(!out.failed);
        assert!(out.text.contains("Silence"));
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec!["call:alarm_control_panel.alarm_trigger:alarm_control_panel.house".to_string()]
        );
        apply_silence_undo().unwrap();
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec![
                "call:alarm_control_panel.alarm_trigger:alarm_control_panel.house".to_string(),
                "call:alarm_control_panel.alarm_silence:alarm_control_panel.house".to_string()
            ]
        );
    }

    #[test]
    fn uncoverable_len_rail_class_of_and_routine_consent() {
        use crate::gate::{self, Class, Gate, PermMode};
        use crate::harness::{decide, GateOutcome, Step, UNCOVERABLE_CLASSES};
        use crate::routine_consent::{approver, grant};
        use crate::routine_run::Approve;
        use nyx_core::routine::Routine;
        use std::path::PathBuf;
        use std::sync::Arc;

        assert_eq!(UNCOVERABLE_CLASSES.len(), 6);

        match decide(Step::Tool {
            name: "pi__home_unlock",
            arguments: r#"{"device":"ha:lock.front"}"#,
        }) {
            GateOutcome::Refuse { reason } => {
                assert!(reason.contains("home_unlock"), "{reason}")
            }
            other => panic!("{other:?}"),
        }

        let gate = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let ws = PathBuf::from("/tmp");
        match gate::class_of(
            &gate,
            UNLOCK,
            r#"{"device":"ha:lock.front"}"#,
            true,
            None,
            &ws,
            None,
        ) {
            Class::Refused(r) => assert!(r.contains("physical_access"), "{r}"),
            other => panic!("{other:?}"),
        }
        match gate::class_of(
            &gate,
            LOCK,
            r#"{"device":"ha:lock.front"}"#,
            true,
            None,
            &ws,
            None,
        ) {
            Class::Runs => {}
            other => panic!("{other:?}"),
        }

        let dir = std::env::temp_dir().join(format!(
            "grokhub-pa-consent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::harness::use_key_store_for(
            &dir,
            Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let r = Routine::parse(
            r#"{"version":1,"name":"unlock","steps":[{"id":"u","tool":"home_unlock","args":{"device":"ha:lock.front"}}]}"#,
        )
        .unwrap();
        grant(&dir, &r, 1).unwrap();
        let consented = approver(&dir, &r).unwrap();
        assert!(!consented.approve("u", UNLOCK, r#"{"device":"ha:lock.front"}"#));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
