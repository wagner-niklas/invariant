//! The part of JSON Schema (draft 2020-12) that the schemas we check against use. A keyword that
//! is not known here is an error, so that no rule is skipped without a word.

use serde_json::Value;

/// Every place where `value` breaks `schema`, as "path: what".
pub fn validate(schema: &Value, value: &Value) -> Vec<String> {
    let mut out = vec![];
    check(schema, schema, value, "", &mut out);
    out
}

fn is(v: &Value, kind: &str) -> bool {
    match kind {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        _ => false,
    }
}

fn check(root: &Value, schema: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
    let rules = match schema {
        Value::Object(rules) => rules,
        Value::Bool(false) => return out.push(format!("{at}: not allowed")),
        _ => return,
    };
    let fits = |s: &Value| {
        let mut errors = vec![];
        check(root, s, v, at, &mut errors);
        errors.is_empty()
    };
    let list = |r: &Value| r.as_array().cloned().unwrap_or_default();
    let count = |r: &Value| r.as_u64().unwrap_or(0) as usize;
    let mut fail = |what: String| out.push(format!("{}: {what}", if at.is_empty() { "/" } else { at }));
    let mut deeper: Vec<(&Value, &Value, String)> = vec![];
    for (key, r) in rules {
        match key.as_str() {
            "$schema" | "$id" | "$comment" | "$defs" | "title" | "description" | "examples" | "then" | "else" => {}
            "$ref" => match r.as_str().and_then(|p| root.pointer(p.strip_prefix('#')?)) {
                Some(s) => deeper.push((s, v, at.to_string())),
                None => fail(format!("the schema refers to {r}, which it does not hold")),
            },
            "type" => {
                let kinds = if r.is_string() { vec![r.clone()] } else { list(r) };
                if !kinds.iter().filter_map(Value::as_str).any(|k| is(v, k)) {
                    fail(format!("is not of type {r}"));
                }
            }
            "const" if v != r => fail(format!("is not {r}")),
            "enum" if !list(r).contains(v) => fail(format!("{v} is not one of {r}")),
            "const" | "enum" => {}
            "required" => {
                for name in list(r).iter().filter_map(Value::as_str) {
                    if v.as_object().is_some_and(|o| !o.contains_key(name)) {
                        fail(format!("has no {name}"));
                    }
                }
            }
            "properties" => {
                for (name, s) in r.as_object().into_iter().flatten() {
                    if let Some(x) = v.get(name).filter(|_| v.is_object()) {
                        deeper.push((s, x, format!("{at}/{name}")));
                    }
                }
            }
            "additionalProperties" => {
                for (name, x) in v.as_object().into_iter().flatten() {
                    if rules.get("properties").is_none_or(|p| p.get(name).is_none()) {
                        deeper.push((r, x, format!("{at}/{name}")));
                    }
                }
            }
            "items" => deeper.extend(v.as_array().into_iter().flatten().enumerate().map(|(i, x)| (r, x, format!("{at}/{i}")))),
            "minItems" if v.as_array().is_some_and(|a| a.len() < count(r)) => fail(format!("has fewer than {r} items")),
            "minLength" if v.as_str().is_some_and(|s| s.chars().count() < count(r)) => fail(format!("has fewer than {r} characters")),
            "uniqueItems" if r == true && v.as_array().is_some_and(|a| a.iter().enumerate().any(|(i, x)| a[..i].contains(x))) => fail("repeats an item".into()),
            "minItems" | "minLength" | "uniqueItems" => {}
            "anyOf" if !list(r).iter().any(fits) => fail("fits none of the allowed forms".into()),
            "oneOf" if list(r).iter().filter(|s| fits(s)).count() != 1 => fail("does not fit exactly one of the allowed forms".into()),
            "anyOf" | "oneOf" => {}
            "if" => {
                if let Some(s) = rules.get(if fits(r) { "then" } else { "else" }) {
                    deeper.push((s, v, at.to_string()));
                }
            }
            other => fail(format!("the schema uses {other}, which is not checked here")),
        }
    }
    for (s, x, path) in deeper {
        check(root, s, x, &path, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_keyword_is_checked() {
        for (schema, good, bad) in [
            (json!({"type": ["string", "object"]}), json!("a"), json!(1)),
            (json!({"const": 1}), json!(1), json!(2)),
            (json!({"enum": ["a", "b"]}), json!("b"), json!("c")),
            (json!({"required": ["a"]}), json!({"a": 1}), json!({"b": 1})),
            (json!({"properties": {"a": {"type": "integer"}}, "additionalProperties": false}), json!({"a": 1}), json!({"a": 1, "b": 1})),
            (json!({"items": {"minLength": 2}, "minItems": 1}), json!(["ab"]), json!(["a"])),
            (json!({"minItems": 1}), json!([1]), json!([])),
            (json!({"uniqueItems": true}), json!([1, 2]), json!([1, 1])),
            (json!({"anyOf": [{"required": ["a"]}, {"required": ["b"]}]}), json!({"a": 1, "b": 1}), json!({})),
            (json!({"oneOf": [{"type": "string"}, {"const": "a"}]}), json!("b"), json!("a")),
            (json!({"if": {"type": "string"}, "then": {"minLength": 1}, "else": {"required": ["k"]}}), json!({"k": 1}), json!("")),
            (json!({"$ref": "#/$defs/x", "$defs": {"x": {"type": "null"}}}), json!(null), json!(0)),
        ] {
            assert_eq!(validate(&schema, &good), Vec::<String>::new(), "{schema}");
            assert!(!validate(&schema, &bad).is_empty(), "{schema} accepts {bad}");
        }
        assert!(!validate(&json!({"pattern": "a"}), &json!("b")).is_empty(), "an unknown rule is not skipped");
    }
}
