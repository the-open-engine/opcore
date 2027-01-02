//! Editor schema derived from the same typed defaults used by configuration resolution.

use serde_json::{Value, json};

use super::{Policy, settings::MAX_TARGET_PATHS};

pub fn schema() -> Value {
    let defaults = serde_json::to_value(Policy::default()).unwrap_or(Value::Null);
    let mut properties = serde_json::Map::new();
    properties.insert("$schema".into(), json!({"type":"string"}));
    properties.insert("schemaVersion".into(), json!({"const":1,"default":1}));
    for name in ["verify", "sense", "coverage"] {
        properties.insert(name.into(), scalar_section(&defaults[name]));
    }
    if let Some(sense) = properties.get_mut("sense") {
        sense["properties"]["cIncludePaths"] = path_list(false);
        sense["properties"]["maxReachableDependents"] = reachable_limit_schema();
        sense["properties"]["reachableDependentsOverrides"] = json!({
            "type":"array", "maxItems":MAX_TARGET_PATHS, "default":[],
            "items": {"type":"object","additionalProperties":false,
                "required":["path","maxReachableDependents"],
                "properties":{"path":path(),"maxReachableDependents":reachable_limit_schema()}}
        });
    }
    properties.insert("headroom".into(), headroom_section(&defaults["headroom"]));
    properties.insert("rules".into(), rule_section(&defaults["rules"]));
    let mut verify_override = scalar_section(&defaults["verify"]);
    remove_override_defaults(&mut verify_override);
    properties.insert(
        "targets".into(),
        object(json!({
            "exclude": path_list(false),
            "overrides": {
                "type": "array",
                "maxItems": MAX_TARGET_PATHS,
                "default": [],
                "items": object(json!({
                    "paths": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_TARGET_PATHS,
                        "uniqueItems": true,
                        "items": path()
                    },
                    "verify": verify_override
                }))
            }
        })),
    );
    let provider = object(json!({"roots":path_list(true)}));
    let providers =
        object(json!({"rust-native":provider,"node-native":provider,"python-native":provider}));
    properties.insert("providers".into(), providers);
    properties.insert(
        "native".into(),
        json!({"type":"array","uniqueItems":true,"maxItems":3,
        "default":[],"items":{"enum":["rust-native","node-native","python-native"]}}),
    );
    properties.insert("documentation".into(), object(json!({
        "bindings": {
            "type":"array", "maxItems":crate::documentation::MAX_DOCUMENTATION_BINDINGS,"default":[],
            "items": {"type":"object", "additionalProperties":false,
                "required":["source","document"], "properties":{"source":path(),"document":path(),
                    "prefix":{"type":"boolean","default":false,
                        "description":"Bind descendants at path-component boundaries; exact files win, then the longest prefix."}}}
        },
        "maxDocumentLines": {
            "type":"integer","minimum":0,"maximum":crate::limits::MAX_SOURCE_BYTES,"default":0
        },
        "maxRootInstructionLines": {
            "type":"integer","minimum":0,"maximum":crate::limits::MAX_SOURCE_BYTES,"default":0,
            "description":"Replaces maxDocumentLines for AGENTS.md and CLAUDE.md in the repository root."
        },
        "maxBindingsPerDocument": {
            "type":"integer","minimum":0,
            "maximum":crate::documentation::MAX_DOCUMENTATION_BINDINGS,"default":0
        }
    })));
    properties.insert("workflows".into(), workflows_schema(&properties));
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
        "title":"Opcore repository configuration", "type":"object",
        "additionalProperties":false,"required":["schemaVersion"],"properties":properties})
}

fn workflows_schema(properties: &serde_json::Map<String, Value>) -> Value {
    let mut workflow = object(
        properties
            .iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "verify"
                        | "headroom"
                        | "sense"
                        | "rules"
                        | "coverage"
                        | "targets"
                        | "providers"
                        | "native"
                )
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<serde_json::Map<_, _>>()
            .into(),
    );
    remove_override_defaults(&mut workflow);
    let mut post_edit = workflow.clone();
    post_edit["properties"]["enabled"] = json!({"type":"boolean","default":true});
    post_edit["properties"]["checks"] = json!({"type":"array", "uniqueItems":true,
        "maxItems":2, "items":{"enum":["verify","sense"]}, "default":["verify"]});
    let mut stop = post_edit.clone();
    stop["properties"]["checks"]["default"] = json!(["verify", "sense"]);
    post_edit["properties"]["matchReadCalls"] = json!({"type":"boolean","default":false});
    post_edit["properties"]["native"]["maxItems"] = json!(0);
    object(json!({"post-edit":post_edit,"stop":stop,"pre-commit":workflow,"ci":workflow}))
}

fn remove_override_defaults(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.remove("default");
            for field in fields.values_mut() {
                remove_override_defaults(field);
            }
        }
        Value::Array(values) => {
            for value in values {
                remove_override_defaults(value);
            }
        }
        _ => {}
    }
}

fn object(properties: Value) -> Value {
    let mut object = json!({"type":"object","additionalProperties":false});
    object["properties"] = properties;
    object
}

fn scalar_section(defaults: &Value) -> Value {
    let properties = defaults
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, default)| {
            let mut property = if default.is_boolean() {
                json!({"type":"boolean"})
            } else {
                json!({"type":"integer","minimum":0})
            };
            if let Some((minimum, maximum)) = numeric_bounds(name) {
                property["minimum"] = json!(minimum);
                property["maximum"] = json!(maximum);
            }
            property["default"] = default.clone();
            (name.clone(), property)
        })
        .collect::<serde_json::Map<_, _>>();
    object(properties.into())
}

fn numeric_bounds(name: &str) -> Option<(usize, usize)> {
    use crate::limits;
    const BOUNDS: &[(&str, usize, usize)] = &[
        ("maxFileLines", 0, limits::MAX_SOURCE_BYTES),
        ("maxFunctionLines", 0, limits::MAX_SOURCE_BYTES),
        ("maxCyclomaticComplexity", 0, limits::MAX_SOURCE_BYTES),
        ("maxLineBytes", 0, limits::MAX_LINE_BYTES),
        ("maxParameters", 0, limits::MAX_DEPENDENCY_FACTS_PER_FILE),
        ("maxNesting", 0, limits::MAX_STRUCTURAL_DEPTH),
        ("importantFanIn", 1, limits::MAX_FILES),
        ("importantMaxFileLines", 0, limits::MAX_SOURCE_BYTES),
        ("maxGrowingFileLines", 0, limits::MAX_SOURCE_BYTES),
        ("maxDirectoryFiles", 0, limits::MAX_FILES),
        ("importantMaxDependencyTargets", 0, limits::MAX_GRAPH_EDGES),
        ("maxReachableDependents", 0, limits::MAX_FILES),
        ("minimumIdenticalBytes", 1, limits::MAX_SOURCE_BYTES),
        ("maxDependencyTargets", 0, limits::MAX_GRAPH_EDGES),
        ("maxEdgeSelectors", 0, limits::MAX_INTERFACE_FACTS_PER_FILE),
        ("maxModuleExports", 0, limits::MAX_INTERFACE_FACTS_PER_FILE),
        ("maxShapeMembers", 0, limits::MAX_INTERFACE_FACTS_PER_FILE),
    ];
    BOUNDS
        .iter()
        .find(|(key, _, _)| *key == name)
        .map(|(_, min, max)| (*min, *max))
}

fn path() -> Value {
    json!({"type":"string","minLength":1,"maxLength":crate::path::MAX_REPOSITORY_PATH_BYTES,
        "description":"Literal repository-relative file or subtree path; no glob syntax or dot/parent components.",
        "pattern":"^(?![A-Za-z]:)(?!/)(?!.*\\\\)(?!.*(?:^|/)(?:\\.|\\.\\.)(?:/|$))(?!.*//)(?!.*\\u0000)[^/]+(?:/[^/]+)*$"})
}

fn path_list(root: bool) -> Value {
    let item = if root {
        json!({"anyOf":[{"const":"."},path()]})
    } else {
        path()
    };
    json!({"type":"array","uniqueItems":true,"maxItems":MAX_TARGET_PATHS,"items":item,
        "default":if root { json!(["."]) } else { json!([]) }})
}

fn rule_section(defaults: &Value) -> Value {
    object(super::RULE_CODES.iter().map(|code| {
        let mut fields = json!({
            "severity": {"enum":["off","warn","error"], "default":defaults[code]["severity"]},
            "exclude": path_list(false)
        });
        if code.starts_with("sense.duplication.") {
            fields["excludeTests"] = json!({"type":"boolean", "default":defaults[code]["excludeTests"]});
            fields["testPatterns"] = json!({"type":"array", "default":[], "maxItems":MAX_TARGET_PATHS,
                "uniqueItems":true, "items":{"type":"string", "minLength":1,"maxLength":256,
                "pattern": "^(?!.*[\\\\\\[\\]{}:\\u0000])(?!.*(?:^|/)(?:\\.|\\.\\.)(?:/|$))(?!.*//)(?!/)(?!.*(?:^|/)(?!\\*\\*(?:/|$))[^/]*\\*\\*)[^/]+(?:/[^/]+)*$"}});
        }
        else {
            fields["excludeTests"] = json!({"const":false,"default":false});
            fields["testPatterns"] = json!({"const":[],"default":[]});
        }
        ((*code).into(), object(fields))
    }).collect::<serde_json::Map<_, _>>().into())
}

fn reachable_limit_schema() -> Value {
    json!({"default":0,"oneOf":[
        {"type":"integer","minimum":0,"maximum":crate::limits::MAX_FILES},
        {"type":"object","additionalProperties":false,"properties":{
            "percent":{"type":"integer","minimum":1,"maximum":100,"default":super::blast_radius::DEFAULT_PERCENT},
            "minimum":{"type":"integer","minimum":1,"maximum":crate::limits::MAX_FILES,"default":super::blast_radius::DEFAULT_MINIMUM},
            "maximum":{"type":"integer","minimum":1,"maximum":crate::limits::MAX_FILES,"default":crate::limits::MAX_FILES}
        }}
    ]})
}

fn headroom_section(defaults: &Value) -> Value {
    object(json!({
        "enabled":{"type":"boolean","default":defaults["enabled"]},
        "thresholdPercent":{"type":"integer","minimum":1,"maximum":100,"default":defaults["thresholdPercent"]},
        "metrics":{"type":"array","uniqueItems":true,"maxItems":3,
            "default":defaults["metrics"],
            "items":{"enum":["fileLines","dependencyTargets","moduleExports"]}}
    }))
}
