//! Holds every answer a test gets against the OpenAPI document: a member
//! the document calls required is there (F76). What a typed client reads
//! without asking whether it is there, the server sends.

use std::sync::LazyLock;

use axum::http::{Method, StatusCode};
use serde_json::Value;

static DOCUMENT: LazyLock<Value> =
    LazyLock::new(|| serde_json::to_value(kage_api::openapi()).unwrap());

/// Fails when `answer` lacks a member the document promises for it. An
/// answer the document does not describe is not looked at.
pub fn holds(method: &Method, path: &str, status: StatusCode, answer: &[u8]) {
    let Some(operation) = operation(method, path) else {
        return;
    };
    let Ok(answer) = serde_json::from_slice::<Value>(answer) else {
        return;
    };
    let response = resolve(&operation["responses"][status.as_str()]);
    let schemas = response["content"].as_object().into_iter().flatten();
    for (_, content) in schemas.filter(|(kind, _)| kind.ends_with("json")) {
        if let Err(missing) = promised(&content["schema"], &answer) {
            panic!("{method} {path} {status} has no {missing}: {answer}");
        }
    }
}

fn operation(method: &Method, path: &str) -> Option<&'static Value> {
    let path: Vec<&str> = path.split('?').next()?.split('/').collect();
    let known = DOCUMENT["paths"].as_object()?;
    let same = |template: &str| {
        let template: Vec<&str> = template.split('/').collect();
        template.len() == path.len()
            && template
                .iter()
                .zip(&path)
                .all(|(known, asked)| known.starts_with('{') || known == asked)
    };
    // A path that is written out goes before one with a parameter.
    known
        .iter()
        .filter(|(template, _)| same(template))
        .min_by_key(|(template, _)| template.matches('{').count())
        .and_then(|(_, item)| item.get(method.as_str().to_lowercase()))
}

fn resolve(part: &'static Value) -> &'static Value {
    match part["$ref"].as_str().and_then(|to| to.strip_prefix('#')) {
        Some(pointer) => DOCUMENT.pointer(pointer).unwrap(),
        None => part,
    }
}

/// `Err` with the first member that is required and not there.
fn promised(schema: &'static Value, value: &Value) -> Result<(), String> {
    let schema = resolve(schema);
    for all in schema["allOf"].as_array().into_iter().flatten() {
        promised(all, value)?;
    }
    for kind in ["oneOf", "anyOf"] {
        // A `null` is the variant that says so, and lacks nothing.
        let Some(variants) = schema[kind].as_array().filter(|_| !value.is_null()) else {
            continue;
        };
        let mut missing = Ok(());
        for variant in variants.iter().filter(|one| one["type"] != "null") {
            missing = promised(variant, value);
            if missing.is_ok() {
                break;
            }
        }
        missing?;
    }
    match value {
        Value::Object(members) => {
            for name in schema["required"].as_array().into_iter().flatten() {
                let name = name.as_str().unwrap();
                if !members.contains_key(name) {
                    return Err(format!("`{name}`"));
                }
            }
            for (name, member) in members {
                let schema = &schema["properties"][name];
                promised(schema, member).map_err(|missing| format!("{missing} in `{name}`"))?;
            }
            Ok(())
        }
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| promised(&schema["items"], item)),
        _ => Ok(()),
    }
}
