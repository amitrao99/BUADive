//! JSON schema of a [`Plan`](deskhand_core::types::Plan), written by hand. A test
//! keeps it in step with the Rust types.

use deskhand_core::types::{MAX_ACTIONS_PER_PLAN, MAX_TEXT_CHARS, MAX_WAIT_MS};
use serde_json::{Map, Value, json};

/// One `Action` variant as a closed object.
fn action(tag: &str, fields: &[(&str, Value)]) -> Value {
    let mut properties = Map::new();
    properties.insert("type".into(), json!({ "type": "string", "enum": [tag] }));
    let mut required = vec!["type"];
    for (name, schema) in fields {
        properties.insert((*name).into(), schema.clone());
        required.push(name);
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn string(max: usize) -> Value {
    json!({ "type": "string", "maxLength": max })
}

pub(crate) fn plan_schema() -> Value {
    let element = || ("element", string(32));
    let verb = json!({ "type": "string", "enum": ["press", "show_menu", "increase", "decrease"] });
    let actions = [
        action("control", &[element(), ("verb", verb)]),
        action("set_text", &[element(), ("text", string(MAX_TEXT_CHARS))]),
        action("launch", &[("app", string(64))]),
        action("open_url", &[("url", string(2048))]),
        action(
            "wait",
            &[(
                "ms",
                json!({ "type": "integer", "minimum": 0, "maximum": MAX_WAIT_MS }),
            )],
        ),
        action("ask", &[("question", string(1000))]),
        action("done", &[("summary", string(2000))]),
    ];
    json!({
        "type": "object",
        "properties": {
            "note": string(300),
            "actions": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_ACTIONS_PER_PLAN,
                "items": { "anyOf": actions },
            },
        },
        "required": ["note", "actions"],
        "additionalProperties": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::types::{Action, Plan, Verb};
    use std::collections::BTreeSet;

    const VARIANTS: usize = 7;
    const VERBS: usize = 4;

    /// Exhaustive on purpose: a new variant does not compile until it is added.
    fn variant(action: &Action) -> usize {
        match action {
            Action::Control { .. } => 0,
            Action::SetText { .. } => 1,
            Action::Launch { .. } => 2,
            Action::OpenUrl { .. } => 3,
            Action::Wait { .. } => 4,
            Action::Ask { .. } => 5,
            Action::Done { .. } => 6,
        }
    }

    fn verb_index(verb: Verb) -> usize {
        match verb {
            Verb::Press => 0,
            Verb::ShowMenu => 1,
            Verb::Increase => 2,
            Verb::Decrease => 3,
        }
    }

    fn samples() -> Vec<Action> {
        let s = || "x".to_owned();
        vec![
            Action::Control {
                element: s(),
                verb: Verb::Press,
            },
            Action::SetText {
                element: s(),
                text: s(),
            },
            Action::Launch { app: s() },
            Action::OpenUrl { url: s() },
            Action::Wait { ms: 1 },
            Action::Ask { question: s() },
            Action::Done { summary: s() },
        ]
    }

    fn keys(value: &Value) -> BTreeSet<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn strings(value: &Value) -> BTreeSet<&str> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect()
    }

    fn branches(schema: &Value) -> &Vec<Value> {
        schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap()
    }

    fn json_type(value: &Value) -> &'static str {
        match value {
            Value::String(_) => "string",
            Value::Number(n) if n.is_u64() => "integer",
            _ => "unexpected",
        }
    }

    #[test]
    fn every_variant_has_a_matching_closed_branch() {
        let schema = plan_schema();
        let samples = samples();
        let covered: BTreeSet<usize> = samples.iter().map(variant).collect();
        assert_eq!(covered, (0..VARIANTS).collect());
        assert_eq!(branches(&schema).len(), VARIANTS);
        for sample in &samples {
            let wire = serde_json::to_value(sample).unwrap();
            let branch = branches(&schema)
                .iter()
                .find(|b| b["properties"]["type"]["enum"][0] == wire["type"])
                .unwrap_or_else(|| panic!("no branch for {wire}"));
            assert_eq!(branch["additionalProperties"], false);
            assert_eq!(branch["type"], "object");
            assert_eq!(keys(&branch["properties"]), keys(&wire));
            assert_eq!(strings(&branch["required"]), keys(&wire));
            for (name, value) in wire.as_object().unwrap() {
                assert_eq!(branch["properties"][name]["type"], json_type(value));
            }
        }
    }

    /// The other direction: whatever the schema allows, the types accept.
    #[test]
    fn instances_of_each_branch_deserialise() {
        for branch in branches(&plan_schema()) {
            let properties = branch["properties"].as_object().unwrap();
            let choices = |p: &Value| p["enum"].as_array().cloned();
            let count = properties
                .values()
                .filter_map(|p| choices(p).map(|c| c.len()))
                .max()
                .unwrap_or(1);
            for pick in 0..count {
                let instance: Map<String, Value> = properties
                    .iter()
                    .map(|(name, p)| {
                        let value = match choices(p) {
                            Some(c) => c[pick.min(c.len() - 1)].clone(),
                            None if p["type"] == "integer" => p["maximum"].clone(),
                            None => json!("x"),
                        };
                        (name.clone(), value)
                    })
                    .collect();
                serde_json::from_value::<Action>(Value::Object(instance)).unwrap();
            }
        }
    }

    #[test]
    fn verbs_and_limits_match() {
        let schema = plan_schema();
        let all = [Verb::Press, Verb::ShowMenu, Verb::Increase, Verb::Decrease];
        assert_eq!(
            all.map(verb_index).into_iter().collect::<BTreeSet<_>>(),
            (0..VERBS).collect()
        );
        let wire: BTreeSet<String> = all
            .iter()
            .map(|v| {
                serde_json::to_value(v)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let listed = &branches(&schema)[0]["properties"]["verb"]["enum"];
        assert_eq!(
            strings(listed),
            wire.iter().map(String::as_str).collect::<BTreeSet<_>>()
        );
        let actions = &schema["properties"]["actions"];
        assert_eq!(actions["minItems"], 1);
        assert_eq!(actions["maxItems"], MAX_ACTIONS_PER_PLAN);
    }

    #[test]
    fn the_plan_object_matches() {
        let schema = plan_schema();
        let plan = Plan {
            note: "n".into(),
            actions: samples(),
        };
        let wire = serde_json::to_value(&plan).unwrap();
        assert_eq!(keys(&schema["properties"]), keys(&wire));
        assert_eq!(strings(&schema["required"]), keys(&wire));
        assert_eq!(schema["additionalProperties"], false);
    }
}
