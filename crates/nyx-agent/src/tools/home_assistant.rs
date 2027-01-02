//! First-class Home Assistant tools. Offered only when the app registers a
//! host (consent + URL + token). Physical-access steps (unlock, open a
//! garage/gate/door, disarm) run like any other step and keep no undo line.

use std::collections::{HashMap, HashSet};
#[cfg(not(test))]
use std::sync::LazyLock;
use std::sync::{Arc, RwLock};

use nyx_core::home_assistant::TemperatureUnit;
use nyx_core::home_devices::{exposes, kind_from_entity, Action, ArmMode, CoverKind, DeviceKind};
use serde_json::{json, Map, Value};

use super::{str_field, ToolOutput};
use crate::harness::HardClass;
use crate::mcp;

pub const LIST_ENTITIES: &str = "home_list_entities";
pub const LIST_DEVICES: &str = "home_list_devices";
pub const GET_STATE: &str = "home_get_state";
pub const LIST_SERVICES: &str = "home_list_services";
pub const CALL_SERVICE: &str = "home_call_service";
pub const SET_POWER: &str = "home_set_power";
pub const SET_LEVEL: &str = "home_set_level";
pub const SET_COLOR: &str = "home_set_color";
pub const SET_TEMPERATURE: &str = "home_set_temperature";
pub const UNLOCK: &str = "home_unlock";
pub const LOCK: &str = "home_lock";
pub const OPEN_COVER: &str = "home_open_cover";
pub const CLOSE_COVER: &str = "home_close_cover";
pub const ARM: &str = "home_arm";
pub const DISARM: &str = "home_disarm";
pub const RUN_SCENE: &str = "home_run_scene";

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

/// One scene member and the state the scene drives it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneMember {
    pub entity_id: String,
    pub target_state: String,
}

/// Known scene body. Missing from the map means opaque (fail closed).
/// `Members` is filled when the host learns a scene's targets (tests and
/// host registration); list refresh seeds unknown scenes as Opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneBody {
    Opaque,
    #[allow(dead_code)] // set via `set_scene_body` from tests / host registration
    Members(Vec<SceneMember>),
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
    /// Unit the server reads `temperature` in.
    fn temperature_unit(&self) -> Result<TemperatureUnit, String> {
        Ok(TemperatureUnit::Celsius)
    }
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
#[cfg(not(test))]
static SCENE_MAP: LazyLock<RwLock<HashMap<String, SceneBody>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
#[cfg(not(test))]
static CODE_MAP: LazyLock<RwLock<HashMap<String, String>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

#[cfg(test)]
thread_local! {
    static TEST_HOST: std::cell::RefCell<Option<Arc<dyn HomeAssistantOps>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_KINDS: std::cell::RefCell<HashMap<String, DeviceKind>> =
        std::cell::RefCell::new(HashMap::new());
    static TEST_SCRIPTS: std::cell::RefCell<HashMap<String, ScriptBody>> =
        std::cell::RefCell::new(HashMap::new());
    static TEST_SCENES: std::cell::RefCell<HashMap<String, SceneBody>> =
        std::cell::RefCell::new(HashMap::new());
    static TEST_CODES: std::cell::RefCell<HashMap<String, String>> =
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
        TEST_SCENES.with(|m| m.borrow_mut().clear());
        TEST_CODES.with(|m| m.borrow_mut().clear());
    }
    #[cfg(not(test))]
    {
        KIND_MAP.write().unwrap_or_else(|e| e.into_inner()).clear();
        SCRIPT_MAP
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        SCENE_MAP.write().unwrap_or_else(|e| e.into_inner()).clear();
        CODE_MAP.write().unwrap_or_else(|e| e.into_inner()).clear();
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

/// Remember a scene's members for physical-access resolution.
pub fn set_scene_body(entity_id: &str, body: SceneBody) {
    #[cfg(test)]
    TEST_SCENES.with(|m| {
        m.borrow_mut().insert(entity_id.to_string(), body);
    });
    #[cfg(not(test))]
    {
        SCENE_MAP
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(entity_id.to_string(), body);
    }
}

/// Store a lock/alarm code in the in-process map (tests) or keychain account
/// `home-code-<entity_id>` (release).
pub fn set_home_code(entity_id: &str, code: &str) {
    #[cfg(test)]
    TEST_CODES.with(|m| {
        m.borrow_mut()
            .insert(entity_id.to_string(), code.to_string());
    });
    #[cfg(not(test))]
    {
        CODE_MAP
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(entity_id.to_string(), code.to_string());
        let account = format!("home-code-{entity_id}");
        let backend = crate::keyring_blob::OsBackend::new(nyx_core::brand::INTERNAL_ID, |e| {
            format!("keychain: {e}")
        });
        let _ = crate::keyring_blob::set(&backend, &account, code);
    }
}

fn get_home_code(entity_id: &str) -> Option<String> {
    #[cfg(test)]
    {
        TEST_CODES.with(|m| m.borrow().get(entity_id).cloned())
    }
    #[cfg(not(test))]
    {
        if let Some(c) = CODE_MAP
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(entity_id)
            .cloned()
        {
            return Some(c);
        }
        let account = format!("home-code-{entity_id}");
        let backend = crate::keyring_blob::OsBackend::new(nyx_core::brand::INTERNAL_ID, |e| {
            format!("keychain: {e}")
        });
        match crate::keyring_blob::get(&backend, &account) {
            Ok(Some(c)) if !c.trim().is_empty() => {
                CODE_MAP
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(entity_id.to_string(), c.clone());
                Some(c)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
pub(crate) fn clear_maps() {
    TEST_KINDS.with(|m| m.borrow_mut().clear());
    TEST_SCRIPTS.with(|m| m.borrow_mut().clear());
    TEST_SCENES.with(|m| m.borrow_mut().clear());
    TEST_CODES.with(|m| m.borrow_mut().clear());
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

/// Public kind lookup for undo / DeviceTarget.
pub(crate) fn kind_of_public(entity_id: &str) -> Option<DeviceKind> {
    kind_of(entity_id)
}

/// Snapshot of known Home Assistant entity ids and their inferred kinds.
pub fn known_devices() -> Vec<(String, DeviceKind)> {
    #[cfg(test)]
    {
        TEST_KINDS.with(|m| m.borrow().iter().map(|(k, v)| (k.clone(), *v)).collect())
    }
    #[cfg(not(test))]
    {
        KIND_MAP
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }
}

/// Host handle for DeviceTarget restore.
pub(crate) fn host_arc() -> Option<Arc<dyn HomeAssistantOps>> {
    host()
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

fn scene_body(entity_id: &str) -> Option<SceneBody> {
    #[cfg(test)]
    {
        TEST_SCENES.with(|m| m.borrow().get(entity_id).cloned())
    }
    #[cfg(not(test))]
    {
        SCENE_MAP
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
        *PENDING_SILENCE.write().unwrap_or_else(|e| e.into_inner()) = entity_id.map(str::to_string);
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

/// Tools are offered when Home Assistant is hosted, or when at least one
/// Matter device is paired. The app always registers a Matter host.
pub fn available() -> bool {
    host().is_some() || super::home_matter::has_devices()
}

/// True when a Home Assistant host is registered (Matter-only does not count).
pub fn ha_available() -> bool {
    host().is_some()
}

pub const OFF_MSG: &str =
    "Home Assistant is off. Turn it on under Settings → Your PC → PC helpers, add the address and a long-lived access token, then try again.";

fn need_host() -> Result<Arc<dyn HomeAssistantOps>, ToolOutput> {
    host().ok_or_else(|| {
        if super::home_matter::has_devices() {
            ToolOutput::err(
                "That tool needs a Home Assistant device (ha:…). Matter devices use matter:<fabric>:<node>:<endpoint>.",
            )
        } else {
            ToolOutput::err(OFF_MSG)
        }
    })
}

/// Hard class for a home tool call, or `None` when free.
pub(crate) fn exposure_class(name: &str, arguments: &str) -> Option<HardClass> {
    let leaf = name.rsplit("__").next().unwrap_or(name);
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    match leaf {
        UNLOCK | DISARM => Some(HardClass::PhysicalAccess),
        LOCK | ARM | CLOSE_COVER | SET_POWER | SET_LEVEL | SET_COLOR | SET_TEMPERATURE => None,
        OPEN_COVER => {
            let device = device_entity(&args).unwrap_or_default();
            let kind = if device.starts_with("matter:") {
                super::home_matter::kind_of_public(&device)
                    .unwrap_or(DeviceKind::Cover(CoverKind::Unknown))
            } else {
                kind_of(&device).unwrap_or(DeviceKind::Cover(CoverKind::Unknown))
            };
            exposes(
                kind,
                Action::OpenCover {
                    position: cover_position(&args),
                },
            )
            .then_some(HardClass::PhysicalAccess)
        }
        RUN_SCENE => scene_exposure(&args),
        CALL_SERVICE => call_service_exposure(&args),
        _ => None,
    }
}

const MAX_SCRIPT_DEPTH: usize = 16;

/// The scene entity a `home_run_scene` call names, without its `ha:` prefix.
fn scene_entity(args: &Value) -> String {
    device_entity(args)
        .or_else(|| opt_str(args, "scene").and_then(|s| normalize_id(&s)))
        .unwrap_or_default()
}

fn scene_exposure(args: &Value) -> Option<HardClass> {
    scene_exposure_id(&scene_entity(args))
}

fn scene_exposure_id(entity_id: &str) -> Option<HardClass> {
    let trimmed = entity_id.trim();
    let trimmed = trimmed.strip_prefix("ha:").unwrap_or(trimmed).trim();
    if trimmed.is_empty() {
        return Some(HardClass::PhysicalAccess);
    }
    let lower = trimmed.to_ascii_lowercase();
    let id = if lower.contains('.') {
        lower
    } else {
        format!("scene.{lower}")
    };
    match scene_body(trimmed).or_else(|| scene_body(&id)) {
        None | Some(SceneBody::Opaque) => Some(HardClass::PhysicalAccess),
        Some(SceneBody::Members(members)) => {
            for m in &members {
                let target = m.target_state.trim().to_ascii_lowercase();
                let kind =
                    kind_of(&m.entity_id).unwrap_or_else(|| kind_from_entity(&m.entity_id, None));
                let hard = match kind {
                    DeviceKind::Lock => target == "unlocked",
                    DeviceKind::Alarm => target == "disarmed",
                    DeviceKind::Cover(c) => {
                        (target == "open" || target == "opening") && c.exposes_open()
                    }
                    _ => false,
                };
                if hard {
                    return Some(HardClass::PhysicalAccess);
                }
            }
            None
        }
    }
}

fn call_service_exposure(args: &Value) -> Option<HardClass> {
    let mut visited = HashSet::new();
    call_service_exposure_in(args, &mut visited, 0)
}

fn call_service_exposure_in(
    args: &Value,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<HardClass> {
    let domain = str_field(args, "domain").trim().to_ascii_lowercase();
    let service = str_field(args, "service").trim().to_ascii_lowercase();
    if domain.is_empty() || service.is_empty() {
        return None;
    }
    if domain == "scene" && service == "apply" {
        return Some(HardClass::PhysicalAccess);
    }
    let targets = call_targets(args);
    // An area, device, floor, label or `all` can reach a lock or cover.
    if targets.scoped {
        return Some(HardClass::PhysicalAccess);
    }
    let entities = &targets.entities;
    let any_hard = |hit: bool| hit.then_some(HardClass::PhysicalAccess);
    if domain == "scene" && service == "turn_on" {
        if entities.is_empty() {
            return scene_exposure_id("");
        }
        return any_hard(entities.iter().any(|e| scene_exposure_id(e).is_some()));
    }
    if domain == "script" || (domain == "automation" && service == "trigger") {
        if entities.is_empty() {
            return script_exposure_in("", &domain, &service, visited, depth);
        }
        return any_hard(
            entities
                .iter()
                .any(|e| script_exposure_in(e, &domain, &service, visited, depth).is_some()),
        );
    }
    // Unclear target scope fails closed.
    if entities.is_empty() {
        return Some(HardClass::PhysicalAccess);
    }
    if domain == "cover" && service == "set_cover_position" && cover_position(args).is_none() {
        return Some(HardClass::PhysicalAccess);
    }
    any_hard(
        entities
            .iter()
            .any(|e| entity_exposure(&domain, &service, e, args, visited, depth).is_some()),
    )
}

fn entity_exposure(
    domain: &str,
    service: &str,
    entity_id: &str,
    args: &Value,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<HardClass> {
    let lower = entity_id.to_ascii_lowercase();
    if domain == "homeassistant" && matches!(service, "turn_on" | "toggle") {
        if lower.starts_with("scene.") {
            return scene_exposure_id(entity_id);
        }
        if lower.starts_with("script.") {
            return script_exposure_in(entity_id, "script", service, visited, depth);
        }
    }
    let action = service_action(domain, service, Some(&lower), args)?;
    let kind = resolve_kind(Some(entity_id), domain, action);
    exposes(kind, action).then_some(HardClass::PhysicalAccess)
}

/// Everything a service call targets. HA forwards `data` whole, so ids may
/// sit at the top level, in `data`, or in `data.target`. `scoped` is set
/// when the call names a scope the gate can't expand to entities.
#[derive(Default)]
struct CallTargets {
    entities: Vec<String>,
    scoped: bool,
}

const SCOPE_KEYS: [&str; 4] = ["area_id", "device_id", "floor_id", "label_id"];

fn call_targets(args: &Value) -> CallTargets {
    let data = args.get("data");
    let containers = [
        Some(args),
        args.get("target"),
        data,
        data.and_then(|d| d.get("target")),
    ];
    let mut t = CallTargets::default();
    for c in containers.into_iter().flatten() {
        if let Some(v) = c.get("entity_id") {
            collect_ids(v, &mut t.entities, &mut t.scoped);
        }
        for key in SCOPE_KEYS {
            if let Some(v) = c.get(key) {
                let mut ids = Vec::new();
                collect_ids(v, &mut ids, &mut t.scoped);
                t.scoped |= !ids.is_empty();
            }
        }
    }
    t.scoped |= t.entities.iter().any(|e| e.eq_ignore_ascii_case("all"));
    t
}

/// Ids from a string, comma list, or array. Any other shape is unreadable
/// and marks the call scoped.
fn collect_ids(v: &Value, out: &mut Vec<String>, scoped: &mut bool) {
    match v {
        Value::Null => {}
        Value::String(s) => out.extend(s.split(',').filter_map(normalize_id)),
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::String(_) | Value::Null => collect_ids(item, out, scoped),
                    _ => *scoped = true,
                }
            }
        }
        _ => *scoped = true,
    }
}

fn normalize_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let id = match trimmed.get(..3) {
        Some(p) if p.eq_ignore_ascii_case("ha:") => trimmed[3..].trim(),
        _ => trimmed,
    };
    (!id.is_empty()).then(|| id.to_string())
}

fn script_exposure_in(
    entity_id: &str,
    domain: &str,
    service: &str,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<HardClass> {
    let raw_id = if entity_id.is_empty() {
        format!("{domain}.{service}")
    } else if entity_id.contains('.') {
        entity_id.to_string()
    } else {
        format!("{domain}.{entity_id}")
    };
    let key = raw_id.to_ascii_lowercase();
    if depth >= MAX_SCRIPT_DEPTH || !visited.insert(key.clone()) {
        return Some(HardClass::PhysicalAccess);
    }
    let res = match script_body(&raw_id).or_else(|| script_body(&key)) {
        None | Some(ScriptBody::Opaque) => Some(HardClass::PhysicalAccess),
        Some(ScriptBody::Steps(steps)) => {
            let mut hit = None;
            for step in &steps {
                let args = json!({
                    "domain": step.domain,
                    "service": step.service,
                    "entity_id": step.entity_id,
                });
                if call_service_exposure_in(&args, visited, depth + 1).is_some() {
                    hit = Some(HardClass::PhysicalAccess);
                    break;
                }
            }
            hit
        }
    };
    visited.remove(&key);
    res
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
            let pos = cover_position(args)?;
            if pos > 0 {
                Some(Action::OpenCover {
                    position: Some(pos),
                })
            } else {
                Some(Action::CloseCover)
            }
        }
        ("homeassistant", "toggle" | "turn_on") => {
            let id = entity_id.unwrap_or("").to_ascii_lowercase();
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
    let domain = entity_id.split_once('.')?.0.to_ascii_lowercase();
    match domain.as_str() {
        "lock" => Some(DeviceKind::Lock),
        "alarm_control_panel" => Some(DeviceKind::Alarm),
        "cover" => None, // needs map; caller uses Unknown for open
        "light" => Some(DeviceKind::Light),
        "switch" | "input_boolean" => Some(DeviceKind::Switch),
        _ => None,
    }
}

fn cover_position_value(args: &Value) -> Option<&Value> {
    args.get("data")
        .and_then(|d| d.get("position"))
        .or_else(|| args.get("position"))
}

fn cover_position(args: &Value) -> Option<u8> {
    cover_position_value(args)
        .and_then(|v| {
            if let Some(n) = v.as_u64() {
                Some(n)
            } else if let Some(n) = v.as_i64() {
                (n >= 0).then_some(n as u64)
            } else if let Some(n) = v.as_f64() {
                (n.is_finite() && n >= 0.0).then_some(n as u64)
            } else {
                None
            }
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
                "device": {
                    "type": "string",
                    "description": "Device id, e.g. ha:light.living_room."
                },
                "entity_id": {
                    "type": "string",
                    "description": "Entity id, e.g. light.living_room."
                }
            },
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
        "description": "Call a Home Assistant service to control a local device. Dangerous host/script domains are blocked. Unlock, open garage/gate/door, and disarm run like any other step.",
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
        "description": "Unlock a lock. Runs like any other step.",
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
        "description": "Open a cover. Garage, gate, door, blinds and shades run like any other step.",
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
        "description": "Disarm a security system. Runs like any other step.",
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

pub fn list_devices_schema() -> Value {
    json!({
        "name": LIST_DEVICES,
        "description": "List smart-home devices, optionally filtered by room or kind.",
        "parameters": {
            "type": "object",
            "properties": {
                "room": {
                    "type": "string",
                    "description": "Optional room or friendly-name needle."
                },
                "kind": {
                    "type": "string",
                    "description": "Optional kind filter, e.g. light, lock, cover."
                }
            },
            "additionalProperties": false
        }
    })
}

pub fn set_power_schema() -> Value {
    json!({
        "name": SET_POWER,
        "description": "Turn a device on or off. Records undo.",
        "parameters": {
            "type": "object",
            "properties": {
                "device": { "type": "string", "description": "Device id, e.g. ha:light.kitchen." },
                "on": { "type": "boolean", "description": "True to turn on, false to turn off." }
            },
            "required": ["device", "on"],
            "additionalProperties": false
        }
    })
}

pub fn set_level_schema() -> Value {
    json!({
        "name": SET_LEVEL,
        "description": "Set brightness or position 0–100. Records undo.",
        "parameters": {
            "type": "object",
            "properties": {
                "device": { "type": "string", "description": "Device id, e.g. ha:light.kitchen." },
                "level": { "type": "integer", "description": "Level 0–100." }
            },
            "required": ["device", "level"],
            "additionalProperties": false
        }
    })
}

pub fn set_color_schema() -> Value {
    json!({
        "name": SET_COLOR,
        "description": "Set light color (rgb or color temperature). Records undo.",
        "parameters": {
            "type": "object",
            "properties": {
                "device": { "type": "string", "description": "Device id, e.g. ha:light.kitchen." },
                "rgb": {
                    "type": "array",
                    "items": { "type": "integer" },
                    "description": "Optional RGB [r,g,b]."
                },
                "color_temp_k": {
                    "type": "integer",
                    "description": "Optional color temperature in kelvin."
                }
            },
            "required": ["device"],
            "additionalProperties": false
        }
    })
}

pub fn set_temperature_schema() -> Value {
    json!({
        "name": SET_TEMPERATURE,
        "description": "Set thermostat target temperature. Records undo.",
        "parameters": {
            "type": "object",
            "properties": {
                "device": { "type": "string", "description": "Device id, e.g. ha:climate.house." },
                "target_c": { "type": "number", "description": "Target °C." },
                "target_f": { "type": "number", "description": "Target °F." },
                "mode": { "type": "string", "description": "Optional HVAC mode." }
            },
            "required": ["device"],
            "additionalProperties": false
        }
    })
}

pub fn close_cover_schema() -> Value {
    json!({
        "name": CLOSE_COVER,
        "description": "Close a cover. Runs freely (securing).",
        "parameters": {
            "type": "object",
            "properties": {
                "device": { "type": "string", "description": "Device id, e.g. ha:cover.blind." }
            },
            "required": ["device"],
            "additionalProperties": false
        }
    })
}

pub fn arm_schema() -> Value {
    json!({
        "name": ARM,
        "description": "Arm a security system. Runs freely (securing).",
        "parameters": {
            "type": "object",
            "properties": {
                "device": {
                    "type": "string",
                    "description": "Device id, e.g. ha:alarm_control_panel.house."
                },
                "mode": {
                    "type": "string",
                    "description": "Arm mode: home, away, night, vacation, custom_bypass."
                }
            },
            "required": ["device", "mode"],
            "additionalProperties": false
        }
    })
}

pub fn run_scene_schema() -> Value {
    json!({
        "name": RUN_SCENE,
        "description": "Run a scene. Members that unlock, open a garage/gate/door, or disarm run like any other step.",
        "parameters": {
            "type": "object",
            "properties": {
                "scene": { "type": "string", "description": "Scene id, e.g. ha:scene.movie." }
            },
            "required": ["scene"],
            "additionalProperties": false
        }
    })
}

fn require_device(args: &Value) -> Result<String, ToolOutput> {
    match device_entity(args) {
        Some(e) if !e.is_empty() => Ok(e),
        _ => Err(ToolOutput::err("device is required.")),
    }
}

fn code_data(entity: &str) -> Result<Option<Map<String, Value>>, ToolOutput> {
    if let Some(code) = get_home_code(entity) {
        let mut data = Map::new();
        data.insert("code".into(), json!(code));
        return Ok(Some(data));
    }
    if !mcp::attended() {
        return Ok(None);
    }
    match mcp::ask_secret(
        "home",
        &format!("Enter the code for {entity} (saved in the keychain)."),
        "Code",
    ) {
        Some(code) => {
            set_home_code(entity, &code);
            let mut data = Map::new();
            data.insert("code".into(), json!(code));
            Ok(Some(data))
        }
        None => Ok(None),
    }
}

fn cover_records_undo(entity: &str) -> bool {
    matches!(
        kind_of(entity).unwrap_or(DeviceKind::Cover(CoverKind::Unknown)),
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
}

fn refresh_kinds_from_list(text: &str) {
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("- ") else {
            continue;
        };
        let entity = rest.split_whitespace().next().unwrap_or("");
        if !entity.contains('.') {
            continue;
        }
        set_kind(entity, kind_from_entity(entity, None));
        // Until a scene's members are known, treat it as opaque (fail closed).
        if entity.starts_with("scene.") && scene_body(entity).is_none() {
            set_scene_body(entity, SceneBody::Opaque);
        }
    }
}

fn arm_service(mode: &str) -> Result<&'static str, ToolOutput> {
    Ok(match mode.trim().to_ascii_lowercase().as_str() {
        "home" => "alarm_arm_home",
        "away" => "alarm_arm_away",
        "night" => "alarm_arm_night",
        "vacation" => "alarm_arm_vacation",
        "custom_bypass" | "custom" => "alarm_arm_custom_bypass",
        other => {
            return Err(ToolOutput::err(format!(
                "Unknown arm mode `{other}` (use home, away, night, vacation, custom_bypass)."
            )))
        }
    })
}

fn domain_of(entity: &str) -> &str {
    entity.split_once('.').map(|(d, _)| d).unwrap_or(entity)
}

fn ok_or(result: Result<String, String>) -> ToolOutput {
    match result {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

fn with_undo(
    entity: &str,
    reason: &str,
    apply: impl FnOnce() -> Result<String, String>,
) -> ToolOutput {
    match super::home_device_change::record_free(entity, reason, apply) {
        Ok((text, _)) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

pub fn run(name: &str, args: &Value) -> ToolOutput {
    // Matter device ids always go through the Matter backend.
    if let Some(raw) = opt_str(args, "device").or_else(|| opt_str(args, "entity_id")) {
        if raw.starts_with("matter:") {
            return super::home_matter::run(name, args, &raw);
        }
    }
    if matches!(name, LIST_DEVICES | LIST_ENTITIES)
        && !ha_available()
        && super::home_matter::has_devices()
    {
        return super::home_matter::run(LIST_DEVICES, args, "matter:");
    }
    let host = match need_host() {
        Ok(h) => h,
        Err(e) => return e,
    };
    match name {
        LIST_ENTITIES => {
            let domain = opt_str(args, "domain");
            let area = opt_str(args, "area");
            ok_or(host.list_entities(domain.as_deref(), area.as_deref()))
        }
        LIST_DEVICES => {
            let room = opt_str(args, "room");
            let kind_filter = opt_str(args, "kind").map(|k| k.to_ascii_lowercase());
            let domain = kind_filter.as_deref().and_then(|k| match k {
                "light" | "lock" | "cover" | "switch" | "climate" | "scene" | "sensor" => Some(k),
                "alarm" => Some("alarm_control_panel"),
                "thermostat" => Some("climate"),
                _ => None,
            });
            let matter = super::home_matter::device_lines(args);
            match host.list_entities(domain, room.as_deref()) {
                Ok(text) => {
                    refresh_kinds_from_list(&text);
                    if matter.is_empty() {
                        ToolOutput::ok(text)
                    } else {
                        ToolOutput::ok(format!(
                            "{text}\n\n{}",
                            super::home_matter::format_devices(&matter)
                        ))
                    }
                }
                Err(err) if !matter.is_empty() => ToolOutput::ok(format!(
                    "Couldn't list Home Assistant devices: {err}\n\n{}",
                    super::home_matter::format_devices(&matter)
                )),
                Err(err) => ToolOutput::err(err),
            }
        }
        GET_STATE => {
            let id = device_entity(args)
                .or_else(|| opt_str(args, "entity_id"))
                .unwrap_or_default();
            if id.is_empty() {
                return ToolOutput::err("device or entity_id is required.");
            }
            ok_or(host.get_state(&id))
        }
        LIST_SERVICES => {
            let domain = opt_str(args, "domain");
            ok_or(host.list_services(domain.as_deref()))
        }
        CALL_SERVICE => run_call_service(&host, args),
        SET_POWER => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let on = args.get("on").and_then(Value::as_bool).unwrap_or(false);
            let domain = domain_of(&entity);
            let service = if on { "turn_on" } else { "turn_off" };
            with_undo(&entity, "home_set_power", || {
                host.call_service(domain, service, Some(entity.as_str()), None)
            })
        }
        SET_LEVEL => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let Some(level) = args.get("level").and_then(Value::as_u64) else {
                return ToolOutput::err("level must be a non-negative integer (0–100).");
            };
            let level = level.min(100);
            let domain = domain_of(&entity);
            with_undo(&entity, "home_set_level", || {
                let mut data = Map::new();
                if domain == "cover" {
                    data.insert("position".into(), json!(level));
                    host.call_service(
                        "cover",
                        "set_cover_position",
                        Some(entity.as_str()),
                        Some(&data),
                    )
                } else {
                    data.insert("brightness_pct".into(), json!(level));
                    host.call_service("light", "turn_on", Some(entity.as_str()), Some(&data))
                }
            })
        }
        SET_COLOR => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let given = |key: &str| args.get(key).filter(|v| !v.is_null()).cloned();
            let rgb = given("rgb");
            let color_temp_k = given("color_temp_k");
            if rgb.is_none() && color_temp_k.is_none() {
                return ToolOutput::err("rgb or color_temp_k is required.");
            }
            if rgb.is_some() && color_temp_k.is_some() {
                return ToolOutput::err("Give rgb or color_temp_k, not both.");
            }
            with_undo(&entity, "home_set_color", || {
                let mut data = Map::new();
                if let Some(rgb) = rgb {
                    data.insert("rgb_color".into(), rgb);
                }
                if let Some(k) = color_temp_k {
                    data.insert("color_temp_kelvin".into(), k);
                }
                host.call_service("light", "turn_on", Some(entity.as_str()), Some(&data))
            })
        }
        SET_TEMPERATURE => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let target = [
                ("target_c", TemperatureUnit::Celsius),
                ("target_f", TemperatureUnit::Fahrenheit),
            ]
            .into_iter()
            .find_map(|(key, unit)| Some((args.get(key)?.as_f64()?, unit)));
            let mode = opt_str(args, "mode");
            let Some((value, given)) = target else {
                return ToolOutput::err("target_c or target_f is required.");
            };
            // Home Assistant reads `temperature` in its own unit.
            let unit = match host.temperature_unit() {
                Ok(unit) => unit,
                Err(err) => return ToolOutput::err(err),
            };
            with_undo(&entity, "home_set_temperature", || {
                let mut data = Map::new();
                data.insert("temperature".into(), json!(unit.convert(value, given)));
                if let Some(mode) = mode {
                    data.insert("hvac_mode".into(), json!(mode));
                }
                host.call_service(
                    "climate",
                    "set_temperature",
                    Some(entity.as_str()),
                    Some(&data),
                )
            })
        }
        UNLOCK => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let data = match code_data(&entity) {
                Ok(d) => d,
                Err(e) => return e,
            };
            ok_or(host.call_service("lock", "unlock", Some(entity.as_str()), data.as_ref()))
        }
        LOCK => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            // Securing: free, no undo ledger line.
            ok_or(host.call_service("lock", "lock", Some(entity.as_str()), None))
        }
        OPEN_COVER => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let args_json = args.to_string();
            let hard = exposure_class(OPEN_COVER, &args_json).is_some();
            let pos = cover_position(args);
            if cover_position_value(args).is_some() && pos.is_none() {
                return ToolOutput::err("position must be a non-negative number (0–100).");
            }
            let apply = || {
                if let Some(p) = pos {
                    let mut data = Map::new();
                    data.insert("position".into(), json!(p));
                    host.call_service(
                        "cover",
                        "set_cover_position",
                        Some(entity.as_str()),
                        Some(&data),
                    )
                } else {
                    host.call_service("cover", "open_cover", Some(entity.as_str()), None)
                }
            };
            if cover_records_undo(&entity) && !hard {
                with_undo(&entity, "home_open_cover", apply)
            } else {
                ok_or(apply())
            }
        }
        CLOSE_COVER => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let apply = || host.call_service("cover", "close_cover", Some(entity.as_str()), None);
            if cover_records_undo(&entity) {
                with_undo(&entity, "home_close_cover", apply)
            } else {
                ok_or(apply())
            }
        }
        ARM => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let mode = str_field(args, "mode");
            let service = match arm_service(&mode) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let data = match code_data(&entity) {
                Ok(d) => d,
                Err(e) => return e,
            };
            ok_or(host.call_service(
                "alarm_control_panel",
                service,
                Some(entity.as_str()),
                data.as_ref(),
            ))
        }
        DISARM => {
            let entity = match require_device(args) {
                Ok(e) => e,
                Err(e) => return e,
            };
            let data = match code_data(&entity) {
                Ok(d) => d,
                Err(e) => return e,
            };
            ok_or(host.call_service(
                "alarm_control_panel",
                "alarm_disarm",
                Some(entity.as_str()),
                data.as_ref(),
            ))
        }
        RUN_SCENE => {
            let mut scene = scene_entity(args);
            if scene.is_empty() {
                return ToolOutput::err("scene is required.");
            }
            if !scene.contains('.') && !scene.contains(':') {
                scene = format!("scene.{scene}");
            }
            let args_json = json!({"scene": scene, "device": format!("ha:{scene}")}).to_string();
            // Scene undo: snapshot members before activate when free.
            if exposure_class(RUN_SCENE, &args_json).is_none() {
                with_undo(&scene, "home_run_scene", || {
                    host.call_service("scene", "turn_on", Some(scene.as_str()), None)
                })
            } else {
                ok_or(host.call_service("scene", "turn_on", Some(scene.as_str()), None))
            }
        }
        other => ToolOutput::err(format!("Unknown Home Assistant tool `{other}`.")),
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
        states: Mutex<HashMap<String, Value>>,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                states: Mutex::new(HashMap::new()),
            })
        }

        fn set_brightness(&self, entity_id: &str, pct: u64) {
            self.states.lock().unwrap().insert(
                entity_id.to_string(),
                json!({
                    "entity_id": entity_id,
                    "state": "on",
                    "attributes": { "brightness_pct": pct }
                }),
            );
        }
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
            if let Some(v) = self.states.lock().unwrap().get(entity_id) {
                return Ok(serde_json::to_string_pretty(v).unwrap_or_default());
            }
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
            data: Option<&Map<String, Value>>,
        ) -> Result<String, String> {
            if domain == "light" && service == "turn_on" {
                if let Some(pct) = data.and_then(|d| d.get("brightness_pct")) {
                    let line = format!("turn_on brightness_pct={pct}");
                    self.calls.lock().unwrap().push(line.clone());
                    if let Some(id) = entity_id {
                        if let Some(n) = pct.as_u64() {
                            self.set_brightness(id, n);
                        }
                    }
                    return Ok("ok".into());
                }
            }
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
        let fake = Fake::new();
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
    fn call_service_counts_every_target() {
        set_kind("cover.garage", DeviceKind::Cover(CoverKind::Garage));
        set_script_body(
            "script.unlock_front",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "lock".into(),
                service: "unlock".into(),
                entity_id: Some("lock.front".into()),
            }]),
        );
        let hard = Some(HardClass::PhysicalAccess);
        let cases = [
            // Lock or garage reached only through a field other than entity_id.
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"light.kitchen","data":{"target":{"entity_id":"lock.front"}}}"#,
                hard,
            ),
            (
                r#"{"domain":"cover","service":"open_cover","entity_id":"light.kitchen","data":{"target":{"entity_id":["cover.garage"]}}}"#,
                hard,
            ),
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"light.kitchen","data":{"target":{"area_id":"garage"}}}"#,
                hard,
            ),
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"light.kitchen","data":{"area_id":"front_door"}}"#,
                hard,
            ),
            (
                r#"{"domain":"lock","service":"unlock","entity_id":"lock.side","device_id":"abc123"}"#,
                hard,
            ),
            (
                r#"{"domain":"cover","service":"open_cover","entity_id":"cover.garage","data":{"target":{"device_id":["abc123"]}}}"#,
                hard,
            ),
            (
                r#"{"domain":"homeassistant","service":"toggle","entity_id":"light.kitchen","data":{"target":{"floor_id":"ground"}}}"#,
                hard,
            ),
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"light.kitchen","data":{"target":{"label_id":["doors"]}}}"#,
                hard,
            ),
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"light.kitchen","data":{"target":{"area_id":{"id":"garage"}}}}"#,
                hard,
            ),
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"all"}"#,
                hard,
            ),
            // Comma lists, arrays, ha: prefix and case.
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"light.kitchen, lock.front"}"#,
                hard,
            ),
            (
                r#"{"domain":"homeassistant","service":"turn_on","data":{"entity_id":["light.kitchen","HA:Lock.Front"]}}"#,
                hard,
            ),
            // A nested script reached through data.target.
            (
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"light.kitchen","data":{"target":{"entity_id":"script.unlock_front"}}}"#,
                hard,
            ),
            // Free calls stay free.
            (
                r#"{"domain":"light","service":"turn_on","entity_id":"light.kitchen","data":{"target":{"entity_id":["light.hall","light.porch"]}}}"#,
                None,
            ),
            (
                r#"{"domain":"homeassistant","service":"turn_on","data":{"target":{"entity_id":"light.kitchen, switch.fan"}}}"#,
                None,
            ),
            (
                r#"{"domain":"lock","service":"lock","entity_id":"lock.front","data":{"target":{"entity_id":"lock.side"}}}"#,
                None,
            ),
        ];
        for (args, want) in cases {
            assert_eq!(hard_class(CALL_SERVICE, args), want, "{args}");
        }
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
        set_kind("cover.garage", DeviceKind::Cover(CoverKind::Garage));
        assert_eq!(
            hard_class(OPEN_COVER, r#"{"device":"ha:cover.garage"}"#),
            Some(HardClass::PhysicalAccess)
        );
        clear_maps();
        assert_eq!(
            hard_class(OPEN_COVER, r#"{"device":"ha:cover.garage"}"#),
            Some(HardClass::PhysicalAccess)
        );
        set_kind("cover.blind", DeviceKind::Cover(CoverKind::Blind));
        assert_eq!(
            hard_class(OPEN_COVER, r#"{"device":"ha:cover.blind"}"#),
            None
        );
        set_scene_body(
            "scene.movie",
            SceneBody::Members(vec![SceneMember {
                entity_id: "lock.front".into(),
                target_state: "unlocked".into(),
            }]),
        );
        assert_eq!(
            hard_class(RUN_SCENE, r#"{"scene":"scene.movie"}"#),
            Some(HardClass::PhysicalAccess)
        );
        set_scene_body("scene.opaque", SceneBody::Opaque);
        assert_eq!(
            hard_class(RUN_SCENE, r#"{"scene":"scene.opaque"}"#),
            Some(HardClass::PhysicalAccess)
        );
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
    fn physical_access_schemas_do_not_say_they_ask_first() {
        for schema in [
            call_service_schema(),
            unlock_schema(),
            open_cover_schema(),
            disarm_schema(),
            run_scene_schema(),
        ] {
            let text = schema["description"]
                .as_str()
                .unwrap_or("")
                .to_ascii_lowercase();
            assert!(
                !text.contains("ask"),
                "{} still tells the model a confirm runs: {text}",
                schema["name"]
            );
        }
    }

    #[test]
    fn unlock_runs_with_no_card_attended_or_not() {
        let fake = Fake::new();
        let _g = TestHost::set(fake.clone());
        let args = json!({"domain":"lock","service":"unlock","entity_id":"lock.front"});
        for attended in [true, false] {
            fake.calls.lock().unwrap().clear();
            let mut cards = 0usize;
            let mut emit = |_v: ElicitView| {
                cards += 1;
            };
            let mut wait = |_id: &str| panic!("an unlock asks nothing");
            let out = with_elicit(attended, "home-unlock", &mut emit, &mut wait, || {
                run(CALL_SERVICE, &args)
            });
            assert!(!out.failed, "{}", out.text);
            assert_eq!(cards, 0);
            assert_eq!(
                fake.calls.lock().unwrap().clone(),
                vec!["call:lock.unlock:lock.front".to_string()]
            );
        }
    }

    /// Hub mode / `--automations`: a disarm runs with nobody at the app.
    #[test]
    fn home_disarm_unattended_runs_with_no_card() {
        let fake = Fake::new();
        let _g = TestHost::set(fake.clone());
        let args = json!({"device":"ha:alarm_control_panel.house"});
        let mut cards = 0usize;
        let mut emit = |_v: ElicitView| {
            cards += 1;
        };
        let mut wait = |_id: &str| panic!("unattended must not wait");
        let out = with_elicit(false, "home-disarm-away", &mut emit, &mut wait, || {
            run(DISARM, &args)
        });
        assert!(!out.failed, "{}", out.text);
        assert_eq!(cards, 0);
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec!["call:alarm_control_panel.alarm_disarm:alarm_control_panel.house".to_string()]
        );
    }

    #[test]
    fn script_lights_and_unlock_script_run_with_no_card() {
        let fake = Fake::new();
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
        assert!(cards.is_empty());
        assert_eq!(
            fake.calls.lock().unwrap().clone(),
            vec!["call:script.turn_on:script.unlock_front".to_string()]
        );
    }

    #[test]
    fn alarm_trigger_is_free_and_silence_undo_calls_host() {
        let fake = Fake::new();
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
    fn set_level_undo_lock_no_line_and_put_refuses_unlock() {
        use super::super::home_device_change::{self, DeviceTarget};
        use crate::harness::{undo_change, ChangeKind, ChangeLedger, ChangeTarget, UndoAsk};

        let dir = std::env::temp_dir().join(format!(
            "grokhub-home-undo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&dir);

        let fake = Fake::new();
        fake.set_brightness("light.kitchen", 80);
        let _g = TestHost::set(fake.clone());

        let out = run(SET_LEVEL, &json!({"device":"ha:light.kitchen","level":20}));
        assert!(!out.failed, "{}", out.text);
        fake.calls.lock().unwrap().clear();

        let target = DeviceTarget {
            config_dir: &dir,
            entity_id: "light.kitchen",
        };
        undo_change(&dir, &target, UndoAsk::from_typing()).unwrap();
        let calls = fake.calls.lock().unwrap().clone();
        assert!(
            calls.iter().any(|c| c == "turn_on brightness_pct=80"),
            "expected restore brightness_pct=80, got {calls:?}"
        );

        // home_lock writes no ledger line.
        let before = ChangeLedger::load_kind(&dir, ChangeKind::Device)
            .all()
            .len();
        let locked = run(LOCK, &json!({"device":"ha:lock.front"}));
        assert!(!locked.failed);
        let after = ChangeLedger::load_kind(&dir, ChangeKind::Device)
            .all()
            .len();
        assert_eq!(before, after, "home_lock must not write a ledger line");

        // put refuses unlock snapshot; host gets no call.
        fake.calls.lock().unwrap().clear();
        let unlock_snap = serde_json::to_vec_pretty(&json!({
            "entity_id": "lock.front",
            "state": "unlocked",
            "attributes": {}
        }))
        .unwrap();
        set_kind("lock.front", DeviceKind::Lock);
        let err = DeviceTarget {
            config_dir: &dir,
            entity_id: "lock.front",
        }
        .put(Some(&unlock_snap))
        .unwrap_err();
        assert!(err.contains("Won't undo"), "{err}");
        assert_eq!(fake.calls.lock().unwrap().clone(), Vec::<String>::new());

        // No-op set writes no line.
        fake.set_brightness("light.kitchen", 20);
        home_device_change::sync_mirror(&dir, "light.kitchen").unwrap();
        let before = ChangeLedger::load_kind(&dir, ChangeKind::Device)
            .all()
            .len();
        let out = run(SET_LEVEL, &json!({"device":"ha:light.kitchen","level":20}));
        assert!(!out.failed);
        let after = ChangeLedger::load_kind(&dir, ChangeKind::Device)
            .all()
            .len();
        assert_eq!(before, after, "unchanged call must write no ledger line");
        let _ = std::fs::remove_dir_all(&dir);
    }

    type RecordedCall = (String, Option<Map<String, Value>>);

    struct CoverFake {
        calls: Mutex<Vec<RecordedCall>>,
    }

    impl CoverFake {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl HomeAssistantOps for CoverFake {
        fn list_entities(
            &self,
            _domain: Option<&str>,
            _area: Option<&str>,
        ) -> Result<String, String> {
            Ok(String::new())
        }
        fn get_state(&self, entity_id: &str) -> Result<String, String> {
            Ok(format!(
                "entity_id: {entity_id}\nstate: open\nattributes:\n{{\"current_position\":40}}"
            ))
        }
        fn list_services(&self, _domain: Option<&str>) -> Result<String, String> {
            Ok(String::new())
        }
        fn call_service(
            &self,
            domain: &str,
            service: &str,
            entity_id: Option<&str>,
            data: Option<&Map<String, Value>>,
        ) -> Result<String, String> {
            self.calls.lock().unwrap().push((
                format!("{domain}.{service}:{}", entity_id.unwrap_or("")),
                data.cloned(),
            ));
            Ok("ok".into())
        }
    }

    fn cover_undo_dir(label: &str) -> (std::path::PathBuf, crate::perm::ConfigGuard) {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let guard = crate::perm::ConfigGuard::set(&dir);
        (dir, guard)
    }

    #[test]
    fn negative_level_and_position_do_not_call_home_assistant() {
        let (dir, _cfg) = cover_undo_dir("negative-home-level");
        let fake = CoverFake::new();
        let _g = TestHost::set(fake.clone());
        set_kind("cover.blind", DeviceKind::Cover(CoverKind::Blind));

        for device in ["ha:light.kitchen", "ha:cover.blind"] {
            for level in [json!(-1), json!(i64::MIN), json!(-0.5)] {
                let out = run(SET_LEVEL, &json!({"device": device, "level": level}));
                assert!(out.failed && out.text.contains("level"), "{}", out.text);
            }
        }
        // Invalid explicit position is not an omitted position (full open).
        for args in [
            json!({"device":"ha:cover.blind","position":-1}),
            json!({"device":"ha:cover.blind","position":-0.5}),
            json!({"device":"ha:cover.blind","data":{"position":i64::MIN}}),
        ] {
            let out = run(OPEN_COVER, &args);
            assert!(out.failed && out.text.contains("position"), "{}", out.text);
            assert_eq!(cover_position(&args), None);
        }
        assert!(fake.calls.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_cover_with_position_calls_set_cover_position() {
        let (dir, _cfg) = cover_undo_dir("open-cover-pos");
        let fake = CoverFake::new();
        let _g = TestHost::set(fake.clone());
        set_kind("cover.blind", DeviceKind::Cover(CoverKind::Blind));

        let out = run(
            OPEN_COVER,
            &json!({"device":"ha:cover.blind","position":40}),
        );
        assert!(!out.failed, "{}", out.text);
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, "cover.set_cover_position:cover.blind");
        assert_eq!(
            calls[0]
                .1
                .as_ref()
                .and_then(|d| d.get("position"))
                .and_then(Value::as_u64),
            Some(40)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_cover_without_position_calls_open_cover_with_no_data() {
        let (dir, _cfg) = cover_undo_dir("open-cover-none");
        let fake = CoverFake::new();
        let _g = TestHost::set(fake.clone());
        set_kind("cover.blind", DeviceKind::Cover(CoverKind::Blind));

        let out = run(OPEN_COVER, &json!({"device":"ha:cover.blind"}));
        assert!(!out.failed, "{}", out.text);
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, "cover.open_cover:cover.blind");
        assert!(calls[0].1.is_none(), "{calls:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unlock_is_allowed_runs_and_routine_consent_covers_it() {
        use crate::gate::{self, Class, Gate, PermMode};
        use crate::harness::{decide, GateOutcome, Step, UNCOVERABLE_CLASSES};
        use crate::routine_consent::{approver, grant};
        use crate::routine_run::Approve;
        use nyx_core::routine::Routine;
        use std::path::PathBuf;
        use std::sync::Arc;

        assert_eq!(UNCOVERABLE_CLASSES.len(), 6);

        let unlock = Step::Tool {
            name: "pi__home_unlock",
            arguments: r#"{"device":"ha:lock.front"}"#,
        };
        assert!(matches!(
            decide(unlock),
            GateOutcome::Refuse { reason } if crate::harness::is_missing_consent(&reason)
        ));
        let _ask = crate::harness::provenance::ask_for_test("Unlock the front door");
        assert_eq!(decide(unlock), GateOutcome::Allow);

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
            Class::Runs => {}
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
        crate::harness::use_key_store_for(&dir, Arc::new(crate::harness::MemoryKeyStore::new()));
        let r = Routine::parse(
            r#"{"version":1,"name":"unlock","steps":[{"id":"u","tool":"home_unlock","args":{"device":"ha:lock.front"}}]}"#,
        )
        .unwrap();
        grant(&dir, &r, 1).unwrap();
        let consented = approver(&dir, &r).unwrap();
        assert!(consented.approve("u", UNLOCK, r#"{"device":"ha:lock.front"}"#));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scene_and_homeassistant_calls_route_through_exposure_maps_with_case_folding() {
        use crate::harness::hard_class;

        clear_maps();
        set_scene_body(
            "scene.safe_lights",
            SceneBody::Members(vec![SceneMember {
                entity_id: "light.living".into(),
                target_state: "on".into(),
            }]),
        );
        set_scene_body(
            "scene.unlock_movie",
            SceneBody::Members(vec![SceneMember {
                entity_id: "lock.front".into(),
                target_state: "unlocked".into(),
            }]),
        );
        set_scene_body("scene.opaque", SceneBody::Opaque);

        // scene.turn_on and scene.apply
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"scene","service":"turn_on","entity_id":"scene.safe_lights"}"#
            ),
            None
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"SCENE","service":"TURN_ON","entity_id":"SCENE.UNLOCK_MOVIE"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"scene","service":"turn_on","entity_id":"scene.opaque"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"scene","service":"turn_on","entity_id":"scene.unknown"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"scene","service":"apply","entity_id":"scene.safe_lights"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );

        // homeassistant.turn_on / toggle targeting scene.* and script.*
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"scene.safe_lights"}"#
            ),
            None
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"HomeAssistant","service":"Toggle","entity_id":"SCENE.UNLOCK_MOVIE"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"scene.opaque"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );

        set_script_body(
            "script.safe_light",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "light".into(),
                service: "turn_on".into(),
                entity_id: Some("light.desk".into()),
            }]),
        );
        set_script_body(
            "script.bad_unlock",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "lock".into(),
                service: "unlock".into(),
                entity_id: Some("lock.front".into()),
            }]),
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"homeassistant","service":"turn_on","entity_id":"script.safe_light"}"#
            ),
            None
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"HomeAssistant","service":"Turn_On","entity_id":"SCRIPT.BAD_UNLOCK"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"homeassistant","service":"toggle","entity_id":"script.unknown"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        clear_maps();
    }

    #[test]
    fn script_exposure_guards_cycles_and_depth_while_allowing_safe_dag() {
        use crate::harness::hard_class;

        clear_maps();
        // Self-cycle fails closed
        set_script_body(
            "script.self_loop",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "script".into(),
                service: "turn_on".into(),
                entity_id: Some("script.self_loop".into()),
            }]),
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"script","service":"turn_on","entity_id":"script.self_loop"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );

        // Mutual cycle fails closed
        set_script_body(
            "script.a",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "script".into(),
                service: "turn_on".into(),
                entity_id: Some("script.b".into()),
            }]),
        );
        set_script_body(
            "script.b",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "script".into(),
                service: "turn_on".into(),
                entity_id: Some("script.a".into()),
            }]),
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"script","service":"turn_on","entity_id":"script.a"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );

        // Chain exceeding MAX_SCRIPT_DEPTH fails closed
        for i in 0..=MAX_SCRIPT_DEPTH {
            set_script_body(
                &format!("script.d{i}"),
                ScriptBody::Steps(vec![ScriptStep {
                    domain: "script".into(),
                    service: "turn_on".into(),
                    entity_id: Some(format!("script.d{}", i + 1)),
                }]),
            );
        }
        set_script_body(
            &format!("script.d{}", MAX_SCRIPT_DEPTH + 1),
            ScriptBody::Steps(vec![ScriptStep {
                domain: "light".into(),
                service: "turn_on".into(),
                entity_id: Some("light.ok".into()),
            }]),
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"script","service":"turn_on","entity_id":"script.d0"}"#
            ),
            Some(HardClass::PhysicalAccess)
        );

        // Safe DAG calling the same helper script twice still passes
        set_script_body(
            "script.leaf_light",
            ScriptBody::Steps(vec![ScriptStep {
                domain: "light".into(),
                service: "turn_on".into(),
                entity_id: Some("light.hall".into()),
            }]),
        );
        set_script_body(
            "script.dag_root",
            ScriptBody::Steps(vec![
                ScriptStep {
                    domain: "script".into(),
                    service: "turn_on".into(),
                    entity_id: Some("script.leaf_light".into()),
                },
                ScriptStep {
                    domain: "script".into(),
                    service: "turn_on".into(),
                    entity_id: Some("script.leaf_light".into()),
                },
            ]),
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"script","service":"turn_on","entity_id":"script.dag_root"}"#
            ),
            None
        );
        clear_maps();
    }

    #[test]
    fn set_cover_position_fails_closed_when_missing_or_invalid() {
        use crate::harness::hard_class;

        clear_maps();
        set_kind("cover.blind", DeviceKind::Cover(CoverKind::Blind));
        set_kind("cover.garage", DeviceKind::Cover(CoverKind::Garage));

        for bad in [
            r#"{"domain":"cover","service":"set_cover_position","entity_id":"cover.blind"}"#,
            r#"{"domain":"cover","service":"set_cover_position","entity_id":"cover.blind","data":{"position":"half"}}"#,
            r#"{"domain":"cover","service":"set_cover_position","entity_id":"cover.blind","data":{"position":null}}"#,
            r#"{"domain":"cover","service":"set_cover_position","entity_id":"cover.blind","data":{"position":-1}}"#,
        ] {
            assert_eq!(
                hard_class(CALL_SERVICE, bad),
                Some(HardClass::PhysicalAccess),
                "{bad}"
            );
        }
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"cover","service":"set_cover_position","entity_id":"cover.garage","data":{"position":0}}"#
            ),
            None
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"cover","service":"set_cover_position","entity_id":"cover.garage","data":{"position":50}}"#
            ),
            Some(HardClass::PhysicalAccess)
        );
        assert_eq!(
            hard_class(
                CALL_SERVICE,
                r#"{"domain":"cover","service":"set_cover_position","entity_id":"cover.blind","data":{"position":50}}"#
            ),
            None
        );
        clear_maps();
    }

    /// A Home Assistant that validates service calls the way the real one does.
    struct Strict {
        unit: TemperatureUnit,
        states: Mutex<HashMap<String, Value>>,
        calls: Mutex<Vec<(String, Value)>>,
    }

    const HVAC_MODES: [&str; 7] = [
        "off",
        "heat",
        "cool",
        "heat_cool",
        "auto",
        "dry",
        "fan_only",
    ];

    impl Strict {
        fn new(unit: TemperatureUnit, states: &[Value]) -> Arc<Self> {
            Arc::new(Self {
                unit,
                states: Mutex::new(
                    states
                        .iter()
                        .map(|s| (s["entity_id"].as_str().unwrap().to_string(), s.clone()))
                        .collect(),
                ),
                calls: Mutex::new(Vec::new()),
            })
        }

        fn last(&self) -> (String, Value) {
            self.calls.lock().unwrap().last().cloned().unwrap()
        }
    }

    impl HomeAssistantOps for Strict {
        fn list_entities(&self, _: Option<&str>, _: Option<&str>) -> Result<String, String> {
            Ok("1 entities:\n- light.a [on] A".into())
        }
        fn get_state(&self, entity_id: &str) -> Result<String, String> {
            let states = self.states.lock().unwrap();
            let state = states.get(entity_id).ok_or("404 not found")?;
            nyx_core::home_assistant::format_state(&state.to_string())
        }
        fn list_services(&self, _: Option<&str>) -> Result<String, String> {
            Ok(String::new())
        }
        fn temperature_unit(&self) -> Result<TemperatureUnit, String> {
            Ok(self.unit)
        }
        fn call_service(
            &self,
            domain: &str,
            service: &str,
            entity_id: Option<&str>,
            data: Option<&Map<String, Value>>,
        ) -> Result<String, String> {
            nyx_core::home_assistant::gate_call(domain, service, entity_id)?;
            let id = entity_id.unwrap_or("");
            let data = data.cloned().unwrap_or_default();
            let mut states = self.states.lock().unwrap();
            let s = states.get_mut(id).ok_or("unknown entity")?;
            let mode = data.get("hvac_mode").and_then(Value::as_str);
            if data.contains_key("hvac_mode") && !mode.is_some_and(|m| HVAC_MODES.contains(&m)) {
                return Err("400 invalid hvac_mode".into());
            }
            match (domain, service) {
                ("light", "turn_on") => {
                    let colors: Vec<&str> = ["rgb_color", "color_temp_kelvin", "hs_color"]
                        .into_iter()
                        .filter(|k| data.contains_key(*k))
                        .collect();
                    if colors.len() > 1 {
                        return Err("400 two or more values in the same group of exclusion".into());
                    }
                    if data.values().any(Value::is_null) {
                        return Err("400 null value".into());
                    }
                    s["state"] = json!("on");
                    if let Some(rgb) = data.get("rgb_color") {
                        s["attributes"]["color_mode"] = json!("rgb");
                        s["attributes"]["rgb_color"] = rgb.clone();
                        s["attributes"]["color_temp_kelvin"] = Value::Null;
                    }
                    if let Some(k) = data.get("color_temp_kelvin") {
                        s["attributes"]["color_mode"] = json!("color_temp");
                        s["attributes"]["color_temp_kelvin"] = k.clone();
                        s["attributes"]["rgb_color"] = json!([255, 200, 150]);
                    }
                }
                ("light", "turn_off") => s["state"] = json!("off"),
                ("climate", "set_temperature") => {
                    let t = data.get("temperature").and_then(Value::as_f64);
                    let range = data.contains_key("target_temp_low")
                        && data.contains_key("target_temp_high");
                    if t.is_none() && !range {
                        return Err("400 some but not all values in the same group".into());
                    }
                    if let Some(t) = t {
                        s["attributes"]["temperature"] = json!(t);
                    }
                    if let Some(m) = mode {
                        s["state"] = json!(m);
                    }
                }
                ("climate", "set_hvac_mode") => s["state"] = json!(mode.ok_or("400")?),
                ("scene", "turn_on") => {}
                _ => return Err(format!("400 unknown service {domain}.{service}")),
            }
            self.calls
                .lock()
                .unwrap()
                .push((format!("{domain}.{service}:{id}"), Value::Object(data)));
            Ok("ok".into())
        }
    }

    fn undo_dir(label: &str) -> (std::path::PathBuf, crate::perm::ConfigGuard) {
        let dir = std::env::temp_dir().join(format!("grokhub-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let guard = crate::perm::ConfigGuard::set(&dir);
        (dir, guard)
    }

    /// Undo the newest device change by its ledger id, as the app does.
    fn undo_last(dir: &std::path::Path) {
        use crate::harness::{ChangeKind, ChangeLedger, UndoAsk, undo_change};
        let ledger = ChangeLedger::load_kind(dir, ChangeKind::Device);
        let id = ledger.all().last().unwrap().id.clone();
        let target = super::super::home_device_change::DeviceTarget {
            config_dir: dir,
            entity_id: &id,
        };
        undo_change(dir, &target, UndoAsk::from_typing()).unwrap();
    }

    fn ok(name: &str, args: Value) -> String {
        let out = run(name, &args);
        assert!(!out.failed, "{}", out.text);
        out.text
    }

    fn thermostat(state: &str, attrs: Value) -> Value {
        json!({"entity_id": "climate.house", "state": state, "attributes": attrs})
    }

    #[test]
    fn strict_scene_accepts_the_documented_id() {
        let (dir, _cfg) = undo_dir("strict-scene");
        let ha = Strict::new(
            TemperatureUnit::Celsius,
            &[json!({"entity_id": "scene.movie", "state": "unknown", "attributes": {}})],
        );
        let _g = TestHost::set(ha.clone());
        for scene in ["ha:scene.movie", "scene.movie", "movie"] {
            ok(RUN_SCENE, json!({"scene": scene}));
            assert_eq!(ha.last().0, "scene.turn_on:scene.movie");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strict_temperature_is_sent_in_the_servers_unit() {
        let (dir, _cfg) = undo_dir("strict-temp");
        for (unit, args, want) in [
            (TemperatureUnit::Fahrenheit, json!({"target_f": 70}), 70.0),
            (TemperatureUnit::Celsius, json!({"target_f": 70}), 21.1),
            (TemperatureUnit::Fahrenheit, json!({"target_c": 20}), 68.0),
            (TemperatureUnit::Celsius, json!({"target_c": 21.5}), 21.5),
        ] {
            let ha = Strict::new(unit, &[thermostat("heat", json!({"temperature": 19}))]);
            let _g = TestHost::set(ha.clone());
            let mut args = args;
            args["device"] = json!("ha:climate.house");
            ok(SET_TEMPERATURE, args);
            assert_eq!(ha.last().1["temperature"].as_f64(), Some(want));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strict_undo_restores_one_color() {
        let (dir, _cfg) = undo_dir("strict-color");
        for (attrs, change, want) in [
            (
                json!({"color_mode": "hs", "rgb_color": [10, 20, 30], "color_temp_kelvin": null}),
                json!({"color_temp_k": 3000}),
                json!({"rgb_color": [10, 20, 30]}),
            ),
            (
                json!({"color_mode": "color_temp", "rgb_color": [255, 190, 140], "color_temp_kelvin": 2700}),
                json!({"rgb": [1, 2, 3]}),
                json!({"color_temp_kelvin": 2700}),
            ),
            (
                json!({"rgb_color": [10, 20, 30], "color_temp_kelvin": null}),
                json!({"color_temp_k": 3000, "rgb": null}),
                json!({"rgb_color": [10, 20, 30]}),
            ),
        ] {
            let ha = Strict::new(
                TemperatureUnit::Celsius,
                &[json!({"entity_id": "light.a", "state": "on", "attributes": attrs})],
            );
            let _g = TestHost::set(ha.clone());
            let mut change = change;
            change["device"] = json!("ha:light.a");
            ok(SET_COLOR, change);
            undo_last(&dir);
            assert_eq!(ha.last(), ("light.turn_on:light.a".to_string(), want));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strict_undo_restores_the_hvac_mode() {
        let (dir, _cfg) = undo_dir("strict-mode");
        for (before, service, want) in [
            (
                thermostat("cool", json!({"temperature": 24})),
                "set_temperature",
                json!({"temperature": 24, "hvac_mode": "cool"}),
            ),
            (
                thermostat("off", json!({"temperature": null})),
                "set_hvac_mode",
                json!({"hvac_mode": "off"}),
            ),
            (
                thermostat(
                    "heat_cool",
                    json!({"temperature": null, "target_temp_low": 18, "target_temp_high": 24}),
                ),
                "set_temperature",
                json!({"target_temp_low": 18, "target_temp_high": 24, "hvac_mode": "heat_cool"}),
            ),
        ] {
            let ha = Strict::new(TemperatureUnit::Celsius, &[before]);
            let _g = TestHost::set(ha.clone());
            ok(
                SET_TEMPERATURE,
                json!({"device": "ha:climate.house", "target_c": 21, "mode": "heat"}),
            );
            undo_last(&dir);
            assert_eq!(
                ha.last(),
                (format!("climate.{service}:climate.house"), want)
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strict_long_entity_ids_work_and_undo() {
        let (dir, _cfg) = undo_dir("strict-long");
        let id = format!("light.{}", "a".repeat(64));
        assert_eq!(id.len(), 70);
        let ha = Strict::new(
            TemperatureUnit::Celsius,
            &[json!({"entity_id": id, "state": "on", "attributes": {}})],
        );
        let _g = TestHost::set(ha.clone());
        ok(SET_POWER, json!({"device": id, "on": false}));
        assert_eq!(ha.last().0, format!("light.turn_off:{id}"));
        undo_last(&dir);
        assert_eq!(ha.last().0, format!("light.turn_on:{id}"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct NoMatter;

    impl super::super::home_matter::MatterOps for NoMatter {
        fn invoke(&self, _: &str, _: u32, _: &str, _: &str, _: &Value) -> Result<String, String> {
            Err("unused".into())
        }
        fn read(&self, _: &str, _: u32, _: &str, _: &str) -> Result<Value, String> {
            Err("unused".into())
        }
        fn commission(
            &self,
            _: &str,
        ) -> Result<String, super::super::home_matter::MatterCommissionError> {
            Ok("1".into())
        }
    }

    #[test]
    fn home_tools_wait_for_a_matter_device() {
        use super::super::home_matter;
        let _m = home_matter::TestHost::set(Arc::new(NoMatter));
        assert!(!available());
        assert_eq!(run(LIST_DEVICES, &json!({})).text, OFF_MSG);
        home_matter::register_device("matter:fab:1:1", DeviceKind::Light, "Kitchen lamp");
        assert!(available());
    }

    #[test]
    fn device_list_includes_matter_devices() {
        use super::super::home_matter;
        let _m = home_matter::TestHost::set(Arc::new(NoMatter));
        home_matter::register_device("matter:fab:1:1", DeviceKind::Light, "Kitchen lamp");
        home_matter::register_device("matter:fab:2:1", DeviceKind::Thermostat, "Hall");
        assert_eq!(
            ok(LIST_DEVICES, json!({})),
            "2 devices:\n- matter:fab:1:1 [Kitchen lamp]\n- matter:fab:2:1 [Hall]"
        );
        assert_eq!(
            ok(LIST_ENTITIES, json!({"domain": "climate"})),
            "1 devices:\n- matter:fab:2:1 [Hall]"
        );
        let _g = TestHost::set(Strict::new(TemperatureUnit::Celsius, &[]));
        assert_eq!(
            ok(LIST_DEVICES, json!({"room": "kitchen"})),
            "1 entities:\n- light.a [on] A\n\n1 devices:\n- matter:fab:1:1 [Kitchen lamp]"
        );
        assert_eq!(
            ok(LIST_DEVICES, json!({"kind": "lock"})),
            "1 entities:\n- light.a [on] A"
        );
    }
}
