//! Says in the OpenAPI document which members of an answer are always
//! there (F76).
//!
//! The derive marks no `Option` member as required, because it cannot tell
//! a member that is always sent, `null` when there is nothing, from one
//! that may be left out. In an answer nearly every member is always sent,
//! so a typed client was told of 119 members that they might be missing.
//! Here every member of a schema only answers use is marked required, but
//! for those of [`SOMETIMES_ABSENT`]. A schema a request uses as well, or
//! alone, keeps what its type says: there, leaving a member out is the
//! caller's right.
//!
//! The integration tests hold every answer they get against the document.

use std::collections::BTreeSet;

use serde_json::Value;
use utoipa::openapi::schema::{AdditionalProperties, ArrayItems, Object, Schema};
use utoipa::openapi::{OpenApi, RefOr};

/// The members of answers that are left out when there is nothing to say,
/// by their schema. A type that skips a member when it is serialized
/// (`skip_serializing_if`) names it here.
const SOMETIMES_ABSENT: [(&str, &str); 10] = [
    // For a key with the admin scope only.
    ("AttemptView", "seed"),
    ("BehaviorView", "seed"),
    // Where a consent dialog was looked for (F89).
    ("BehaviorView", "consent"),
    // When there is something the caller should know (spec §16.7).
    ("FetchAccepted", "advisories"),
    ("FetchResult", "advisories"),
    ("JobView", "advisories"),
    // Where one persona is asked for by its id.
    ("PersonaAdminView", "cooldowns"),
    // Only when it is asked for.
    ("PersonaAdminView", "fingerprint"),
    // A problem answered before the request had an id.
    ("Problem", "request_id"),
    // When the verdict is about another address than the one asked for.
    ("RobotsView", "url"),
];

const SCHEMAS: &str = "#/components/schemas/";

/// Marks the members of the answers as required.
pub(crate) fn complete(openapi: &mut OpenApi) {
    // The test of the committed document would show a document that could
    // not be read as JSON.
    let Ok(document) = serde_json::to_value(&*openapi) else {
        return;
    };
    let only_answered = only_answered(&document);
    let Some(components) = &mut openapi.components else {
        return;
    };
    for (name, schema) in &mut components.schemas {
        if only_answered.contains(name) {
            require(name, schema);
        }
    }
}

/// The schemas that answers use and no request does.
fn only_answered(document: &Value) -> BTreeSet<String> {
    let (mut asked, mut answered) = (BTreeSet::new(), BTreeSet::new());
    let operations = document["paths"]
        .as_object()
        .into_iter()
        .flat_map(|paths| paths.values())
        .filter_map(Value::as_object)
        .flat_map(|item| item.values());
    for operation in operations {
        used(document, &operation["requestBody"], &mut asked);
        used(document, &operation["parameters"], &mut asked);
        used(document, &operation["responses"], &mut answered);
    }
    used(
        document,
        &document["components"]["responses"],
        &mut answered,
    );
    &answered - &asked
}

/// Adds every schema `part` of the document names, and those they name.
fn used(document: &Value, part: &Value, found: &mut BTreeSet<String>) {
    match part {
        Value::Object(members) => {
            for (name, member) in members {
                if name == "$ref"
                    && let Some(schema) = member.as_str().and_then(|to| to.strip_prefix(SCHEMAS))
                    && found.insert(schema.to_owned())
                {
                    used(document, &document["components"]["schemas"][schema], found);
                }
                used(document, member, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                used(document, item, found);
            }
        }
        _ => {}
    }
}

/// Marks the members of `schema`, and of the objects written out inside
/// it, as required. What it refers to is a schema of its own.
fn require(name: &str, schema: &mut RefOr<Schema>) {
    let RefOr::T(schema) = schema else {
        return;
    };
    match schema {
        Schema::Object(object) => require_members(name, object),
        Schema::Array(array) => {
            if let ArrayItems::RefOrSchema(items) = &mut array.items {
                require(name, items);
            }
        }
        Schema::OneOf(one) => one.items.iter_mut().for_each(|item| require(name, item)),
        Schema::AllOf(all) => all.items.iter_mut().for_each(|item| require(name, item)),
        Schema::AnyOf(any) => any.items.iter_mut().for_each(|item| require(name, item)),
        // The enum may grow; a kind this does not know stays as it is.
        _ => {}
    }
}

fn require_members(name: &str, object: &mut Object) {
    for (member, schema) in &mut object.properties {
        require(name, schema);
        if !SOMETIMES_ABSENT.contains(&(name, member.as_str())) && !object.required.contains(member)
        {
            object.required.push(member.clone());
        }
    }
    if let Some(AdditionalProperties::RefOr(schema)) = object.additional_properties.as_deref_mut() {
        require(name, schema);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::SOMETIMES_ABSENT;

    fn document() -> Value {
        serde_json::to_value(crate::openapi()).unwrap()
    }

    #[test]
    fn a_member_that_may_be_absent_is_one_of_the_document_and_not_required() {
        let document = document();
        for (name, member) in SOMETIMES_ABSENT {
            let schema = &document["components"]["schemas"][name];
            // A problem is its own members beside any others.
            let own = schema["allOf"]
                .as_array()
                .and_then(|parts| parts.iter().find(|part| part["properties"].is_object()))
                .unwrap_or(schema);
            assert!(own["properties"][member].is_object(), "{name}.{member}");
            let required = own["required"].as_array().unwrap();
            assert!(!required.iter().any(|one| one == member), "{name}.{member}");
        }
    }

    #[test]
    fn an_answer_names_its_nullable_members_and_a_request_stays_optional() {
        let document = document();
        let required = |schema: &str| {
            document["components"]["schemas"][schema]["required"]
                .as_array()
                .map_or_else(Vec::new, |names| {
                    names.iter().filter_map(Value::as_str).collect()
                })
        };
        for member in ["final_url", "persona", "xhr", "level"] {
            assert!(required("FetchResult").contains(&member), "{member}");
        }
        assert!(required("JobView").contains(&"paused"));
        // Counters with a default when they are read back.
        assert!(required("ReachedCounts").contains(&"typed"));

        assert_eq!(required("FetchRequest"), ["url", "level"]);
        assert_eq!(required("PersonaHints"), Vec::<&str>::new());
    }
}
