//! The per-app recipe document schema: `schemas/recipe.v1.schema.json`
//! specialized with one `invoke` step branch per invoke the registry
//! knows, so an editor (or any JSON Schema validator) can check an
//! invoke step's `args` before `recipe validate` runs.
//!
//! [`recipe_schema_for_registry`] is a pure transformation: the invoke
//! metadata comes from the registry the caller built — schema files
//! offline, the live host's table merged in when a target was named —
//! and the output is the base document schema with the generic `invoke`
//! branch replaced. What the generated schema cannot say stays with
//! `recipe validate`, exactly as for the base schema: unknown `needs`,
//! cycles, undeclared or unused params, and everything only the running
//! app knows. The placeholder alternative is also deliberately
//! approximate. JSON Schema patterns cannot model the recipe escaping
//! rules — `"$$id"` is the literal text `$id`, yet it contains the
//! shape of a placeholder — nor `$<step>.node` runtime references, so a
//! string the pattern matches is accepted even in the few cases
//! validation would later refuse it. A recursive generated probe mirrors
//! validation's nested-placeholder escape hatch at the same level of
//! approximation: a placeholder-shaped string anywhere inside an object or
//! array relaxes the embedded schema for that value. The schema is an
//! editor aid — one-directional soundness is the contract: what
//! `recipe validate` accepts, the generated schema accepts.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde_json::{Map, Value, json};

use crate::error::{RecipeError, RecipeErrorCode, err};
use crate::registry::Registry;
use crate::schema::{ArgSchema, ArgType, OpSchema, SchemaKind, compile_embedded_schema};

/// The crate's copy of `schemas/recipe.v1.schema.json`, embedded so the
/// published crate carries it. A byte-equality test keeps the two
/// synchronized; edit the workspace root file and copy it here.
const BASE_RECIPE_SCHEMA_JSON: &str = include_str!("../schemas/recipe.v1.schema.json");

/// Unanchored `$param` placeholder shape: `$name` or `${name}` anywhere
/// in the string. Deliberately simpler than the recipe's own scanner —
/// JSON Schema cannot model `$$` escaping or `$<step>.node` references,
/// and an editor aid accepts the approximation (see the module docs).
const PARAM_PLACEHOLDER_PATTERN: &str = r"\$([A-Za-z_][A-Za-z0-9_]*|\{[A-Za-z_][A-Za-z0-9_]*\})";

/// The generated `$defs` entry detecting a placeholder-shaped string at
/// any depth inside a value. Validation scans object and array arguments
/// recursively and skips an embedded schema while such a value is still
/// unbound; JSON Schema has no built-in deep-search keyword, so the probe
/// uses recursive negation: an array/object matches when it is not the
/// case that every contained value fails the probe. The string pattern is
/// deliberately the same approximation as the top-level placeholder rule —
/// it also matches `$step.node` text and escaped-looking text JSON Schema
/// cannot model exactly — so embedded validation is relaxed rather than
/// inventing false positives on runtime-dynamic values.
const CONTAINS_PARAM_PLACEHOLDER_DEF: &str = "gpuiAgentContainsParamPlaceholder";

/// The base recipe document schema (`schemas/recipe.v1.schema.json`) as
/// a JSON value: the generic shape every per-app schema starts from.
///
/// # Panics
///
/// Never in practice — the schema is embedded at compile time and a
/// test proves it parses and compiles — but the conversion uses
/// `expect` rather than a lossy fallback.
#[must_use]
pub fn base_recipe_schema() -> Value {
    serde_json::from_str(BASE_RECIPE_SCHEMA_JSON).expect("the embedded base recipe schema is JSON")
}

/// True when an embedded-schema argument can hold a nested placeholder:
/// object and array values obviously can, and `any` is unconstrained.
/// Scalar arguments only need the top-level string alternative.
fn uses_deep_placeholder_probe(spec: &ArgSchema) -> bool {
    spec.schema.is_some()
        && matches!(
            ArgType::parse(&spec.ty),
            Some(ArgType::Object | ArgType::Array | ArgType::Any)
        )
}

/// Specialize `base` (ordinarily [`base_recipe_schema`]) for the invokes
/// `registry` knows: the generic `invoke` step branch is replaced by one
/// branch per registered [`SchemaKind::Invoke`] schema, name-sorted.
/// Other rows (protocol ops, stable ids) produce no branches — the base
/// schema already covers the protocol, and ids are not invoke names.
///
/// Each branch keeps the generic branch's step shell (`id`, `needs`,
/// `screenshot`, `op`, closed additional properties) and specializes the
/// invoke itself:
///
/// - `name` is a `const`. A name no branch carries matches none, exactly
///   as `recipe validate` fails closed with `recipe_unknown_invoke`.
/// - `args` describes the invoke's argument object: properties from the
///   argument specs, `required` the union of the schema's `required` and
///   the specs marked required, closed additional properties when the
///   invoke lists its args (including `"args": {}`) and open when it
///   does not. A required name with no argument spec is declared untyped
///   so the closed object does not reject what validation accepts. When
///   the union is empty the schema also accepts `null` — validation
///   reads missing or null `args` as `{}` — and when it is not, the
///   branch requires the `args` key, because absent args can never hold
///   a required argument. An invoke that neither lists its args nor
///   requires any accepts any `args` value, exactly as validation does.
/// - every typed argument also admits a string holding a `$param`
///   placeholder, because `"id": "$id"` is valid before binding. The
///   exception is a `string` argument without an embedded schema, which
///   already admits every string.
/// - an object/array/`any` argument with an embedded schema also admits a
///   value containing a placeholder-shaped string at any depth, because
///   validation skips deep embedded validation until binding. A recursive
///   probe generated in `$defs` mirrors that rule.
/// - an embedded per-argument JSON Schema is reflected as it is, composed
///   with the top-level type in an `allOf` when both exist. Internal
///   `$ref` / `$dynamicRef` pointers would rebind to the recipe document
///   root, so an object schema that uses them keeps its `$id` when it
///   has one and gains a unique deterministic `urn:` `$id` when it does
///   not, preserving its resource semantics. Boolean schemas embed
///   unchanged.
///
/// The generated schema is compiled offline before it is returned; a
/// schema that does not compile is never handed back.
///
/// # Errors
///
/// [`RecipeErrorCode::InvalidSchema`] when `base` lacks
/// `$defs.step.oneOf` or the generic invoke branch, when that branch is
/// not the object shape the transformation builds on, or when the
/// generated schema does not compile — for example because two embedded
/// argument schemas declare the same `$id`, which one document cannot
/// carry twice.
pub fn recipe_schema_for_registry(base: &Value, registry: &Registry) -> Result<Value, RecipeError> {
    let invalid = |detail: &str| {
        err(
            RecipeErrorCode::InvalidSchema,
            format!("base recipe schema: {detail}"),
        )
    };
    let mut out = base.clone();
    let Some(one_of) = out
        .pointer_mut("/$defs/step/oneOf")
        .and_then(Value::as_array_mut)
    else {
        return Err(invalid("lacks $defs.step.oneOf"));
    };
    let generic_positions: Vec<usize> = one_of
        .iter()
        .enumerate()
        .filter_map(|(index, branch)| is_generic_invoke(branch).then_some(index))
        .collect();
    let [generic_index] = generic_positions.as_slice() else {
        return Err(err(
            RecipeErrorCode::InvalidSchema,
            format!(
                "base recipe schema: must have exactly one generic invoke step branch, found {}",
                generic_positions.len()
            ),
        ));
    };
    let generic_index = *generic_index;
    let generic = one_of[generic_index].clone();
    let mut branches = Vec::new();
    for schema in registry
        .iter()
        .filter(|schema| matches!(schema.kind, SchemaKind::Invoke))
    {
        branches.push(invoke_branch(&generic, schema)?);
    }
    one_of.splice(generic_index..=generic_index, branches);
    if registry.iter().any(|schema| {
        matches!(schema.kind, SchemaKind::Invoke)
            && schema
                .args
                .iter()
                .flatten()
                .any(|(_, spec)| uses_deep_placeholder_probe(spec))
    }) {
        let defs = out
            .pointer_mut("/$defs")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| invalid("lacks an object $defs"))?;
        let probe_ref = format!("#/$defs/{CONTAINS_PARAM_PLACEHOLDER_DEF}");
        defs.insert(
            CONTAINS_PARAM_PLACEHOLDER_DEF.into(),
            json!({
                "anyOf": [
                    {
                        "type": "string",
                        "pattern": PARAM_PLACEHOLDER_PATTERN,
                    },
                    {
                        "type": "array",
                        "not": {"items": {"not": {"$ref": probe_ref}}},
                    },
                    {
                        "type": "object",
                        "not": {"additionalProperties": {"not": {"$ref": probe_ref}}},
                    },
                ],
            }),
        );
    }
    if let Err(error) = compile_embedded_schema(&out) {
        return Err(err(
            RecipeErrorCode::InvalidSchema,
            format!("the generated recipe schema does not compile: {error}"),
        ));
    }
    Ok(out)
}

/// True for the base schema's open invoke branch: `op` is `invoke` and
/// `name` is any string, not yet pinned to one invoke.
fn is_generic_invoke(branch: &Value) -> bool {
    branch["properties"]["op"]["const"] == "invoke"
        && branch["properties"]["name"].get("const").is_none()
}

/// One `invoke` step branch: the generic branch's shell with `name`,
/// `args` and — when the invoke has required arguments — the `required`
/// list specialized for `schema`.
fn invoke_branch(generic: &Value, schema: &OpSchema) -> Result<Value, RecipeError> {
    let invalid = |detail: &str| {
        err(
            RecipeErrorCode::InvalidSchema,
            format!("base recipe schema: the generic invoke branch {detail}"),
        )
    };
    let mut branch = generic.clone();
    let object = branch
        .as_object_mut()
        .ok_or_else(|| invalid("is not an object"))?;
    object.insert("title".into(), json!(format!("invoke {}", schema.name)));
    object.insert(
        "description".into(),
        json!(format!("Invoke `{}`: {}", schema.name, schema.description)),
    );
    let properties = object
        .get_mut("properties")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| invalid("lacks properties"))?;
    properties.insert(
        "name".into(),
        json!({
            "const": schema.name,
            "description": format!("Invoke `{}`.", schema.name),
        }),
    );
    properties.insert("args".into(), args_value_schema(schema));
    if !required_args(schema).is_empty() {
        // Absent args read as `{}`, which can never hold a required
        // argument — so the key itself is required, matching validation.
        let required = object
            .get_mut("required")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| invalid("lacks its required list"))?;
        if !required.iter().any(|entry| entry.as_str() == Some("args")) {
            required.push(json!("args"));
        }
    }
    Ok(branch)
}

/// The union of the schema's `required` list and the argument specs
/// marked required — the same union [`crate::validate_recipe`] enforces.
fn required_args(schema: &OpSchema) -> BTreeSet<String> {
    schema.required_args().map(str::to_owned).collect()
}

/// The JSON Schema for one invoke branch's `args` value, mirroring what
/// [`crate::validate_recipe`] accepts: missing or null reads as `{}`,
/// a non-object passes only when the invoke neither lists its args nor
/// requires any, and a listed invoke is closed exactly as validation is.
fn args_value_schema(schema: &OpSchema) -> Value {
    let required = required_args(schema);
    let required_list: Vec<Value> = required.iter().map(|name| json!(name)).collect();
    let Some(listed) = &schema.args else {
        if required.is_empty() {
            // Args neither listed nor required: validation accepts every
            // value, object or not.
            return json!({});
        }
        // Unlisted but constrained: any object holding the required
        // names passes, their values untyped, the rest open.
        let properties: Map<String, Value> = required
            .iter()
            .map(|name| (name.clone(), json!({})))
            .collect();
        return json!({
            "type": "object",
            "properties": properties,
            "required": required_list,
        });
    };
    let mut properties = Map::new();
    for (name, spec) in listed {
        properties.insert(name.clone(), arg_value_schema(&schema.name, name, spec));
    }
    for name in &required {
        if !listed.contains_key(name) {
            // A legacy required name with no argument spec is declared,
            // untyped: validation accepts any value for it, and the
            // closed object must not reject it.
            properties.insert(name.clone(), json!({}));
        }
    }
    let mut object_schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    });
    if required_list.is_empty() {
        // No argument is required, so null reads as the empty object
        // exactly as validation treats it. (No keyword here constrains
        // null either way, so the type union is the exact spelling.)
        object_schema["type"] = json!(["object", "null"]);
    } else {
        object_schema["required"] = json!(required_list);
    }
    object_schema
}

/// The JSON Schema for one argument's value: its top-level type, its
/// embedded schema reflected, and — where a string would otherwise be
/// refused — the `$param` placeholder alternative validation grants.
fn arg_value_schema(op_name: &str, arg_name: &str, spec: &ArgSchema) -> Value {
    let type_schema: Option<Value> = match ArgType::parse(&spec.ty) {
        // `any` constrains nothing, so there is no type schema to compose.
        Some(ty) => ty.json_schema_type().map(|name| json!({"type": name})),
        // `OpSchema::validate` refuses unknown spellings before a schema
        // reaches the registry. Fail closed here too, exactly as
        // validation's type check does: nothing passes but a placeholder.
        None => Some(json!(false)),
    };
    let mut parts = Vec::new();
    if let Some(type_schema) = type_schema {
        parts.push(type_schema);
    }
    if let Some(embedded) = &spec.schema {
        parts.push(embed_resource(embedded, op_name, arg_name));
    }
    let composed = match parts.len() {
        // `any` without an embedded schema accepts everything already,
        // placeholder strings included.
        0 => return json!({}),
        1 => parts.pop().expect("one part"),
        _ => json!({ "allOf": parts }),
    };
    if spec.ty == "string" && spec.schema.is_none() {
        // Every string passes the type check, placeholders included.
        return composed;
    }
    let mut alternatives = vec![
        composed,
        json!({
            "type": "string",
            "pattern": PARAM_PLACEHOLDER_PATTERN,
            "description": "A string holding a $param placeholder, bound before validation.",
        }),
    ];
    if uses_deep_placeholder_probe(spec) {
        // Validation scans recursively: one unbound placeholder anywhere in
        // an object/array skips the embedded schema for the whole value,
        // while the outer top-level type still applies. Mirror that escape
        // hatch so the editor schema does not reject runtime-dynamic values
        // validation explicitly accepts before binding.
        let probe = json!({"$ref": format!("#/$defs/{CONTAINS_PARAM_PLACEHOLDER_DEF}")});
        let deep = match ArgType::parse(&spec.ty).and_then(ArgType::json_schema_type) {
            Some(name) => json!({"allOf": [{"type": name}, probe]}),
            None => probe,
        };
        alternatives.push(deep);
    }
    json!({ "anyOf": alternatives })
}

/// `schema` as embedded inside the generated document. Boolean schemas
/// embed unchanged. An object schema that uses `$ref` / `$dynamicRef`
/// anywhere inside keeps its resource semantics: its `#/...` pointers
/// are its own, not the recipe document root's, so it keeps an existing
/// `$id` and otherwise gains a unique deterministic one naming the
/// invoke argument it describes.
fn embed_resource(schema: &Value, op_name: &str, arg_name: &str) -> Value {
    let Value::Object(object) = schema else {
        return schema.clone();
    };
    let mut object = object.clone();
    if !object.contains_key("$id") && schema_uses_ref(schema) {
        object.insert(
            "$id".into(),
            json!(format!(
                "urn:gpui-agent:embedded:{}:{}",
                urn_encode(op_name),
                urn_encode(arg_name),
            )),
        );
    }
    Value::Object(object)
}

/// True when `$ref` or `$dynamicRef` appears anywhere inside `value`.
/// A key that is not a schema keyword at all (a property literally named
/// `$ref`) may over-count; the only cost is a harmless `$id`.
fn schema_uses_ref(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            map.contains_key("$ref")
                || map.contains_key("$dynamicRef")
                || map.values().any(schema_uses_ref)
        }
        Value::Array(items) => items.iter().any(schema_uses_ref),
        _ => false,
    }
}

/// Percent-encode `text` for a URN path segment, keeping the characters
/// invoke and argument names ordinarily use untouched. Deterministic and
/// injective, so two distinct names never share an `$id`.
fn urn_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'~') {
            out.push(char::from(byte));
        } else {
            write!(out, "%{byte:02X}").expect("writing to a string cannot fail");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::todo_registry;
    use std::collections::BTreeMap;

    #[test]
    fn base_schema_parses_and_compiles() {
        let base = base_recipe_schema();
        compile_embedded_schema(&base).expect("the embedded base schema compiles offline");
    }

    #[test]
    fn embedded_copy_matches_the_workspace_file_byte_for_byte() {
        // Outside the workspace the published crate does not carry the
        // root file; the embedded copy is the only one there is.
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        if !workspace.join("Cargo.toml").exists() {
            return;
        }
        let text = std::fs::read_to_string(workspace.join("schemas/recipe.v1.schema.json"))
            .expect("the workspace has schemas/recipe.v1.schema.json");
        assert_eq!(
            text, BASE_RECIPE_SCHEMA_JSON,
            "schemas/recipe.v1.schema.json and the embedded copy drifted; copy the root file into crates/gpui-agent-recipe/schemas/"
        );
    }

    #[test]
    fn missing_step_one_of_is_invalid_schema() {
        let err = recipe_schema_for_registry(&json!({}), &Registry::new()).unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidSchema);
        assert!(err.to_string().contains("$defs.step.oneOf"), "{err}");
    }

    #[test]
    fn missing_generic_invoke_branch_is_invalid_schema() {
        let err = recipe_schema_for_registry(
            &json!({"$defs": {"step": {"oneOf": []}}}),
            &Registry::new(),
        )
        .unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidSchema);
        assert!(err.to_string().contains("generic invoke"), "{err}");
    }

    #[test]
    fn empty_registry_drops_the_invoke_branch() {
        let generated = recipe_schema_for_registry(&base_recipe_schema(), &Registry::new())
            .expect("generation succeeds");
        let branches = generated["$defs"]["step"]["oneOf"]
            .as_array()
            .expect("oneOf");
        assert!(
            branches.iter().all(|branch| !is_generic_invoke(branch)),
            "the generic invoke branch must be replaced, even by nothing"
        );
        assert!(
            branches
                .iter()
                .all(|branch| branch["properties"]["op"]["const"] != "invoke"),
            "no invoke branch survives an invokeless registry"
        );
    }

    #[test]
    fn todo_registry_produces_one_branch_per_invoke_name_sorted() {
        let generated = recipe_schema_for_registry(&base_recipe_schema(), &todo_registry())
            .expect("generation succeeds");
        let branches = generated["$defs"]["step"]["oneOf"]
            .as_array()
            .expect("oneOf");
        let invoke_names: Vec<&str> = branches
            .iter()
            .filter(|branch| branch["properties"]["op"]["const"] == "invoke")
            .map(|branch| {
                branch["properties"]["name"]["const"]
                    .as_str()
                    .expect("name const")
            })
            .collect();
        assert_eq!(
            invoke_names,
            vec![
                "todo.add",
                "todo.delete",
                "todo.list",
                "todo.toggle",
                "todo.toggle_sidebar",
            ],
        );
        // Non-invoke rows (ids, protocol) grew no branches: the base
        // schema has 31 variants, one of which is replaced by five.
        assert_eq!(branches.len(), 31 - 1 + 5, "one branch per invoke");
    }

    #[test]
    fn todo_add_branch_shape() {
        let generated = recipe_schema_for_registry(&base_recipe_schema(), &todo_registry())
            .expect("generation succeeds");
        let branches = generated["$defs"]["step"]["oneOf"]
            .as_array()
            .expect("oneOf");
        let add = branches
            .iter()
            .find(|branch| branch["properties"]["name"]["const"] == "todo.add")
            .expect("todo.add branch");
        assert_eq!(add["title"], json!("invoke todo.add"));
        assert_eq!(
            add["required"].as_array().expect("required"),
            &vec![json!("id"), json!("op"), json!("name"), json!("args")],
            "required args make the args key itself required"
        );
        let args = &add["properties"]["args"];
        assert_eq!(args["type"], json!("object"));
        assert_eq!(args["additionalProperties"], json!(false));
        assert_eq!(args["required"], json!(["title"]));
        // `string` without an embedded schema needs no placeholder
        // alternative: every string already passes.
        assert_eq!(args["properties"]["title"], json!({"type": "string"}));
    }

    #[test]
    fn todo_list_branch_is_closed_with_no_args() {
        let generated = recipe_schema_for_registry(&base_recipe_schema(), &todo_registry())
            .expect("generation succeeds");
        let branches = generated["$defs"]["step"]["oneOf"]
            .as_array()
            .expect("oneOf");
        let list = branches
            .iter()
            .find(|branch| branch["properties"]["name"]["const"] == "todo.list")
            .expect("todo.list branch");
        // No required args: `args` itself stays optional.
        assert_eq!(
            list["required"].as_array().expect("required"),
            &vec![json!("id"), json!("op"), json!("name")],
        );
        let args = &list["properties"]["args"];
        // `"args": {}` is a closed empty object; null reads as `{}`.
        assert_eq!(args["type"], json!(["object", "null"]));
        assert_eq!(args["additionalProperties"], json!(false));
        assert!(args.get("required").is_none(), "empty required is omitted");
    }

    #[test]
    fn integer_arg_admits_a_placeholder_string() {
        let generated = recipe_schema_for_registry(&base_recipe_schema(), &todo_registry())
            .expect("generation succeeds");
        let branches = generated["$defs"]["step"]["oneOf"]
            .as_array()
            .expect("oneOf");
        let toggle = branches
            .iter()
            .find(|branch| branch["properties"]["name"]["const"] == "todo.toggle")
            .expect("todo.toggle branch");
        let id = &toggle["properties"]["args"]["properties"]["id"];
        let any_of = id["anyOf"].as_array().expect("integer arg has anyOf");
        assert_eq!(any_of[0], json!({"type": "integer"}));
        assert_eq!(any_of[1]["type"], json!("string"));
        assert_eq!(any_of[1]["pattern"], json!(PARAM_PLACEHOLDER_PATTERN));
    }

    #[test]
    fn internal_embedded_refs_keep_their_resource_root() {
        let mut registry = Registry::new();
        let mut row = OpSchema::new("x.save", SchemaKind::Invoke, "save");
        row.args = Some(BTreeMap::from([(
            "meta".into(),
            ArgSchema::new("object").with_schema(json!({
                "type": "object",
                "properties": {"owner": {"$ref": "#/$defs/owner"}},
                "$defs": {"owner": {"type": "string", "pattern": "^[a-z]+$"}},
                "required": ["owner"],
                "additionalProperties": false,
            })),
        )]));
        registry.insert(row).expect("fixture schema validates");
        let generated = recipe_schema_for_registry(&base_recipe_schema(), &registry)
            .expect("generation succeeds");
        let validator = compile_embedded_schema(&generated).expect("generated schema compiles");
        let recipe = |owner: Value| json!({"name":"r","steps":[{"id":"a","op":"invoke","name":"x.save","args":{"meta":{"owner":owner}}}]});
        assert!(validator.is_valid(&recipe(json!("me"))));
        assert!(!validator.is_valid(&recipe(json!("ME"))));
    }

    #[test]
    fn urn_encode_is_injective_and_untouched_for_ordinary_names() {
        assert_eq!(urn_encode("todo.add"), "todo.add");
        assert_eq!(urn_encode("title"), "title");
        assert_eq!(urn_encode("a b"), "a%20b");
        assert_ne!(urn_encode("a b"), urn_encode("a%20b"));
    }
}
