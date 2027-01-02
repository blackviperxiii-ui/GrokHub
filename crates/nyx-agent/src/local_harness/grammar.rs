//! Tool schemas cut down to what llama.cpp turns into a grammar reliably.

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{json, Map, Value};

const MAX_DEPTH: usize = 16;
/// llama.cpp expands repetition bounds into rules; long ones bloat it.
const MAX_REPEAT: u64 = 1_024;
const MAX_LENGTH: u64 = 2_048;

const TYPES: &[&str] = &[
    "string", "number", "integer", "boolean", "object", "array", "null",
];

/// `schema` in the subset llama.cpp's GBNF converter accepts. Local `$ref`s
/// are inlined so the result can sit inside another schema.
pub(crate) fn sanitize(schema: &Value) -> Value {
    let mut stack = Vec::new();
    walk(schema, schema, 0, &mut stack)
}

/// [`sanitize`] for a tool's arguments, which are always an object.
pub(crate) fn sanitize_arguments(schema: &Value) -> Value {
    let mut out = sanitize(schema);
    let Some(obj) = out.as_object_mut() else {
        return json!({"type": "object", "properties": {}});
    };
    if !obj.contains_key("type") && !obj.contains_key("anyOf") && !obj.contains_key("allOf") {
        obj.insert("type".into(), json!("object"));
        obj.entry("properties").or_insert_with(|| json!({}));
    }
    out
}

/// The most calls one constrained reply may hold.
const MAX_CALLS: u64 = 8;

/// The shape of a constrained reply: `{"calls": […]}` with one or more of
/// `branches`, or `{"reply": …}` unless a call is `required`.
pub(crate) fn calls_schema(branches: &[Value], required: bool) -> Value {
    let calls = json!({
        "type": "object",
        "properties": {"calls": {
            "type": "array",
            "items": {"anyOf": branches},
            "minItems": 1,
            "maxItems": MAX_CALLS
        }},
        "required": ["calls"],
        "additionalProperties": false
    });
    if required {
        return calls;
    }
    json!({"anyOf": [calls, {
        "type": "object",
        "properties": {"reply": {"type": "string"}},
        "required": ["reply"],
        "additionalProperties": false
    }]})
}

/// A request body whose [`calls_schema`] lists each call's `name` before its
/// `arguments`. llama.cpp makes the model write properties in schema order,
/// and a model made to write the arguments first picks the wrong tool.
pub(crate) struct NameFirst<'a>(pub(crate) &'a Value);

/// The way down from a request body to the properties of one call.
const TO_CALL: &[&str] = &[
    "response_format",
    "json_schema",
    "schema",
    "anyOf",
    "properties",
    "calls",
    "items",
    "anyOf",
    "properties",
];

/// The same way in a rendered completion, which has the schema at the top.
const RAW_TO_CALL: &[&str] = &[
    "json_schema",
    "anyOf",
    "properties",
    "calls",
    "items",
    "anyOf",
    "properties",
];

struct Down<'a>(&'a Value, &'static [&'static str]);

impl Serialize for NameFirst<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let path = if self.0.get("json_schema").is_some() {
            RAW_TO_CALL
        } else {
            TO_CALL
        };
        Down(self.0, path).serialize(s)
    }
}

impl Serialize for Down<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let Down(value, path) = *self;
        match (value, path.split_first()) {
            (Value::Array(items), _) => {
                let mut seq = s.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&Down(item, path))?;
                }
                seq.end()
            }
            (Value::Object(fields), Some((next, rest))) => {
                let mut map = s.serialize_map(Some(fields.len()))?;
                for (key, field) in fields {
                    // A schema that requires a call has no choice around it.
                    if key == next {
                        map.serialize_entry(key, &Down(field, rest))?;
                    } else if *next == "anyOf" && rest.first() == Some(&key.as_str()) {
                        map.serialize_entry(key, &Down(field, &rest[1..]))?;
                    } else {
                        map.serialize_entry(key, field)?;
                    }
                }
                map.end()
            }
            (Value::Object(fields), None) => {
                let mut map = s.serialize_map(Some(fields.len()))?;
                if let Some(name) = fields.get("name") {
                    map.serialize_entry("name", name)?;
                }
                for (key, field) in fields.iter().filter(|(k, _)| *k != "name") {
                    map.serialize_entry(key, field)?;
                }
                map.end()
            }
            _ => value.serialize(s),
        }
    }
}

/// The first required argument of `schema` that `arguments` lacks.
pub(crate) fn missing_argument(schema: &Value, arguments: &str) -> Option<String> {
    let required = schema["required"].as_array()?;
    let given: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    required
        .iter()
        .filter_map(Value::as_str)
        .find(|name| schema["properties"].get(*name).is_some() && given.get(*name).is_none())
        .map(str::to_string)
}

fn resolve<'a>(root: &'a Value, ptr: &str) -> Option<&'a Value> {
    let rest = ptr.strip_prefix('#')?;
    if rest.is_empty() {
        return Some(root);
    }
    rest.starts_with('/').then(|| root.pointer(rest)).flatten()
}

fn walk(root: &Value, schema: &Value, depth: usize, stack: &mut Vec<String>) -> Value {
    let obj = match schema {
        Value::Object(obj) if depth < MAX_DEPTH => obj,
        _ => return json!({}),
    };
    if let Some(ptr) = obj.get("$ref").and_then(Value::as_str) {
        if stack.iter().any(|p| p == ptr) {
            return json!({});
        }
        stack.push(ptr.to_string());
        let target = resolve(root, ptr)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut merged = target;
        for (k, v) in obj {
            if k != "$ref" {
                merged.insert(k.clone(), v.clone());
            }
        }
        let out = walk(root, &Value::Object(merged), depth + 1, stack);
        stack.pop();
        return out;
    }

    let mut out = Map::new();
    for key in ["description", "title", "default"] {
        if let Some(v) = obj.get(key) {
            let keep = key == "default" || v.is_string();
            if keep {
                out.insert(key.into(), v.clone());
            }
        }
    }

    if let Some(c) = obj.get("const") {
        out.insert("enum".into(), json!([c]));
        return Value::Object(out);
    }
    if let Some(list) = obj.get("enum").and_then(Value::as_array)
        && !list.is_empty()
    {
        let mut list = list.clone();
        if obj.get("nullable") == Some(&Value::Bool(true)) && !list.contains(&Value::Null) {
            list.push(Value::Null);
        }
        out.insert("enum".into(), Value::Array(list));
        if let Some(t) = types(obj) {
            out.insert("type".into(), t);
        }
        return Value::Object(out);
    }

    if let Some(t) = types(obj) {
        out.insert("type".into(), t);
    }

    for key in ["anyOf", "oneOf"] {
        if let Some(list) = obj.get(key).and_then(Value::as_array) {
            let mut branches: Vec<Value> = list
                .iter()
                .filter(|b| **b != Value::Bool(false))
                .map(|b| walk(root, b, depth + 1, stack))
                .collect();
            if branches.iter().any(|b| *b == json!({})) {
                // One open branch makes the whole union open.
                out.remove("type");
            } else if branches.len() == 1 {
                if let Value::Object(only) = branches.remove(0) {
                    for (k, v) in only {
                        out.entry(k).or_insert(v);
                    }
                }
            } else if !branches.is_empty() {
                out.entry("anyOf").or_insert(Value::Array(branches));
            }
        }
    }

    if let Some(list) = obj.get("allOf").and_then(Value::as_array) {
        let parts: Vec<Value> = list
            .iter()
            .map(|p| walk(root, p, depth + 1, stack))
            .filter(|p| *p != json!({}))
            .collect();
        if parts.len() == 1 {
            for (k, v) in parts[0].as_object().into_iter().flatten() {
                out.entry(k.clone()).or_insert_with(|| v.clone());
            }
        } else if !parts.is_empty() {
            out.insert("allOf".into(), Value::Array(parts));
        }
    }

    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        let clean: Map<String, Value> = props
            .iter()
            .filter(|(_, p)| **p != Value::Bool(false))
            .map(|(name, p)| (name.clone(), walk(root, p, depth + 1, stack)))
            .collect();
        if let Some(Value::Object(earlier)) = out.get_mut("properties") {
            earlier.extend(clean);
        } else {
            out.insert("properties".into(), Value::Object(clean));
        }
    }
    match obj.get("additionalProperties") {
        Some(Value::Bool(b)) => {
            out.insert("additionalProperties".into(), Value::Bool(*b));
        }
        Some(extra @ Value::Object(_)) => {
            let extra = walk(root, extra, depth + 1, stack);
            let extra = if extra == json!({}) {
                json!(true)
            } else {
                extra
            };
            out.insert("additionalProperties".into(), extra);
        }
        _ => {}
    }
    if let Some(required) = obj.get("required").and_then(Value::as_array) {
        let props = out.get("properties").and_then(Value::as_object);
        let mut names: Vec<Value> = out
            .get("required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for name in required.iter().filter_map(Value::as_str) {
            let name = json!(name);
            let declared = props.is_some_and(|p| p.contains_key(name.as_str().unwrap_or("")));
            if declared && !names.contains(&name) {
                names.push(name);
            }
        }
        out.insert("required".into(), Value::Array(names));
    }
    if !out.contains_key("type") && out.contains_key("properties") && !out.contains_key("anyOf") {
        out.insert("type".into(), json!("object"));
    }

    let items = obj.get("items").or_else(|| obj.get("prefixItems"));
    match items {
        Some(i @ Value::Object(_)) => {
            out.insert("items".into(), walk(root, i, depth + 1, stack));
        }
        Some(Value::Array(tuple)) if !tuple.is_empty() => {
            let mut kinds: Vec<Value> = Vec::new();
            for t in tuple {
                let t = walk(root, t, depth + 1, stack);
                if !kinds.contains(&t) {
                    kinds.push(t);
                }
            }
            let item = if kinds.len() == 1 {
                kinds.remove(0)
            } else {
                json!({"anyOf": kinds})
            };
            out.insert("items".into(), item);
        }
        _ => {}
    }
    for key in ["minItems", "maxItems"] {
        repeat(obj, &mut out, key, MAX_REPEAT);
    }
    for key in ["minLength", "maxLength"] {
        repeat(obj, &mut out, key, MAX_LENGTH);
    }
    if let Some(p) = obj.get("pattern").and_then(Value::as_str)
        && grammar_pattern(p)
    {
        out.insert("pattern".into(), json!(p));
    }
    for (incl, excl) in [
        ("minimum", "exclusiveMinimum"),
        ("maximum", "exclusiveMaximum"),
    ] {
        let bound = obj.get(incl).filter(|v| v.is_number()).cloned();
        match obj.get(excl) {
            Some(Value::Bool(true)) => {
                if let Some(b) = bound {
                    out.insert(excl.into(), b);
                    continue;
                }
            }
            Some(v) if v.is_number() => {
                out.insert(excl.into(), v.clone());
            }
            _ => {}
        }
        if let Some(b) = bound {
            out.insert(incl.into(), b);
        }
    }
    Value::Object(out)
}

fn types(obj: &Map<String, Value>) -> Option<Value> {
    let mut kinds: Vec<&str> = match obj.get("type")? {
        Value::String(one) => vec![one.as_str()],
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    kinds.retain(|k| TYPES.contains(k));
    let mut seen = Vec::new();
    kinds.retain(|k| {
        let new = !seen.contains(k);
        seen.push(*k);
        new
    });
    if obj.get("nullable") == Some(&Value::Bool(true)) && !kinds.contains(&"null") {
        kinds.push("null");
    }
    match kinds.as_slice() {
        [] => None,
        [one] => Some(json!(one)),
        many => Some(json!(many)),
    }
}

fn repeat(obj: &Map<String, Value>, out: &mut Map<String, Value>, key: &str, cap: u64) {
    let Some(n) = obj.get(key).and_then(Value::as_u64) else {
        return;
    };
    if n <= cap {
        out.insert(key.into(), json!(n));
    }
}

/// llama.cpp only takes whole-string patterns built from plain pieces.
fn grammar_pattern(p: &str) -> bool {
    if !p.starts_with('^') || !p.ends_with('$') || p.ends_with("\\$") {
        return false;
    }
    let body = &p[1..p.len() - 1];
    if body.contains('^') || body.contains('$') || body.contains("(?") {
        return false;
    }
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(n) if !n.is_ascii_alphanumeric() || "dDwWsSntr".contains(n) => {}
                _ => return false,
            }
        }
    }
    regex::Regex::new(p).is_ok()
}
