//! Validation of recipes after `$param` binding.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_agent_recipe::{
    Recipe, RecipeError, RecipeErrorCode, Registry, compile_plan, load_schema_file,
    protocol_registry, todo_registry, validate_recipe,
};
use serde_json::{Value, json};

fn set(values: &[(&str, &str)]) -> BTreeMap<String, String> {
    values
        .iter()
        .map(|(key, value)| ((*key).into(), (*value).into()))
        .collect()
}

static TEMP_SCHEMA_INDEX: AtomicU64 = AtomicU64::new(0);

fn temp_schema_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "gpui-agent-bound-schema-{}-{}.json",
        std::process::id(),
        TEMP_SCHEMA_INDEX.fetch_add(1, Ordering::Relaxed)
    ))
}

fn load_schema_text(text: &str) -> Result<Registry, RecipeError> {
    let path = temp_schema_path();
    std::fs::write(&path, text).expect("write schema fixture");
    let loaded = load_schema_file(&path);
    let _ = std::fs::remove_file(&path);
    loaded
}

fn registry_with_schema(schema: &Value) -> Registry {
    let mut registry = protocol_registry();
    let loaded = load_schema_text(&schema.to_string()).expect("schema fixture loads");
    registry
        .merge(loaded)
        .expect("fixture name does not collide");
    registry
}

fn recipe_to_x_save(args: &Value) -> Recipe {
    Recipe::from_json(
        &json!({
            "name": "save",
            "steps": [{"id": "save", "op": "invoke", "name": "x.save", "args": args}],
        })
        .to_string(),
    )
    .expect("recipe fixture parses")
}

/// The issue #116 shape: `rows`, `meta`, `tags`, and the optional
/// misspelled `weird` arg. Pass `"any"` for the corrected deep-validation
/// fixture and `"strng"` for the exact typo that must now fail at load.
fn x_save_schema(weird_type: &str) -> Value {
    json!({
        "schemas": [{
            "name": "x.save",
            "kind": "invoke",
            "description": "Save rows.",
            "args": {
                "rows": {
                    "type": "array",
                    "schema": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {"id": {"type": "integer"}},
                            "required": ["id"],
                            "additionalProperties": false,
                        },
                    },
                },
                "meta": {
                    "type": "object",
                    "schema": {
                        "type": "object",
                        "properties": {"owner": {"type": "string"}},
                        "required": ["owner"],
                        "additionalProperties": false,
                    },
                },
                "tags": {
                    "type": "array",
                    "schema": {"type": "array", "items": {"type": "string"}},
                },
                "weird": {"type": weird_type},
            },
        }],
    })
}

#[test]
fn escaped_dollar_and_dollar_in_bound_values_survive_validation() {
    let recipe = Recipe::from_json(
        r#"{"name":"bound","params":["pw"],"steps":[
            {"id":"literal","op":"type","target":"$$literal","text":"x"},
            {"id":"value","op":"type","target":"field","text":"$pw","needs":["literal"]}
        ]}"#,
    )
    .unwrap();
    compile_plan(&recipe, &set(&[("pw", "a$bc")]), &todo_registry()).expect("bound plan");
}

#[test]
fn undeclared_placeholders_are_still_refused_before_binding() {
    let recipe = Recipe::from_json(
        r#"{"name":"bad","steps":[{"id":"a","op":"type","target":"field","text":"$x"}]}"#,
    )
    .unwrap();
    let err = compile_plan(&recipe, &BTreeMap::new(), &todo_registry()).unwrap_err();
    assert!(err.to_string().contains("$x"), "{err}");
}

#[test]
fn scroll_until_numeric_param_is_not_seen_as_zero_delta() {
    let recipe = Recipe::from_json(
        r#"{"name":"scroll","params":["d"],"steps":[{"id":"s","op":"scroll_until","target":"list","until":"row","dy":"$d","max_steps":2}]}"#,
    )
    .unwrap();
    let plan = compile_plan(&recipe, &set(&[("d", "120")]), &todo_registry()).expect("bound plan");
    let gpui_agent::protocol::Op::Scroll { dy, .. } = plan.steps[0].op else {
        panic!("not scroll");
    };
    assert_eq!(dy, 120.0);
    let err = compile_plan(&recipe, &set(&[("d", "0")]), &todo_registry()).unwrap_err();
    assert!(err.to_string().contains("non-zero"), "{err}");
}

#[test]
fn issue_116_rows_meta_tags_example_deep_validates_after_the_type_typo_is_fixed() {
    let registry = registry_with_schema(&x_save_schema("any"));

    // The issue's first row: correct nested object/array contents pass.
    let good = recipe_to_x_save(&json!({
        "rows": [{"id": 1}],
        "meta": {"owner": "me"},
        "tags": ["a"],
    }));
    validate_recipe(&good, &registry).expect("valid nested contents pass");

    // The second row keeps the long-standing top-level type error.
    let wrong_type = recipe_to_x_save(&json!({"rows": "not-an-array"}));
    let err = validate_recipe(&wrong_type, &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("must be array"), "{err}");

    // The third row is the one that used to pass. Correcting only the
    // `strng` typo to `any` makes each embedded schema reject its own bad
    // nested contents. Keep the cases separate: validation stops at the
    // first bad arg, so one combined value cannot pin them all.
    for (args, arg) in [
        (
            json!({"rows": [1, "x", null, {"id": "not-an-int"}]}),
            "rows",
        ),
        (json!({"meta": {"owner": [1, 2]}}), "meta"),
        (json!({"tags": [1, 2, 3]}), "tags"),
    ] {
        let deep_bad = recipe_to_x_save(&args);
        let err = validate_recipe(&deep_bad, &registry).unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
        let text = err.to_string();
        assert!(text.contains("fails its JSON Schema"), "{text}");
        assert!(text.contains(arg), "{text}");
    }

    // The optional misspelled arg, corrected to `any`, still accepts a
    // value: `any` is shallow metadata with no embedded schema here.
    validate_recipe(&recipe_to_x_save(&json!({"weird": 5})), &registry).unwrap();
}

#[test]
fn issue_116_exact_strng_type_is_now_a_schema_load_error() {
    let err = load_schema_text(&x_save_schema("strng").to_string()).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{err}");
    let text = err.to_string();
    assert!(text.contains("unknown type `strng`"), "{text}");
    assert!(text.contains("weird"), "{text}");
}

#[test]
fn unknown_keys_in_an_argument_spec_are_schema_load_errors() {
    for (arg, key) in [("rows", "items"), ("meta", "properties"), ("tags", "bogus")] {
        let mut schema = x_save_schema("any");
        schema
            .pointer_mut(&format!("/schemas/0/args/{arg}"))
            .and_then(Value::as_object_mut)
            .expect("arg fixture is an object")
            .insert(key.to_string(), json!({}));
        let err = load_schema_text(&schema.to_string()).unwrap_err();
        assert_eq!(
            err.code,
            RecipeErrorCode::InvalidSchema,
            "{arg}.{key}: {err}"
        );
        let text = err.to_string();
        assert!(text.contains("unknown field"), "{text}");
        assert!(text.contains(key), "{text}");
    }
}

#[test]
fn embedded_schemas_that_do_not_compile_are_schema_load_errors() {
    for embedded in [json!("not a schema"), json!({"type": "strng"})] {
        let mut schema = x_save_schema("any");
        *schema
            .pointer_mut("/schemas/0/args/rows/schema")
            .expect("rows schema fixture") = embedded;
        let err = load_schema_text(&schema.to_string()).unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{err}");
        assert!(
            err.to_string().contains("invalid embedded JSON Schema"),
            "{err}"
        );
    }
}

#[test]
fn boolean_embedded_schemas_validate_values() {
    let schema = json!({
        "schemas": [{
            "name": "x.save",
            "kind": "invoke",
            "description": "Boolean schema fixture.",
            "args": {
                "anything": {"type": "any", "schema": true},
                "nothing": {"type": "any", "schema": false},
            },
        }],
    });
    let registry = registry_with_schema(&schema);
    validate_recipe(&recipe_to_x_save(&json!({"anything": null})), &registry)
        .expect("`true` accepts every value, including null for type any");
    let err = validate_recipe(&recipe_to_x_save(&json!({"nothing": null})), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");
}

fn object_param_schema(owner_schema: &Value) -> Value {
    json!({
        "schemas": [{
            "name": "x.save",
            "kind": "invoke",
            "description": "Object placeholder fixture.",
            "args": {
                "meta": {
                    "type": "object",
                    "schema": {
                        "type": "object",
                        "properties": {"owner": owner_schema, "note": {"type": "string"}},
                        "required": ["owner"],
                        "additionalProperties": false,
                    },
                },
            },
        }],
    })
}

fn recipe_with_owner_param(args: &Value) -> Recipe {
    Recipe::from_json(
        &json!({
            "name": "save",
            "params": ["owner"],
            "steps": [{"id": "save", "op": "invoke", "name": "x.save", "args": args}],
        })
        .to_string(),
    )
    .expect("recipe fixture parses")
}

#[test]
fn nested_placeholders_skip_deep_validation_before_binding_and_validate_after_it() {
    let registry = registry_with_schema(&object_param_schema(&json!({
        "type": "string",
        "pattern": "^[0-9]+$",
    })));
    let recipe = recipe_with_owner_param(&json!({"meta": {"owner": "$owner"}}));

    // Unbound, the nested string is still a placeholder: the outer object
    // type is checked, but the embedded schema cannot meaningfully run yet.
    validate_recipe(&recipe, &registry).expect("deep validation waits for binding");
    compile_plan(&recipe, &set(&[("owner", "123")]), &registry)
        .expect("a matching bound value passes");
    let err = compile_plan(&recipe, &set(&[("owner", "abc")]), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");

    // The skip is deliberately for the whole value that contains the
    // placeholder: even a sibling that is already invalid is reported only
    // once binding makes the whole value concrete.
    let recipe = recipe_with_owner_param(&json!({
        "meta": {"owner": "$owner", "extra": 42},
    }));
    validate_recipe(&recipe, &registry)
        .expect("a nested placeholder skips deep validation of its whole value");
    let err = compile_plan(&recipe, &set(&[("owner", "123")]), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");
}

fn rows_param_schema(id_schema: &Value) -> Value {
    json!({
        "schemas": [{
            "name": "x.save",
            "kind": "invoke",
            "description": "Rows placeholder fixture.",
            "args": {
                "rows": {
                    "type": "array",
                    "schema": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {"id": id_schema},
                            "required": ["id"],
                            "additionalProperties": false,
                        },
                    },
                },
            },
        }],
    })
}

fn recipe_with_row_id_param() -> Recipe {
    Recipe::from_json(
        &json!({
            "name": "save",
            "params": ["row_id"],
            "steps": [{
                "id": "save",
                "op": "invoke",
                "name": "x.save",
                "args": {"rows": [{"id": "$row_id"}]},
            }],
        })
        .to_string(),
    )
    .expect("recipe fixture parses")
}

#[test]
fn nested_placeholders_remain_strings_after_binding_no_deep_coercion() {
    let recipe = recipe_with_row_id_param();

    // When the embedded schema expects a string, binding succeeds — and
    // the plan proves the nested value is still the string "1", never the
    // number 1. Deep coercion is deliberately not speculative.
    let stringy = registry_with_schema(&rows_param_schema(&json!({
        "type": "string",
        "pattern": "^[0-9]+$",
    })));
    validate_recipe(&recipe, &stringy).expect("unbound nested placeholder skips deep validation");
    let plan = compile_plan(&recipe, &set(&[("row_id", "1")]), &stringy)
        .expect("string schema accepts the substituted text");
    let gpui_agent::protocol::Op::Invoke { args, .. } = &plan.steps[0].op else {
        panic!("invoke fixture");
    };
    assert_eq!(args["rows"][0]["id"], json!("1"));

    // The same binding is not coerced to an integer just because the
    // embedded schema asks for one. Authors must account for placeholder
    // text in nested positions.
    let integer = registry_with_schema(&rows_param_schema(&json!({"type": "integer"})));
    validate_recipe(&recipe, &integer).expect("unbound deep validation still skips");
    let err = compile_plan(&recipe, &set(&[("row_id", "1")]), &integer).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");
}

#[test]
fn top_level_placeholder_coercion_still_runs_before_embedded_validation() {
    let schema = json!({
        "schemas": [{
            "name": "x.save",
            "kind": "invoke",
            "description": "Integer placeholder fixture.",
            "args": {
                "id": {
                    "type": "integer",
                    "schema": {"type": "integer", "minimum": 2},
                },
            },
        }],
    });
    let registry = registry_with_schema(&schema);
    let recipe = Recipe::from_json(
        &json!({
            "name": "save",
            "params": ["id"],
            "steps": [{
                "id": "save",
                "op": "invoke",
                "name": "x.save",
                "args": {"id": "$id"},
            }],
        })
        .to_string(),
    )
    .expect("recipe fixture parses");

    validate_recipe(&recipe, &registry).expect("top-level placeholders wait as before");
    let plan = compile_plan(&recipe, &set(&[("id", "3")]), &registry)
        .expect("coerced integer satisfies the embedded schema");
    let gpui_agent::protocol::Op::Invoke { args, .. } = &plan.steps[0].op else {
        panic!("invoke fixture");
    };
    assert_eq!(args["id"], json!(3));

    let err = compile_plan(&recipe, &set(&[("id", "1")]), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");
    let err = compile_plan(&recipe, &set(&[("id", "x")]), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidParamValue, "{err}");
}

#[test]
fn optional_absent_nested_placeholders_are_still_omitted_at_depth() {
    let registry = registry_with_schema(&object_param_schema(&json!({"type": "string"})));
    let recipe = Recipe::from_json(
        &json!({
            "name": "save",
            "params": [{"name": "note", "required": false}],
            "steps": [{
                "id": "save",
                "op": "invoke",
                "name": "x.save",
                "args": {"meta": {"owner": "me", "note": "$note"}},
            }],
        })
        .to_string(),
    )
    .expect("recipe fixture parses");

    validate_recipe(&recipe, &registry).expect("unbound nested optional placeholder waits");
    let plan = compile_plan(&recipe, &BTreeMap::new(), &registry)
        .expect("the absent optional entry is omitted before schema validation");
    let gpui_agent::protocol::Op::Invoke { args, .. } = &plan.steps[0].op else {
        panic!("invoke fixture");
    };
    assert_eq!(args["meta"], json!({"owner": "me"}));

    let plan = compile_plan(&recipe, &set(&[("note", "x")]), &registry)
        .expect("a supplied optional value passes its schema");
    let gpui_agent::protocol::Op::Invoke { args, .. } = &plan.steps[0].op else {
        panic!("invoke fixture");
    };
    assert_eq!(args["meta"], json!({"owner": "me", "note": "x"}));
}

#[test]
fn external_refs_are_schema_load_errors_http_and_file() {
    // The build is explicitly offline: no `$ref` becomes a network or
    // file read at compile time, however feature unification resolves
    // jsonschema's resolve-http/resolve-file features.
    for reference in [
        "https://example.com/schema.json",
        "http://example.com/schema.json",
        "file:///etc/passwd",
    ] {
        let mut schema = x_save_schema("any");
        *schema
            .pointer_mut("/schemas/0/args/rows/schema")
            .expect("rows schema fixture") = json!({"$ref": reference});
        let err = load_schema_text(&schema.to_string()).unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{reference}");
        assert!(
            err.to_string().contains("invalid embedded JSON Schema"),
            "{reference}: {err}"
        );
    }
    // Internal references still compile and validate.
    let mut schema = x_save_schema("any");
    *schema
        .pointer_mut("/schemas/0/args/rows/schema")
        .expect("rows schema fixture") = json!({
        "$defs": {"row": {"type": "object", "required": ["id"]}},
        "type": "array",
        "items": {"$ref": "#/$defs/row"},
    });
    let registry = registry_with_schema(&schema);
    validate_recipe(&recipe_to_x_save(&json!({"rows": [{"id": 1}]})), &registry)
        .expect("internal refs validate");
    let err = validate_recipe(&recipe_to_x_save(&json!({"rows": [{}]})), &registry).unwrap_err();
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");
}

#[test]
fn hostile_patterns_are_backtrack_bounded_end_to_end() {
    // `(a|aa)+\1` cannot delegate its backreference to the linear-time
    // engine: on a non-matching tail the match explores every a/aa
    // partition — exponential in the input length. The bounded compile
    // turns that into a fast validation error; unbounded, this input is
    // minutes of backtracking. The test completing at all is the
    // boundedness proof.
    let mut schema = x_save_schema("any");
    *schema
        .pointer_mut("/schemas/0/args/tags/schema")
        .expect("tags schema fixture") = json!({
        "type": "array",
        "items": {"type": "string", "pattern": r"^(a|aa)+\1$"},
    });
    let registry = registry_with_schema(&schema);
    let hostile = recipe_to_x_save(&json!({
        "tags": [format!("{}b", "a".repeat(35))],
    }));
    let err = validate_recipe(&hostile, &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    let text = err.to_string();
    assert!(text.contains("fails its JSON Schema"), "{text}");
    assert!(text.contains("backtrack"), "{text}");

    // A matching input still passes: the bound cuts off pathological
    // exploration, not ordinary matches.
    validate_recipe(&recipe_to_x_save(&json!({"tags": ["aa"]})), &registry)
        .expect("a matching input validates");
}

#[test]
fn explicit_null_embedded_schema_is_a_file_load_error() {
    let mut schema = x_save_schema("any");
    *schema
        .pointer_mut("/schemas/0/args/rows/schema")
        .expect("rows schema fixture") = Value::Null;
    let err = load_schema_text(&schema.to_string()).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{err}");
    assert!(err.to_string().contains("not null"), "{err}");

    // Absent stays absent: the same file without the key loads and the
    // arg carries no schema.
    let mut schema = x_save_schema("any");
    schema
        .pointer_mut("/schemas/0/args/rows")
        .and_then(Value::as_object_mut)
        .expect("rows arg fixture")
        .remove("schema");
    let registry = registry_with_schema(&schema);
    let row = registry.get("x.save").expect("x.save");
    assert_eq!(
        row.args.as_ref().expect("args")["rows"].schema,
        None,
        "absent schema remains None"
    );
}

/// The node-reference fixture: `find` is a `scroll_until` step, `save`
/// consumes its result node inside invoke args. The embedded patterns
/// reject both the unmarked `$find.node` text and the marked form, so
/// anything but a deep-validation skip fails.
fn node_ref_schema() -> Value {
    json!({
        "schemas": [{
            "name": "x.save",
            "kind": "invoke",
            "description": "Node ref fixture.",
            "args": {
                "meta": {
                    "type": "object",
                    "schema": {
                        "type": "object",
                        "properties": {"node": {"type": "string", "pattern": "^[a-z0-9-]+$"}},
                        "required": ["node"],
                        "additionalProperties": false,
                    },
                },
                "tags": {
                    "type": "array",
                    "schema": {"type": "array", "items": {"type": "string", "pattern": "^[a-z0-9-]+$"}},
                },
            },
        }],
    })
}

fn node_ref_recipe(args: &Value) -> Recipe {
    Recipe::from_json(
        &json!({
            "name": "save",
            "steps": [
                {"id": "find", "op": "scroll_until", "target": "list", "until": "row", "dy": 100},
                {"id": "save", "op": "invoke", "name": "x.save", "args": args},
            ],
        })
        .to_string(),
    )
    .expect("recipe fixture parses")
}

#[test]
fn step_node_refs_skip_deep_validation_before_and_after_binding() {
    let registry = registry_with_schema(&node_ref_schema());

    for args in [
        json!({"meta": {"node": "$find.node"}}),
        json!({"meta": {"node": "${find}.node"}}),
        json!({"meta": {"node": "prefix $find.node suffix"}}),
        json!({"tags": ["a", "$find.node"]}),
    ] {
        let recipe = node_ref_recipe(&args);
        validate_recipe(&recipe, &registry)
            .unwrap_or_else(|err| panic!("{args} must skip deep validation before binding: {err}"));
        compile_plan(&recipe, &BTreeMap::new(), &registry).unwrap_or_else(|err| {
            panic!("{args} must skip deep validation of the marked form after binding: {err}")
        });
    }

    // Without a reference the same shapes are still deep-validated.
    let bad = node_ref_recipe(&json!({"meta": {"node": "HAS CAPS"}}));
    let err = validate_recipe(&bad, &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");
}

#[test]
fn escaped_step_node_text_is_literal_and_validated_after_escape_collapses() {
    // The embedded schema accepts exactly the source spelling `$$find.node`
    // but not the one-dollar text substitution produces. This makes the
    // bound pass prove it is validating the post-escape literal rather than
    // skipping it as a runtime node reference.
    let mut schema = node_ref_schema();
    schema["schemas"][0]["args"]["meta"]["schema"]["properties"]["node"]["pattern"] =
        json!(r"^\$\$find\.node$");
    let registry = registry_with_schema(&schema);
    let recipe = node_ref_recipe(&json!({"meta": {"node": "$$find.node"}}));

    validate_recipe(&recipe, &registry)
        .expect("the escaped source spelling satisfies the schema before binding");
    let err = compile_plan(&recipe, &BTreeMap::new(), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(
        err.to_string().contains("fails its JSON Schema"),
        "the collapsed literal must be validated, not mistaken for a runtime reference: {err}"
    );
}

#[test]
fn param_text_that_looks_like_a_step_node_ref_is_literal_after_binding() {
    let registry = registry_with_schema(&node_ref_schema());

    // A `--set` value is user data. It is inserted after the reference
    // marker decision, so it is never runtime-substituted even when it is
    // spelled exactly like `$find.node`; the embedded schema must see it.
    let recipe = Recipe::from_json(
        &json!({
            "name": "save",
            "params": ["nodeval"],
            "steps": [{
                "id": "save", "op": "invoke", "name": "x.save",
                "args": {"meta": {"node": "$nodeval"}},
            }],
        })
        .to_string(),
    )
    .expect("recipe fixture parses");
    validate_recipe(&recipe, &registry).expect("the unbound param defers deep validation");
    let err = compile_plan(&recipe, &set(&[("nodeval", "$find.node")]), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");

    // A param default is the same user data path: no marker means no
    // runtime substitution, so the literal default is validated too.
    let recipe = Recipe::from_json(
        &json!({
            "name": "save",
            "params": [{"name": "nodeval", "default": "$find.node"}],
            "steps": [{
                "id": "save", "op": "invoke", "name": "x.save",
                "args": {"meta": {"node": "$nodeval"}},
            }],
        })
        .to_string(),
    )
    .expect("recipe fixture parses");
    let err = compile_plan(&recipe, &BTreeMap::new(), &registry).unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("fails its JSON Schema"), "{err}");
}

#[test]
fn embedded_schema_failures_mask_instance_values() {
    let registry = registry_with_schema(&node_ref_schema());
    let recipe = node_ref_recipe(&json!({"meta": {"node": "SECRET-PASSWORD"}}));
    let err = validate_recipe(&recipe, &registry).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("fails its JSON Schema"), "{text}");
    assert!(
        !text.contains("SECRET-PASSWORD"),
        "validation diagnostics must not copy argument values into CLI/MCP errors: {text}"
    );
}

#[test]
fn schema_files_without_embedded_schemas_keep_the_old_shallow_behavior() {
    let schema = json!({
        "schemas": [{
            "name": "x.save",
            "kind": "invoke",
            "description": "Shallow legacy fixture.",
            "args": {
                "rows": {"type": "array"},
                "meta": {"type": "object"},
            },
        }],
    });
    let registry = registry_with_schema(&schema);
    let row = registry.get("x.save").expect("x.save");
    assert!(
        !serde_json::to_value(&row.args.as_ref().expect("args")["rows"])
            .expect("arg serializes")
            .as_object()
            .expect("arg object")
            .contains_key("schema"),
        "an absent embedded schema must not materialize in the file shape"
    );

    validate_recipe(
        &recipe_to_x_save(&json!({
            "rows": [1, "x", null, {"id": "not-an-int"}],
            "meta": {"owner": [1, 2]},
        })),
        &registry,
    )
    .expect("without an embedded schema nested contents remain unchecked");
    let err = validate_recipe(
        &recipe_to_x_save(&json!({"rows": "not-an-array"})),
        &registry,
    )
    .unwrap_err();
    assert_eq!(err.code, RecipeErrorCode::InvalidArgs, "{err}");
    assert!(err.to_string().contains("must be array"), "{err}");
}
