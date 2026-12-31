//! Argument check for a local tool call. llama-server turns the same JSON
//! schema into a grammar when it is started with `--jinja`. A call that still
//! misses the schema is sent back once; the next miss is a plain error.

use serde_json::Value;

/// What the model and the chat see after the one repair has already been used.
pub const PLAIN_SCHEMA_ERROR: &str = "not run: the tool arguments do not match the schema";

/// How the first miss's message begins.
pub const SCHEMA_MISS_START: &str = "not run: tool arguments do not match the schema";

/// What the rest of a reply gets once a call misses its schema after the one repair.
pub const SCHEMA_GAVE_UP: &str =
    "not run: an earlier call in this reply did not match its schema again, so the turn ends here";

/// `already_repaired` is true when this turn already sent one schema miss back.
pub fn schema_message(already_repaired: bool, why: &str) -> String {
    if already_repaired {
        PLAIN_SCHEMA_ERROR.to_string()
    } else {
        format!("{SCHEMA_MISS_START} ({why}). Send this call once more with arguments that match.")
    }
}

/// Keywords enforced by [`check_value`] as the grammar-enforced JSON Schema subset.
pub const SUPPORTED_VALIDATION_KEYWORDS: &[&str] = &[
    "type",
    "enum",
    "const",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "minItems",
    "maxItems",
    "minLength",
    "maxLength",
    "pattern",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "anyOf",
    "oneOf",
    "allOf",
    "$defs",
    "definitions",
    "$ref",
];

/// Maximum local `$ref` nesting depth to guard against cyclic schemas.
const MAX_REF_DEPTH: usize = 16;

/// Benign metadata/annotation keywords that do not constrain argument values.
const ANNOTATION_KEYWORDS: &[&str] = &[
    "description",
    "title",
    "default",
    "examples",
    "$schema",
    "$comment",
    "readOnly",
    "writeOnly",
    "deprecated",
];

fn is_supported_keyword(keyword: &str) -> bool {
    SUPPORTED_VALIDATION_KEYWORDS.contains(&keyword)
        || ANNOTATION_KEYWORDS.contains(&keyword)
        || keyword.starts_with("x-")
}

/// Resolve a local `#/$defs/<name>` or `#/definitions/<name>` pointer against `root`.
fn resolve_local_ref<'a>(root: &'a Value, pointer: &str) -> Option<&'a Value> {
    if let Some(name) = pointer.strip_prefix("#/$defs/") {
        return root.get("$defs")?.as_object()?.get(name);
    }
    if let Some(name) = pointer.strip_prefix("#/definitions/") {
        return root.get("definitions")?.as_object()?.get(name);
    }
    None
}

/// Return any JSON Schema keywords in `schema` outside the grammar-enforced subset
/// (including external or unresolvable `$ref` targets).
///
/// Paths are returned sorted and deduplicated, e.g. `"properties.foo.pattern"`.
pub fn unsupported_keywords(schema: &Value) -> Vec<String> {
    let mut found = Vec::new();
    collect_unsupported_keywords(schema, schema, "", &mut found);
    found.sort_unstable();
    found.dedup();
    found
}

/// Reject a JSON Schema that uses keywords outside the grammar-enforced subset.
pub fn validate_schema_subset(schema: &Value) -> Result<(), String> {
    let bad = unsupported_keywords(schema);
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("unsupported schema keyword(s): {}", bad.join(", ")))
    }
}

fn collect_unsupported_keywords(root: &Value, schema: &Value, path: &str, out: &mut Vec<String>) {
    let Some(obj) = schema.as_object() else {
        return;
    };
    for (key, val) in obj {
        if !is_supported_keyword(key) {
            let at = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            out.push(at);
            continue;
        }
        match key.as_str() {
            "pattern" => {
                if val
                    .as_str()
                    .is_none_or(|pat| regex::Regex::new(pat).is_err())
                {
                    let at = if path.is_empty() {
                        "pattern".to_string()
                    } else {
                        format!("{path}.pattern")
                    };
                    out.push(at);
                }
            }
            "$ref" => {
                let valid = val
                    .as_str()
                    .and_then(|ptr| resolve_local_ref(root, ptr))
                    .is_some();
                if !valid {
                    let at = if path.is_empty() {
                        "$ref".to_string()
                    } else {
                        format!("{path}.$ref")
                    };
                    out.push(at);
                }
            }
            "$defs" | "definitions" => {
                if let Some(defs) = val.as_object() {
                    for (def_name, sub) in defs {
                        let next = if path.is_empty() {
                            format!("{key}.{def_name}")
                        } else {
                            format!("{path}.{key}.{def_name}")
                        };
                        collect_unsupported_keywords(root, sub, &next, out);
                    }
                }
            }
            "properties" => {
                if let Some(props) = val.as_object() {
                    for (prop_name, sub) in props {
                        let next = if path.is_empty() {
                            format!("properties.{prop_name}")
                        } else {
                            format!("{path}.properties.{prop_name}")
                        };
                        collect_unsupported_keywords(root, sub, &next, out);
                    }
                }
            }
            "additionalProperties" if val.is_object() => {
                let next = if path.is_empty() {
                    "additionalProperties".to_string()
                } else {
                    format!("{path}.additionalProperties")
                };
                collect_unsupported_keywords(root, val, &next, out);
            }
            "items" if val.is_object() => {
                let next = if path.is_empty() {
                    "items".to_string()
                } else {
                    format!("{path}.items")
                };
                collect_unsupported_keywords(root, val, &next, out);
            }
            "anyOf" | "oneOf" | "allOf" => {
                if let Some(branches) = val.as_array() {
                    for (i, branch) in branches.iter().enumerate() {
                        let next = if path.is_empty() {
                            format!("{key}[{i}]")
                        } else {
                            format!("{path}.{key}[{i}]")
                        };
                        collect_unsupported_keywords(root, branch, &next, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Detect a multi-parameter tool call whose arguments are empty (`""` or `{}`).
/// Catches engine bugs like llama.cpp #34529 that emit blank calls for tools
/// that declare required fields. Tools with all-optional parameters (for
/// example `board_cards` filter queries) still accept `{}`.
pub fn empty_multi_param_call(tools: &[Value], name: &str, arguments: &str) -> Option<String> {
    let params = tool_parameters(tools, name)?;
    let prop_count = params
        .get("properties")
        .and_then(Value::as_object)
        .map_or(0, serde_json::Map::len);
    if prop_count < 2 {
        return None;
    }
    let required_count = params
        .get("required")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if required_count == 0 {
        return None;
    }
    let is_empty = if arguments.trim().is_empty() {
        true
    } else {
        matches!(
            serde_json::from_str::<Value>(arguments),
            Ok(Value::Object(ref map)) if map.is_empty()
        )
    };
    is_empty.then(|| {
        format!(
            "empty arguments for multi-parameter tool `{name}` ({prop_count} parameters defined)"
        )
    })
}

/// Why `arguments` miss the schema of `name` in `tools`.
///
/// `None` when the call is not a schema problem: the tool is not in the list
/// (dispatch owns that), or the arguments are not a JSON object (the parse
/// path owns that). An empty string is an empty object, same as tool dispatch.
pub fn schema_miss(tools: &[Value], name: &str, arguments: &str) -> Option<String> {
    let params = tool_parameters(tools, name)?;
    let value = if arguments.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        match serde_json::from_str::<Value>(arguments) {
            Ok(v) if v.is_object() => v,
            _ => return None,
        }
    };
    if let Err(err) = validate_schema_subset(&params) {
        return Some(err);
    }
    check_value(&params, &params, &value, "", 0)
        .err()
        .or_else(|| empty_multi_param_call(tools, name, arguments))
}

/// [`schema_miss`] against the grammar-safe schema the device was sent.
pub fn local_schema_miss(tools: &[Value], name: &str, arguments: &str) -> Option<String> {
    let params = tool_parameters(tools, name)?;
    let clean = crate::local_harness::grammar::sanitize_arguments(&params);
    schema_miss(
        &[serde_json::json!({"name": name, "parameters": clean})],
        name,
        arguments,
    )
}

fn tool_parameters(tools: &[Value], name: &str) -> Option<Value> {
    tools.iter().find_map(|tool| {
        let function = tool.get("function").unwrap_or(tool);
        if function.get("name").and_then(Value::as_str) != Some(name) {
            return None;
        }
        Some(
            function
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({"type": "object", "properties": {}})),
        )
    })
}

fn check_value(
    root: &Value,
    schema: &Value,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    if let Some(b) = schema.as_bool() {
        if b {
            return Ok(());
        }
        let at = if path.is_empty() { "value" } else { path };
        return Err(format!("{at} is not allowed"));
    }
    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };
    for key in schema_obj.keys() {
        if !is_supported_keyword(key) {
            return Err(format!("unsupported schema keyword {key}"));
        }
    }
    if let Some(ptr) = schema_obj.get("$ref").and_then(Value::as_str) {
        if depth >= MAX_REF_DEPTH {
            return Err("schema $ref depth limit exceeded".into());
        }
        let target = resolve_local_ref(root, ptr)
            .ok_or_else(|| format!("unsupported schema keyword $ref ({ptr})"))?;
        check_value(root, target, value, path, depth + 1)?;
    }
    let at = if path.is_empty() { "value" } else { path };
    if let Some(kinds) = schema.get("type") {
        let ok = match kinds {
            Value::String(one) => type_ok(one, value),
            Value::Array(list) => list
                .iter()
                .filter_map(Value::as_str)
                .any(|one| type_ok(one, value)),
            _ => true,
        };
        if !ok {
            let expect = match kinds {
                Value::String(one) => type_phrase(one),
                other => format!("a {other}"),
            };
            return Err(format!("{at} is not {expect}"));
        }
    }
    if let Some(expected) = schema.get("const") {
        if value != expected {
            return Err(format!("{at} does not match expected constant"));
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.iter().any(|item| item == value) {
            return Err(format!("{at} is not one of the allowed values"));
        }
    }
    if let Some(s) = value.as_str() {
        let len = s.chars().count();
        if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
            if (len as u64) < min {
                return Err(format!("{at} must be at least {min} character(s)"));
            }
        }
        if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
            if (len as u64) > max {
                return Err(format!("{at} must be at most {max} character(s)"));
            }
        }
        if let Some(pat) = schema.get("pattern").and_then(Value::as_str) {
            let re = regex::Regex::new(pat)
                .map_err(|_| format!("unsupported schema keyword pattern ({pat})"))?;
            if !re.is_match(s) {
                return Err(format!("{at} does not match pattern {pat}"));
            }
        }
    }
    if let Some(num) = value.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
            if num < min {
                return Err(format!("{at} must be >= {min}"));
            }
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
            if num > max {
                return Err(format!("{at} must be <= {max}"));
            }
        }
        if let Some(min) = schema.get("exclusiveMinimum").and_then(Value::as_f64) {
            if num <= min {
                return Err(format!("{at} must be > {min}"));
            }
        }
        if let Some(max) = schema.get("exclusiveMaximum").and_then(Value::as_f64) {
            if num >= max {
                return Err(format!("{at} must be < {max}"));
            }
        }
    }
    if value.is_object()
        && (schema.get("properties").is_some()
            || schema.get("required").is_some()
            || schema.get("additionalProperties").is_some())
    {
        check_object(root, schema, value, path, depth)?;
    }
    if let Some(list) = value.as_array() {
        if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
            if (list.len() as u64) < min {
                return Err(format!("{at} must have at least {min} item(s)"));
            }
        }
        if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
            if (list.len() as u64) > max {
                return Err(format!("{at} must have at most {max} item(s)"));
            }
        }
        if let Some(items) = schema.get("items") {
            for (i, item) in list.iter().enumerate() {
                let child = if path.is_empty() {
                    format!("[{i}]")
                } else {
                    format!("{path}[{i}]")
                };
                check_value(root, items, item, &child, depth)?;
            }
        }
    }
    if let Some(branches) = schema.get("allOf").and_then(Value::as_array) {
        for branch in branches {
            check_value(root, branch, value, path, depth)?;
        }
    }
    if let Some(branches) = schema.get("anyOf").and_then(Value::as_array) {
        if !branches
            .iter()
            .any(|b| check_value(root, b, value, path, depth).is_ok())
        {
            return Err(format!("{at} does not match any allowed schema"));
        }
    }
    if let Some(branches) = schema.get("oneOf").and_then(Value::as_array) {
        let matched = branches
            .iter()
            .filter(|b| check_value(root, b, value, path, depth).is_ok())
            .count();
        if matched != 1 {
            return Err(format!(
                "{at} must match exactly one schema (matched {matched})"
            ));
        }
    }
    Ok(())
}

fn schema_allows_null(schema: &Value) -> bool {
    match schema.get("type") {
        Some(Value::String(s)) => s == "null",
        Some(Value::Array(list)) => list.iter().any(|v| v.as_str() == Some("null")),
        _ => false,
    }
}

fn check_object(
    root: &Value,
    schema: &Value,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    let Some(obj) = value.as_object() else {
        return Ok(());
    };
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            let allows_null = properties
                .and_then(|p| p.get(name))
                .is_some_and(schema_allows_null);
            let missing = match obj.get(name) {
                None => true,
                Some(Value::Null) => !allows_null,
                Some(_) => false,
            };
            if missing {
                return Err(format!("missing {name}"));
            }
        }
    }
    match schema.get("additionalProperties") {
        Some(Value::Bool(false)) => {
            let mut unknown: Vec<&str> = obj
                .keys()
                .map(String::as_str)
                .filter(|key| properties.is_none_or(|p| !p.contains_key(*key)))
                .collect();
            unknown.sort_unstable();
            if let Some(name) = unknown.first() {
                return Err(format!("unknown field {name}"));
            }
        }
        Some(extra_schema) if extra_schema.is_object() => {
            let mut unknown: Vec<&str> = obj
                .keys()
                .map(String::as_str)
                .filter(|key| properties.is_none_or(|p| !p.contains_key(*key)))
                .collect();
            unknown.sort_unstable();
            for name in unknown {
                if let Some(child) = obj.get(name) {
                    let at = if path.is_empty() {
                        name.to_string()
                    } else {
                        format!("{path}.{name}")
                    };
                    check_value(root, extra_schema, child, &at, depth)?;
                }
            }
        }
        _ => {}
    }
    if let Some(properties) = properties {
        for (name, spec) in properties {
            if let Some(child) = obj.get(name) {
                let at = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                check_value(root, spec, child, &at, depth)?;
            }
        }
    }
    Ok(())
}

fn type_phrase(spec: &str) -> String {
    match spec {
        "integer" => "an integer".into(),
        "object" => "an object".into(),
        "array" => "an array".into(),
        other => format!("a {other}"),
    }
}

fn type_ok(spec: &str, value: &Value) -> bool {
    match spec {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "null" => value.is_null(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Vec<Value> {
        vec![serde_json::json!({
            "type": "function",
            "name": "read_file",
            "parameters": {
                "type": "object",
                "properties": {
                    "target_file": {"type": "string"},
                    "limit": {"type": "integer"}
                },
                "required": ["target_file"],
                "additionalProperties": false
            }
        })]
    }

    #[test]
    fn a_literal_malformed_read_misses_the_schema_and_one_repair_then_a_plain_error() {
        let tools = tools();
        let missing = schema_miss(&tools, "read_file", "{}").unwrap();
        assert_eq!(missing, "missing target_file");
        assert_eq!(
            schema_message(false, &missing),
            "not run: tool arguments do not match the schema (missing target_file). Send this call once more with arguments that match."
        );
        let wrong = schema_miss(&tools, "read_file", r#"{"target_file":1}"#).unwrap();
        assert_eq!(wrong, "target_file is not a string");
        let extra = schema_miss(
            &tools,
            "read_file",
            r#"{"target_file":"note.txt","mode":"raw"}"#,
        )
        .unwrap();
        assert_eq!(extra, "unknown field mode");
        let fraction = schema_miss(
            &tools,
            "read_file",
            r#"{"target_file":"note.txt","limit":1.5}"#,
        )
        .unwrap();
        assert_eq!(fraction, "limit is not an integer");
        assert_eq!(
            schema_miss(&tools, "read_file", r#"{"target_file":"note.txt"}"#),
            None
        );
        assert_eq!(
            schema_message(true, "missing target_file"),
            PLAIN_SCHEMA_ERROR
        );
        assert_eq!(
            schema_miss(&tools, "read_file", "not json"),
            None,
            "a non-object stays on the parse path"
        );
        assert_eq!(
            schema_miss(&tools, "not_a_tool", "{}"),
            None,
            "an unknown tool stays on the dispatch path"
        );
    }

    #[test]
    fn grammar_enforced_subset_checks_bounds_combinators_and_rejects_unsupported_keywords() {
        let constrained = vec![serde_json::json!({
            "type": "function",
            "name": "edit_box",
            "parameters": {
                "type": "object",
                "properties": {
                    "mode": {"const": "patch"},
                    "name": {"type": "string", "minLength": 2, "maxLength": 5},
                    "fuzz": {"type": "integer", "minimum": 0, "maximum": 3},
                    "dims": {
                        "type": "array",
                        "items": {"type": "number", "exclusiveMinimum": 0},
                        "minItems": 2,
                        "maxItems": 3
                    },
                    "target": {
                        "anyOf": [
                            {"type": "string", "minLength": 1},
                            {"type": "integer", "minimum": 1}
                        ]
                    },
                    "choice": {
                        "oneOf": [
                            {"type": "integer", "maximum": 10},
                            {"type": "integer", "minimum": 5}
                        ]
                    },
                    "tags": {
                        "type": "object",
                        "additionalProperties": {"type": "string"}
                    }
                },
                "required": ["mode"],
                "additionalProperties": false
            }
        })];

        assert_eq!(
            schema_miss(
                &constrained,
                "edit_box",
                r#"{"mode":"patch","name":"abc","fuzz":2,"dims":[1.5,2],"target":"ok","choice":3,"tags":{"a":"x"}}"#
            ),
            None
        );
        assert_eq!(
            schema_miss(&constrained, "edit_box", r#"{"mode":"other"}"#).as_deref(),
            Some("mode does not match expected constant")
        );
        assert_eq!(
            schema_miss(&constrained, "edit_box", r#"{"mode":"patch","name":"a"}"#).as_deref(),
            Some("name must be at least 2 character(s)")
        );
        assert_eq!(
            schema_miss(
                &constrained,
                "edit_box",
                r#"{"mode":"patch","name":"abcdef"}"#
            )
            .as_deref(),
            Some("name must be at most 5 character(s)")
        );
        assert_eq!(
            schema_miss(&constrained, "edit_box", r#"{"mode":"patch","fuzz":4}"#).as_deref(),
            Some("fuzz must be <= 3")
        );
        assert_eq!(
            schema_miss(&constrained, "edit_box", r#"{"mode":"patch","dims":[1]}"#).as_deref(),
            Some("dims must have at least 2 item(s)")
        );
        assert_eq!(
            schema_miss(
                &constrained,
                "edit_box",
                r#"{"mode":"patch","dims":[0, 2]}"#
            )
            .as_deref(),
            Some("dims[0] must be > 0")
        );
        assert_eq!(
            schema_miss(
                &constrained,
                "edit_box",
                r#"{"mode":"patch","target":false}"#
            )
            .as_deref(),
            Some("target does not match any allowed schema")
        );
        assert_eq!(
            schema_miss(&constrained, "edit_box", r#"{"mode":"patch","choice":7}"#).as_deref(),
            Some("choice must match exactly one schema (matched 2)")
        );
        assert_eq!(
            schema_miss(
                &constrained,
                "edit_box",
                r#"{"mode":"patch","tags":{"k":123}}"#
            )
            .as_deref(),
            Some("tags.k is not a string")
        );

        let pattern_tools = vec![serde_json::json!({
            "type": "function",
            "name": "regex_tool",
            "parameters": {
                "type": "object",
                "properties": {
                    "slug": {"type": "string", "pattern": "^[a-z]+$"}
                },
                "additionalProperties": false
            }
        })];
        assert!(unsupported_keywords(&pattern_tools[0]["parameters"]).is_empty());
        assert_eq!(
            schema_miss(&pattern_tools, "regex_tool", r#"{"slug":"abc"}"#),
            None
        );
        assert_eq!(
            schema_miss(&pattern_tools, "regex_tool", r#"{"slug":"123"}"#).as_deref(),
            Some("slug does not match pattern ^[a-z]+$")
        );

        let unsupported = vec![serde_json::json!({
            "type": "function",
            "name": "unsupported_tool",
            "parameters": {
                "type": "object",
                "properties": {
                    "ids": {"type": "array", "items": {"type": "string"}, "uniqueItems": true}
                },
                "patternProperties": {"^x_": {"type": "string"}},
                "not": {"required": ["forbidden"]}
            }
        })];
        let bad = unsupported_keywords(&unsupported[0]["parameters"]);
        assert_eq!(
            bad,
            vec![
                "not".to_string(),
                "patternProperties".to_string(),
                "properties.ids.uniqueItems".to_string(),
            ]
        );
        let err = schema_miss(&unsupported, "unsupported_tool", r#"{"ids":["a"]}"#).unwrap();
        assert!(err.contains("unsupported schema keyword"), "{err}");
        assert!(err.contains("properties.ids.uniqueItems"), "{err}");

        // Local #/$defs/$ref resolves and validates; external or broken $ref is rejected.
        let local_ref_tools = vec![serde_json::json!({
            "type": "function",
            "name": "ref_tool",
            "parameters": {
                "type": "object",
                "$defs": {"non_empty": {"type": "string", "minLength": 1}},
                "properties": {"a": {"$ref": "#/$defs/non_empty"}},
                "required": ["a"],
                "additionalProperties": false
            }
        })];
        assert!(unsupported_keywords(&local_ref_tools[0]["parameters"]).is_empty());
        assert_eq!(
            schema_miss(&local_ref_tools, "ref_tool", r#"{"a":"ok"}"#),
            None
        );
        assert_eq!(
            schema_miss(&local_ref_tools, "ref_tool", r#"{"a":""}"#).as_deref(),
            Some("a must be at least 1 character(s)")
        );

        let external_ref = serde_json::json!({
            "type": "object",
            "properties": {
                "a": {"$ref": "https://example.com/schema.json"},
                "b": {"$ref": "#/$defs/missing"}
            }
        });
        assert_eq!(
            unsupported_keywords(&external_ref),
            vec![
                "properties.a.$ref".to_string(),
                "properties.b.$ref".to_string()
            ]
        );
    }

    #[test]
    fn all_builtin_tool_schemas_stay_within_the_grammar_enforced_subset() {
        let mut bad = Vec::new();
        for def in crate::tools::defs::all_defs() {
            let schema = (def.schema)();
            let params = schema
                .get("parameters")
                .or_else(|| schema.pointer("/function/parameters"))
                .cloned()
                .unwrap_or_default();
            let unsupported = unsupported_keywords(&params);
            if !unsupported.is_empty() {
                bad.push(format!("{}: {}", def.name, unsupported.join(", ")));
            }
        }
        assert!(
            bad.is_empty(),
            "built-in tools using unsupported JSON Schema keywords:\n{}",
            bad.join("\n")
        );
    }

    #[test]
    fn empty_multi_param_call_rejects_empty_args_when_required_fields_exist() {
        let tools = vec![
            serde_json::json!({
                "name": "required_multi",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "content": {"type": "string"}
                    },
                    "required": ["path", "content"]
                }
            }),
            serde_json::json!({
                "name": "optional_multi",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "limit": {"type": "integer"}
                    }
                }
            }),
            serde_json::json!({
                "name": "single_param",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"}
                    },
                    "required": ["query"]
                }
            }),
        ];
        assert!(empty_multi_param_call(&tools, "required_multi", "").is_some());
        assert!(empty_multi_param_call(&tools, "required_multi", "{}").is_some());
        assert!(schema_miss(&tools, "required_multi", "{}").is_some());
        assert!(empty_multi_param_call(&tools, "required_multi", r#"{"path":"a.rs"}"#).is_none());
        // All-optional multi-param tools (board_cards filters) accept {}.
        assert!(empty_multi_param_call(&tools, "optional_multi", "").is_none());
        assert!(empty_multi_param_call(&tools, "optional_multi", "{}").is_none());
        assert!(schema_miss(&tools, "optional_multi", "{}").is_none());
        assert!(empty_multi_param_call(&tools, "single_param", "{}").is_none());
    }
}
