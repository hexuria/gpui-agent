//! The generated per-app recipe schema against `recipe validate`, on the
//! shapes the todo registry does not exercise: embedded argument schemas,
//! the required union, closed and open argument lists, null and absent
//! `args`, and internal `$ref` resources.
//!
//! The schema is an editor aid; `validate_recipe` is the authority. Every
//! case here states both verdicts where the two must agree.

use std::collections::BTreeMap;

use gpui_agent_recipe::{
    ArgSchema, OpSchema, Recipe, Registry, SchemaKind, base_recipe_schema,
    recipe_schema_for_registry, validate_recipe,
};
use serde_json::{Value, json};

/// A one-invoke registry, generated schema and compiled validator in one.
struct Generated {
    validator: jsonschema::Validator,
    registry: Registry,
}

fn generated(schemas: impl IntoIterator<Item = OpSchema>) -> Generated {
    let mut registry = Registry::new();
    for schema in schemas {
        registry.insert(schema).expect("fixture schema validates");
    }
    let schema =
        recipe_schema_for_registry(&base_recipe_schema(), &registry).expect("generation succeeds");
    Generated {
        validator: jsonschema::validator_for(&schema).expect("the generated schema compiles"),
        registry,
    }
}

fn invoke_schema(
    name: &str,
    args: Option<BTreeMap<String, ArgSchema>>,
    required: &[&str],
) -> OpSchema {
    let mut schema = OpSchema::new(name, SchemaKind::Invoke, "fixture invoke");
    schema.args = args;
    schema.required = required.iter().map(|name| (*name).to_string()).collect();
    schema
}

fn doc(name: &str, args: Option<Value>) -> Value {
    let mut step = json!({"id": "a", "op": "invoke", "name": name});
    if let Some(args) = args {
        step["args"] = args;
    }
    json!({"name": "r", "steps": [step]})
}

/// The verdict pair for one recipe document. `validate` is the authority;
/// where it accepts, the generated schema must accept.
fn verdicts(generated: &Generated, doc: &Value) -> (bool, bool) {
    let validates = Recipe::from_value(doc)
        .is_ok_and(|recipe| validate_recipe(&recipe, &generated.registry).is_ok());
    (generated.validator.is_valid(doc), validates)
}

/// Exact agreement is expected for these cases: none of the documented
/// JSON Schema gaps (params, escaping, node refs) is in play.
fn agree(generated: &Generated, doc: &Value) {
    let (schema, validate) = verdicts(generated, doc);
    assert_eq!(
        schema, validate,
        "schema {schema}, validate {validate} for {doc}"
    );
}

#[test]
fn embedded_arg_schemas_are_reflected() {
    let mut args = BTreeMap::new();
    args.insert(
        "rows".into(),
        ArgSchema::new("array").with_schema(json!({
            "type": "array",
            "items": {"type": "integer"},
        })),
    );
    let generated = generated([invoke_schema("x.save", Some(args), &[])]);

    for rows in [json!([1, 2]), json!([])] {
        let document = doc("x.save", Some(json!({"rows": rows})));
        let (schema, validate) = verdicts(&generated, &document);
        assert!(schema && validate, "{rows} must pass: {document}");
    }
    // Embedded violations are refused by both.
    let document = doc("x.save", Some(json!({"rows": ["x"]})));
    let (schema, validate) = verdicts(&generated, &document);
    assert!(!schema && !validate, "a string item must fail: {document}");

    // A string holding a $param skips the type and the embedded schema
    // in validation, so the schema grants it too. (`rows` is undeclared
    // as a param here, which validation reports as a param problem — the
    // comparison is on the args shape, so the param is declared below.)
    let document = json!({
        "name": "r",
        "params": ["rows"],
        "steps": [{"id": "a", "op": "invoke", "name": "x.save", "args": {"rows": "$rows"}}],
    });
    let (schema, validate) = verdicts(&generated, &document);
    assert!(
        schema && validate,
        "a placeholder string must pass: {document}"
    );
}

#[test]
fn embedded_schemas_compose_with_the_top_level_type() {
    let mut args = BTreeMap::new();
    args.insert(
        "meta".into(),
        ArgSchema::new("object").with_schema(json!({
            "type": "object",
            "properties": {"owner": {"type": "string"}},
            "required": ["owner"],
        })),
    );
    let generated = generated([invoke_schema("x.save", Some(args), &[])]);

    // An array is inside no object schema: the top-level type fails even
    // though the embedded schema's own type would fail it too.
    agree(
        &generated,
        &doc("x.save", Some(json!({"meta": {"owner": "me"}}))),
    );
    agree(&generated, &doc("x.save", Some(json!({"meta": []}))));
    agree(&generated, &doc("x.save", Some(json!({"meta": {}}))));
}

#[test]
fn internal_refs_survive_embedding_and_existing_ids_are_kept() {
    let mut args = BTreeMap::new();
    args.insert(
        "meta".into(),
        ArgSchema::new("object").with_schema(json!({
            "type": "object",
            "properties": {"owner": {"$ref": "#/$defs/owner"}},
            "$defs": {"owner": {"type": "string", "pattern": "^[a-z]+$"}},
            "required": ["owner"],
            "additionalProperties": false,
        })),
    );
    args.insert(
        "tagged".into(),
        ArgSchema::new("object").with_schema(json!({
            "$id": "urn:fixture:kept",
            "type": "object",
            "properties": {"owner": {"$ref": "#/$defs/owner"}},
            "$defs": {"owner": {"type": "integer"}},
        })),
    );
    let generated = generated([invoke_schema("x.save", Some(args), &[])]);

    // Both compile in one document — the generated `$id` and the kept
    // one — and each internal ref means its own `$defs`.
    let document = doc(
        "x.save",
        Some(json!({"meta": {"owner": "me"}, "tagged": {"owner": 1}})),
    );
    let (schema, validate) = verdicts(&generated, &document);
    assert!(schema && validate, "{document}");
    // `meta.owner` is the lowercase pattern, `tagged.owner` an integer:
    // neither ref spilled into the other resource or the recipe root.
    let document = doc(
        "x.save",
        Some(json!({"meta": {"owner": "ME"}, "tagged": {"owner": 1}})),
    );
    assert!(!generated.validator.is_valid(&document), "{document}");
    let document = doc(
        "x.save",
        Some(json!({"meta": {"owner": "me"}, "tagged": {"owner": "me"}})),
    );
    assert!(!generated.validator.is_valid(&document), "{document}");
}

#[test]
fn nested_placeholders_relax_embedded_validation_like_validate() {
    let mut args = BTreeMap::new();
    args.insert(
        "meta".into(),
        ArgSchema::new("object").with_schema(json!({
            "type": "object",
            "properties": {"owner": {"type": "integer"}},
            "required": ["owner"],
            "additionalProperties": false,
        })),
    );
    let generated = generated([invoke_schema("x.save", Some(args), &[])]);
    let document = |owner: Value, extra: Option<Value>, params: &[&str]| {
        let mut meta = json!({"owner": owner});
        if let Some(extra) = extra {
            meta["extra"] = extra;
        }
        json!({
            "name": "r",
            "params": params,
            "steps": [{"id": "a", "op": "invoke", "name": "x.save", "args": {"meta": meta}}],
        })
    };

    // Without a placeholder the embedded schema keeps its force.
    let (schema, validate) = verdicts(&generated, &document(json!(1), None, &[]));
    assert!(schema && validate);
    let invalid = document(json!("not a placeholder"), None, &[]);
    let (schema, validate) = verdicts(&generated, &invalid);
    assert!(!schema && !validate, "{invalid}");

    // A nested placeholder makes validation skip the embedded schema until
    // binding. The generated recursive probe must accept the same shape
    // rather than turning a valid unbound recipe into an editor error.
    let dynamic = document(json!("$owner"), None, &["owner"]);
    let (schema, validate) = verdicts(&generated, &dynamic);
    assert!(
        schema && validate,
        "schema {schema}, validate {validate}: {dynamic}"
    );

    // The probe is genuinely recursive: validation scans arbitrary nested
    // object/array positions too, even positions the closed embedded schema
    // would otherwise reject while unbound.
    let deeply_dynamic = document(json!(1), Some(json!({"nested": ["$owner"]})), &["owner"]);
    let (schema, validate) = verdicts(&generated, &deeply_dynamic);
    assert!(
        schema && validate,
        "schema {schema}, validate {validate}: {deeply_dynamic}"
    );
}

#[test]
fn boolean_embedded_schemas_embed_unchanged() {
    let mut args = BTreeMap::new();
    args.insert(
        "anything".into(),
        ArgSchema::new("any").with_schema(json!(true)),
    );
    args.insert(
        "nothing".into(),
        ArgSchema::new("any").with_schema(json!(false)),
    );
    let generated = generated([invoke_schema("x.gate", Some(args), &[])]);

    agree(&generated, &doc("x.gate", Some(json!({"anything": 5}))));
    let document = doc("x.gate", Some(json!({"nothing": 5})));
    let (schema, validate) = verdicts(&generated, &document);
    assert!(!schema && !validate, "`false` admits no value: {document}");
}

#[test]
fn required_is_the_union_of_required_and_required_specs() {
    let mut args = BTreeMap::new();
    args.insert("title".into(), ArgSchema::new("string"));
    let mut spec = ArgSchema::new("integer");
    spec.required = true;
    args.insert("id".into(), spec);
    // `title` comes from the schema's required list, `id` from its spec.
    let generated = generated([invoke_schema("x.mixed", Some(args), &["title"])]);

    agree(
        &generated,
        &doc("x.mixed", Some(json!({"title": "t", "id": 1}))),
    );
    for missing in [json!({"title": "t"}), json!({"id": 1}), json!({})] {
        let document = doc("x.mixed", Some(missing));
        let (schema, validate) = verdicts(&generated, &document);
        assert!(
            !schema && !validate,
            "missing half of the union: {document}"
        );
    }
    // Absent `args` can never hold a required argument: both refuse.
    agree(&generated, &doc("x.mixed", None));
}

#[test]
fn a_legacy_required_name_is_declared_untyped_in_the_closed_object() {
    let mut args = BTreeMap::new();
    args.insert("title".into(), ArgSchema::new("string"));
    // `target` is one of the legacy names a schema may require without an
    // args entry. Validation accepts any value for it; the closed object
    // must not reject it as undeclared.
    let generated = generated([invoke_schema("x.legacy", Some(args), &["target"])]);

    for value in [json!("todo-input"), json!(5), json!({"x": 1})] {
        let document = doc("x.legacy", Some(json!({"title": "t", "target": value})));
        let (schema, validate) = verdicts(&generated, &document);
        assert!(schema && validate, "target untyped: {document}");
    }
    // …while a genuinely undeclared name still fails closed.
    agree(
        &generated,
        &doc(
            "x.legacy",
            Some(json!({"title": "t", "target": "x", "zz": 1})),
        ),
    );
}

#[test]
fn closed_empty_args_and_open_unlisted_args() {
    let closed = generated([invoke_schema("x.closed", Some(BTreeMap::new()), &[])]);
    // `"args": {}` means the invoke takes none.
    let document = doc("x.closed", Some(json!({"limit": 5})));
    let (schema, validate) = verdicts(&closed, &document);
    assert!(!schema && !validate, "closed takes no args: {document}");
    agree(&closed, &doc("x.closed", Some(json!({}))));
    agree(&closed, &doc("x.closed", None));

    // Args left out of the schema entirely: names are unchecked.
    let open = generated([invoke_schema("x.open", None, &[])]);
    for args in [json!({"anything": 1}), json!({})] {
        let document = doc("x.open", Some(args));
        let (schema, validate) = verdicts(&open, &document);
        assert!(schema && validate, "open args: {document}");
    }
}

#[test]
fn null_args_read_as_the_empty_object() {
    // No required args: null is `{}`, and both accept it.
    let open = generated([invoke_schema("x.none", Some(BTreeMap::new()), &[])]);
    let document = doc("x.none", Some(Value::Null));
    let (schema, validate) = verdicts(&open, &document);
    assert!(schema && validate, "null reads as {{}}: {document}");

    // A required argument makes null a missing argument: both refuse.
    let mut args = BTreeMap::new();
    args.insert("title".into(), ArgSchema::new("string"));
    let required = generated([invoke_schema("x.need", Some(args), &["title"])]);
    let document = doc("x.need", Some(Value::Null));
    let (schema, validate) = verdicts(&required, &document);
    assert!(
        !schema && !validate,
        "null holds no required arg: {document}"
    );
}

#[test]
fn non_object_args_pass_only_for_an_unlisted_invoke_without_required() {
    // Neither listed nor required: validation knows nothing, so even a
    // non-object passes — and the schema must not be stricter.
    let open = generated([invoke_schema("x.open", None, &[])]);
    for args in [json!(5), json!("text"), json!([1])] {
        let document = doc("x.open", Some(args));
        let (schema, validate) = verdicts(&open, &document);
        assert!(schema && validate, "unlisted accepts anything: {document}");
    }

    // Listed, even empty: a non-object fails both ways.
    let closed = generated([invoke_schema("x.closed", Some(BTreeMap::new()), &[])]);
    let document = doc("x.closed", Some(json!(5)));
    let (schema, validate) = verdicts(&closed, &document);
    assert!(
        !schema && !validate,
        "listed args must be an object: {document}"
    );

    // Unlisted but requiring a name: only an object can hold it.
    let constrained = generated([invoke_schema("x.constrained", None, &["target"])]);
    let document = doc("x.constrained", Some(json!(5)));
    let (schema, validate) = verdicts(&constrained, &document);
    assert!(!schema && !validate, "a number holds no target: {document}");
    let document = doc("x.constrained", Some(json!({"target": "x", "extra": true})));
    let (schema, validate) = verdicts(&constrained, &document);
    assert!(schema && validate, "unlisted stays open: {document}");
}

#[test]
fn typed_args_admit_placeholder_strings() {
    let mut args = BTreeMap::new();
    args.insert("id".into(), ArgSchema::new("integer"));
    args.insert("ratio".into(), ArgSchema::new("number"));
    args.insert("done".into(), ArgSchema::new("boolean"));
    args.insert("meta".into(), ArgSchema::new("object"));
    args.insert("rows".into(), ArgSchema::new("array"));
    args.insert("anything".into(), ArgSchema::new("any"));
    let generated = generated([invoke_schema("x.typed", Some(args), &[])]);

    for (name, value) in [
        ("id", json!("$id")),
        ("id", json!("pre-${id}-post")),
        ("ratio", json!("$ratio")),
        ("done", json!("$done")),
        ("meta", json!("$meta")),
        ("rows", json!("$rows")),
        ("anything", json!("$anything")),
    ] {
        // Each document declares exactly the one param its placeholder
        // uses: validate refuses declared-but-unused params, which is one
        // of the rules a JSON Schema cannot state.
        let document = json!({
            "name": "r",
            "params": [name],
            "steps": [{"id": "a", "op": "invoke", "name": "x.typed", "args": {name: value}}],
        });
        let (schema, validate) = verdicts(&generated, &document);
        assert!(schema && validate, "{name} = {value}: {document}");
    }

    // Typed values pass; mistyped non-placeholder values fail both ways.
    agree(&generated, &doc("x.typed", Some(json!({"id": 1}))));
    let document = doc("x.typed", Some(json!({"id": "1"})));
    let (schema, validate) = verdicts(&generated, &document);
    assert!(
        !schema && !validate,
        "a plain string is no integer: {document}"
    );
}

#[test]
fn an_unknown_invoke_matches_no_branch() {
    let generated = generated([invoke_schema("x.known", Some(BTreeMap::new()), &[])]);
    let document = doc("x.unknown", Some(json!({})));
    let (schema, validate) = verdicts(&generated, &document);
    assert!(!schema && !validate, "fail closed: {document}");
}
