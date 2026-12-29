use super::*;
use crate::perm::ConfigGuard;

fn call(args: Value) -> Result<Value, String> {
    let dir = std::env::temp_dir();
    let ctx = ToolCtx {
        workspace: &dir,
        desktop: None,
        stop: &|| false,
        tasks: None,
        owner: None,
        session: Some("tune-tests"),
        live: None,
    };
    let out = crate::tools::dispatch(&ctx, TUNE, &args.to_string());
    if out.failed {
        return Err(out.text);
    }
    let from = out.text.find("Tier 1: ").unwrap() + 8;
    let mut values = serde_json::Deserializer::from_str(&out.text[from..]).into_iter::<Value>();
    Ok(values.next().unwrap().unwrap())
}

fn setting(state: &Value, key: &str) -> Value {
    let all = state["settings"].as_array().unwrap();
    all.iter().find(|s| s["key"] == key).unwrap().clone()
}

#[test]
fn the_ai_and_the_person_edit_one_setup() {
    let config = nyx_core::print3d::plate::Scratch::new().unwrap();
    let _guard = ConfigGuard::set(&config.0);
    let start = call(json!({"action": "read"})).unwrap();
    assert_eq!(start["machine"], "Creality K2 Plus 0.4 nozzle");
    assert_eq!(setting(&start, "walls")["source"], "preset");

    // The person changes the walls on the Slicer tab.
    session::with(&config.0, |session, registry| {
        let edits = [(SettingKey::Walls, Some(6.0.into()))];
        session.edit(registry, edits.into_iter().collect())
    })
    .unwrap();
    let applied = call(json!({"action": "apply", "settings": [
        {"key": "walls", "value": 3, "why": "Fewer walls print faster."},
        {"key": "infill", "value": 10, "why": "Less infill prints faster."},
    ]}))
    .unwrap();
    assert_eq!(applied["applied"][0]["key"], "infill");
    assert_eq!(applied["applied"][0]["to"], 10.0);
    assert_eq!(applied["keptUser"][0]["key"], "walls");
    assert_eq!(applied["keptUser"][0]["value"], 6.0);

    let now = call(json!({"action": "read"})).unwrap();
    assert_eq!(setting(&now, "walls")["value"], 6.0);
    assert_eq!(setting(&now, "infill")["why"], "Less infill prints faster.");
    let undone = call(json!({"action": "revert", "keys": ["infill"], "to": "preset"})).unwrap();
    assert_eq!(undone["settings"].as_array().unwrap().len(), 1);
    assert_eq!(setting(&undone, "infill")["value"], 15.0);
    // Undoing everything leaves what the person set, unless they ask.
    let undone = call(json!({"action": "revert", "to": "preset"})).unwrap();
    assert_eq!(undone["keptUser"], json!(["walls"]));
    assert_eq!(setting(&undone, "walls")["value"], 6.0);
    call(json!({"action": "apply", "settings": [
        {"key": "walls", "value": 3, "why": "Fewer walls print faster."},
    ]}))
    .unwrap();
    call(json!({"action": "revert", "change_pinned": ["walls"]})).unwrap();
    let last = call(json!({"action": "read"})).unwrap();
    assert_eq!(setting(&last, "walls")["value"], 3.0);
    assert_eq!(setting(&last, "walls")["source"], "ai");
}

#[test]
fn a_bad_call_says_what_is_wrong_and_changes_nothing() {
    let config = nyx_core::print3d::plate::Scratch::new().unwrap();
    let _guard = ConfigGuard::set(&config.0);
    let before = call(json!({"action": "read"})).unwrap();
    for (args, why) in [
        (json!({"action": "print"}), "unknown variant `print`"),
        (
            json!({"action": "read", "start": true}),
            "unknown field `start`",
        ),
        (
            json!({"action": "apply", "settings": [{"key": "walls", "value": 90, "why": "Solid."}]}),
            "Walls must be from 1 to 20.",
        ),
        (
            json!({"action": "apply", "settings": [{"key": "wall", "value": 3, "why": "Solid."}]}),
            "wall",
        ),
    ] {
        let said = call(args).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
    assert_eq!(call(json!({"action": "read"})).unwrap(), before);
    let groups = call(json!({"action": "settings"})).unwrap();
    assert_eq!(groups.as_array().unwrap().len(), 8);
}
