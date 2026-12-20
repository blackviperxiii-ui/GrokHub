//! Desktop tool schemas. The app supplies the screen driver through [`crate::DesktopOps`].

use serde_json::{json, Value};

pub const NAMES: &[&str] = &[
    "screenshot",
    "screen_controls",
    "click",
    "set_control_text",
    "move",
    "drag",
    "scroll",
    "type",
    "key",
];

pub fn schemas() -> Vec<Value> {
    let monitor = json!({
        "type": "string",
        "description": "Monitor id, or \"all\". Defaults to \"all\". Coordinates are pixels in the last screenshot of that monitor."
    });
    let button = json!({
        "type": "string",
        "enum": ["left", "right", "middle"],
        "description": "Mouse button. Defaults to left."
    });
    let observation_id = json!({
        "type": "string",
        "description": "observation_id from the last screenshot. Omit to bind to the latest screenshot."
    });
    let out = vec![
        tool(
            "screenshot",
            "Capture the screen as an image. The text is geometry for later clicks, including observation_id. Pass that observation_id on the next click, move, drag, scroll, type, or key.",
            json!({ "monitor": monitor }),
            &[],
        ),
        tool(
            "screen_controls",
            "List actionable controls of the focused window: ref, role, label, bounds, and actions. Password fields show a label only. The list expires after 30 seconds.",
            json!({ "monitor": monitor, "observation_id": observation_id }),
            &[],
        ),
        tool(
            "click",
            "Click at screenshot coordinates, or pass ref from screen_controls instead of x and y. double repeats the click. Pass observation_id from the last screenshot.",
            json!({
                "x": {"type": "number"},
                "y": {"type": "number"},
                "ref": {"type": "string"},
                "button": button,
                "double": {"type": "boolean"},
                "monitor": monitor,
                "observation_id": observation_id
            }),
            &[],
        ),
        tool(
            "set_control_text",
            "Click a control from screen_controls and type text into it. Password refs are refused.",
            json!({
                "ref": {"type": "string"},
                "text": {"type": "string"},
                "observation_id": observation_id
            }),
            &["ref", "text"],
        ),
        tool(
            "move",
            "Move the pointer to screenshot coordinates. Pass observation_id from the last screenshot.",
            json!({
                "x": {"type": "number"},
                "y": {"type": "number"},
                "monitor": monitor,
                "observation_id": observation_id
            }),
            &["x", "y"],
        ),
        tool(
            "drag",
            "Press, move in steps, and release. Pass observation_id from the last screenshot.",
            json!({
                "from_x": {"type": "number"},
                "from_y": {"type": "number"},
                "to_x": {"type": "number"},
                "to_y": {"type": "number"},
                "button": button,
                "monitor": monitor,
                "observation_id": observation_id
            }),
            &["from_x", "from_y", "to_x", "to_y"],
        ),
        tool(
            "scroll",
            "Move the pointer, then scroll. Positive dy is up. Positive dx is right. Pass observation_id from the last screenshot.",
            json!({
                "x": {"type": "number"},
                "y": {"type": "number"},
                "dx": {"type": "number"},
                "dy": {"type": "number"},
                "monitor": monitor,
                "observation_id": observation_id
            }),
            &["x", "y"],
        ),
        tool(
            "type",
            "Type Unicode text by injecting keystrokes. Does not read the clipboard. Pass observation_id from the last screenshot.",
            json!({ "text": {"type": "string"}, "observation_id": observation_id }),
            &["text"],
        ),
        tool(
            "key",
            "Press a key combo, for example Return, ctrl+c, or alt+F4. Pass observation_id from the last screenshot.",
            json!({ "keys": {"type": "string"}, "observation_id": observation_id }),
            &["keys"],
        ),
    ];
    debug_assert!(out.iter().all(|tool| {
        tool.get("name")
            .and_then(|name| name.as_str())
            .is_some_and(|name| NAMES.contains(&name))
    }));
    debug_assert_eq!(out.len(), NAMES.len());
    out
}

/// [`super::LOOK_AT_SCREEN`]: look at the screen without desktop control.
pub fn look_schema() -> Value {
    tool(
        super::LOOK_AT_SCREEN,
        "See the screen as an image, on any desktop, no desktop control needed. Use this, \
         never shell screenshot commands.",
        json!({ "monitor": {
            "type": "string",
            "description": "Monitor id or \"all\" (default)."
        }}),
        &[],
    )
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "parameters": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::schema_check::schema_miss;

    #[test]
    fn observation_id_is_accepted_and_unknown_keys_are_rejected() {
        let tools = schemas();
        for name in ["click", "move", "drag", "scroll", "type", "key"] {
            let tool = tools.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(
                tool["parameters"]["properties"]["observation_id"]["type"], "string",
                "{name}"
            );
            assert_eq!(tool["parameters"]["additionalProperties"], false, "{name}");
        }
        assert_eq!(
            schema_miss(&tools, "click", r#"{"x":1,"y":2,"observation_id":"o1"}"#),
            None
        );
        assert_eq!(
            schema_miss(&tools, "click", r#"{"ref":"0/0/1","observation_id":"o1"}"#),
            None
        );
        assert_eq!(
            schema_miss(&tools, "screen_controls", r#"{"observation_id":"o1"}"#),
            None
        );
        assert_eq!(
            schema_miss(&tools, "set_control_text", r#"{"ref":"0/0/1","text":"hi"}"#),
            None
        );
        assert_eq!(
            schema_miss(&tools, "type", r#"{"text":"hi","observation_id":"o1"}"#),
            None
        );
        let extra = schema_miss(&tools, "click", r#"{"x":1,"y":2,"nope":true}"#).unwrap();
        assert_eq!(extra, "unknown field nope");
        let shot = tools.iter().find(|t| t["name"] == "screenshot").unwrap();
        assert!(shot["description"]
            .as_str()
            .unwrap()
            .contains("observation_id"));
    }
}
