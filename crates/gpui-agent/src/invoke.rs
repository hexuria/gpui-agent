//! Host-declared invoke metadata (`AgentHost::invokes` / `Op::Invokes`).
//!
//! Only the app knows its invokes. The app declares each one once — name,
//! description, effects, argument specs — and everything else comes from
//! the table: the wire listing, the pre-dispatch argument check, and (in
//! `gpui-agent-recipe`) the exported schema file. `keybindings` is the
//! precedent: the host lists what it answers and a client can ask for it.
//!
//! The table is metadata plus a gate, never a dispatch mechanism.
//! Handler bodies stay in the host's own `dispatch` — app-owned, reading
//! and validating values themselves; there is deliberately no
//! closure-registration layer the table would dispatch through. What the
//! shared dispatch adds is enforcement: for a host with a non-empty
//! table [`check_invoke_args`] runs against `invokes()` before
//! `host.dispatch` sees the call, so a wrong name or top-level type is
//! refused before the handler reads anything, and no host can publish a
//! table its own dispatch does not follow. Embedded JSON Schemas are
//! metadata for recipe-side validation and schema-file export; this
//! central live gate deliberately does not deep-validate values. (A host
//! with an empty table is unchecked, exactly as hosts were before tables
//! existed.) Hosts whose `dispatch` is also called directly, in-process,
//! can run the same helper against the same one table — the demo host
//! does — so the two paths cannot diverge.

use serde::{Deserialize, Serialize};

/// `hello.features` capability for the `invokes` op: the host publishes
/// a non-empty invoke table. Re-exported from [`crate::protocol`] — the
/// constant lives with the other feature strings.
pub use crate::protocol::INVOKES_FEATURE;

/// What an invoke does to the app, for wave scheduling and consent.
///
/// The mirror of `gpui-agent-recipe`'s `Effect` (same `snake_case` wire
/// spellings) so a table exports losslessly; the conversion lives in the
/// recipe crate, never the other way.
///
/// `#[non_exhaustive]` — the workspace convention for exported enums in
/// library crates, and the honest shape here: the wire may learn new
/// effects, and a downstream match must not break when it does.
/// Consumers treat a variant they do not know as Write (fail closed,
/// exactly like an empty effects list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InvokeEffect {
    /// Observation only.
    Read,
    /// Mutates app state.
    Write,
    /// Terminates the host.
    Exit,
}

impl InvokeEffect {
    /// The `snake_case` wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Exit => "exit",
        }
    }
}

/// The JSON type an invoke argument carries on the wire.
///
/// These variants emit the portable spellings `string`, `number`,
/// `integer`, `bool`, `object`, and `array`; recipe-side validation also
/// accepts `boolean` as the long spelling of `bool`. `Any` opts out of
/// type checking and exports as the explicit spelling `any`.
///
/// `#[non_exhaustive]` — the workspace convention for exported enums in
/// library crates: the wire may learn new argument types, and a
/// downstream match must not break when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InvokeArgType {
    /// A JSON string.
    String,
    /// Any JSON number.
    Number,
    /// A JSON number with no fractional part (`i64` / `u64` range).
    Integer,
    /// A JSON boolean (`bool` on the wire).
    Bool,
    /// A JSON object.
    Object,
    /// A JSON array.
    Array,
    /// No type constraint.
    Any,
}

impl InvokeArgType {
    /// The `snake_case` wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Integer => "integer",
            Self::Bool => "bool",
            Self::Object => "object",
            Self::Array => "array",
            Self::Any => "any",
        }
    }

    /// Whether `value` is this type on the wire.
    pub fn accepts(self, value: &serde_json::Value) -> bool {
        match self {
            Self::String => value.is_string(),
            Self::Number => value.is_number(),
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::Bool => value.is_boolean(),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
            Self::Any => true,
        }
    }
}

/// One argument an invoke accepts.
///
/// `#[non_exhaustive]` so later additive metadata (an argument
/// description, a default) is a minor release, not a breaking one;
/// construct it with [`Self::required`] / [`Self::optional`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InvokeArg {
    /// The argument name (`title`, `id`).
    pub name: String,
    /// The wire type the argument must carry.
    #[serde(rename = "type")]
    pub ty: InvokeArgType,
    /// True when the invoke refuses a call that omits this argument.
    pub required: bool,
    /// Optional standard JSON Schema describing what is inside this
    /// argument. It is metadata the host publishes for recipe-side
    /// validation and schema-file export: the live pre-dispatch gate in
    /// this crate deliberately checks names and top-level types only,
    /// and never compiles or applies it. Boolean schemas are valid JSON
    /// Schemas; external references are the consumer validator's
    /// business, not part of this wire type. An explicit `null` is not a
    /// schema — it is rejected on parse; leave the key out instead.
    #[serde(
        default,
        deserialize_with = "embedded_schema",
        skip_serializing_if = "schema_absent_or_null"
    )]
    pub schema: Option<serde_json::Value>,
}

#[expect(
    clippy::ref_option,
    reason = "serde's skip_serializing_if hook receives the whole Option field"
)]
fn schema_absent_or_null(schema: &Option<serde_json::Value>) -> bool {
    !matches!(schema, Some(value) if !value.is_null())
}

/// `schema` when the wire writes it: a JSON Schema, never `null`. Left
/// out, the field's default (`None`) applies and this is not called.
fn embedded_schema<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    if value.is_null() {
        return Err(serde::de::Error::custom(
            "schema must be a JSON Schema (object or boolean), not null — leave the key out instead",
        ));
    }
    Ok(Some(value))
}

impl InvokeArg {
    /// An argument spec. Prefer [`Self::required`] / [`Self::optional`]
    /// at call sites; they read without a boolean literal.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "`required` is the wire's own flag — a bool is the field"
    )]
    pub fn new(name: impl Into<String>, ty: InvokeArgType, required: bool) -> Self {
        Self {
            name: name.into(),
            ty,
            required,
            schema: None,
        }
    }

    /// A required argument of wire type `ty`.
    pub fn required(name: impl Into<String>, ty: InvokeArgType) -> Self {
        Self::new(name, ty, true)
    }

    /// An optional argument of wire type `ty`.
    pub fn optional(name: impl Into<String>, ty: InvokeArgType) -> Self {
        Self::new(name, ty, false)
    }

    /// Attach the standard JSON Schema that describes what is inside
    /// this argument. The schema is published and exported; it is not
    /// applied by the live pre-dispatch gate.
    #[must_use]
    pub fn with_schema(mut self, schema: serde_json::Value) -> Self {
        self.schema = (!schema.is_null()).then_some(schema);
        self
    }
}

/// One invoke a host answers: name, description, effects, argument specs.
///
/// What it deliberately is not: aliases and refused names have no
/// representation yet (the demo table has neither), and result shapes
/// stay documentation in the recipe layer, not metadata here.
///
/// `#[non_exhaustive]` so those additions — aliases, refused names —
/// land as a minor release rather than a breaking one; construct it
/// with [`InvokeSpec::new`] and the `with_*` builders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InvokeSpec {
    /// Stable invoke name (`todo.add`) — the `name` of an `invoke` op.
    pub name: String,
    /// Human/agent-facing one-liner used in intent matching.
    pub description: String,
    /// Declared side effects; empty is treated as Write downstream
    /// (fail closed — the invoke cannot join a pipelined read wave).
    pub effects: Vec<InvokeEffect>,
    /// True when replaying the invoke is safe.
    pub idempotent: bool,
    /// Every argument the invoke accepts, in declaration order. The
    /// list is closed: [`Self::check_args`] refuses names it does not
    /// hold, so a typo never reaches the handler as a silent no-op.
    /// Names must be unique — [`Self::arg`] is first-match here while
    /// the recipe layer's schema conversion keys them in a map, so a
    /// repeated name cannot round-trip and is refused there.
    pub args: Vec<InvokeArg>,
}

impl InvokeSpec {
    /// An invoke with no declared effects (treated as Write downstream),
    /// not idempotent, taking no arguments.
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            effects: Vec::new(),
            idempotent: false,
            args: Vec::new(),
        }
    }

    /// Set the declared side effects.
    #[must_use]
    pub fn with_effects(mut self, effects: Vec<InvokeEffect>) -> Self {
        self.effects = effects;
        self
    }

    /// Append one accepted argument.
    #[must_use]
    pub fn with_arg(mut self, arg: InvokeArg) -> Self {
        self.args.push(arg);
        self
    }

    /// Mark replaying the invoke as safe.
    #[must_use]
    pub fn idempotent(mut self) -> Self {
        self.idempotent = true;
        self
    }

    /// The spec of argument `name`, when this invoke lists it.
    pub fn arg(&self, name: &str) -> Option<&InvokeArg> {
        self.args.iter().find(|arg| arg.name == name)
    }

    /// Check `args` against the spec before dispatch: every required
    /// argument present, no name the spec does not declare, declared
    /// top-level types respected. `null` (the `invoke` op's empty `args`)
    /// reads as an empty object. The handler still reads values itself —
    /// this is the names-and-top-level-types gate, not deep value
    /// validation. An argument's embedded JSON Schema is recipe/export
    /// metadata here and is intentionally not applied on this live path.
    ///
    /// # Errors
    ///
    /// An `invoke …` refusal for a non-object `args`, a missing required
    /// argument, an undeclared argument, or a type mismatch.
    pub fn check_args(&self, args: &serde_json::Value) -> Result<(), String> {
        let empty = serde_json::Map::new();
        let map = match args {
            serde_json::Value::Null => &empty,
            serde_json::Value::Object(map) => map,
            _ => return Err(format!("invoke `{}` args must be an object", self.name)),
        };
        for arg in self.args.iter().filter(|arg| arg.required) {
            if !map.contains_key(arg.name.as_str()) {
                return Err(format!(
                    "invoke `{}` is missing required arg `{}`",
                    self.name, arg.name
                ));
            }
        }
        for (name, value) in map {
            let Some(spec) = self.arg(name) else {
                let declared: Vec<&str> = self.args.iter().map(|arg| arg.name.as_str()).collect();
                return Err(format!(
                    "invoke `{}` has no arg `{name}` (declares: {})",
                    self.name,
                    if declared.is_empty() {
                        "none".to_string()
                    } else {
                        declared.join(", ")
                    }
                ));
            };
            if !spec.ty.accepts(value) {
                return Err(format!(
                    "invoke `{}` arg `{name}` must be {}, got {value}",
                    self.name,
                    spec.ty.as_str()
                ));
            }
        }
        Ok(())
    }

    /// Parse the `invokes` op's `result` payload into a table. Shared so
    /// the envelope is parsed once, wherever it is read.
    ///
    /// The field must be **present**: a host with an empty table refuses
    /// the op with `unsupported_op` rather than answering it, so a
    /// successful reply always carries `invokes` — an absent or `null`
    /// one is a malformed reply, not an empty table, and reading it as
    /// empty would mask the host bug behind the schema-file fallback.
    /// A present empty array still parses as empty: a foreign host may
    /// represent an empty but successful table as `{"invokes": []}`, and
    /// that is a permitted representation — downstream it merges as no
    /// rows, the schema-file fallback, exactly like a host without a
    /// table (an empty table is unchecked at the gate, so the files are
    /// the only schema source there is).
    ///
    /// # Errors
    ///
    /// An absent, `null`, or unparsable `invokes` field.
    pub fn table_from(result: Option<&serde_json::Value>) -> Result<Vec<Self>, String> {
        match result.and_then(|r| r.get("invokes")).cloned() {
            None | Some(serde_json::Value::Null) => {
                Err("bad invokes response: a successful reply carries an `invokes` field".into())
            }
            Some(value) => {
                serde_json::from_value(value).map_err(|err| format!("bad invokes response: {err}"))
            }
        }
    }
}

/// Find the spec for `name` in `table` and check `args` against it.
///
/// # Errors
///
/// An `unknown invoke` refusal when the table has no such entry, else
/// the [`InvokeSpec::check_args`] refusal.
pub fn check_invoke_args<'a>(
    table: &'a [InvokeSpec],
    name: &str,
    args: &serde_json::Value,
) -> Result<&'a InvokeSpec, String> {
    let Some(spec) = table.iter().find(|spec| spec.name == name) else {
        return Err(format!("unknown invoke `{name}`"));
    };
    spec.check_args(args)?;
    Ok(spec)
}

/// The `invokes` op's `result` payload: `{"invokes": […]}`.
pub fn invoke_table_json(table: &[InvokeSpec]) -> serde_json::Value {
    canonical_json(serde_json::json!({ "invokes": table }))
}

/// Reinsert object keys in sorted order so the wire bytes do not depend on
/// whether some unrelated dependency enabled `serde_json`'s `preserve_order`
/// feature in this build. JSON object order is semantically irrelevant, but
/// the protocol's golden bytes are deliberately stable.
fn canonical_json(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(canonical_json).collect())
        }
        serde_json::Value::Object(map) => {
            let entries: std::collections::BTreeMap<_, _> = map
                .into_iter()
                .map(|(key, value)| (key, canonical_json(value)))
                .collect();
            serde_json::Value::Object(entries.into_iter().collect())
        }
        scalar => scalar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Vec<InvokeSpec> {
        vec![
            InvokeSpec::new("todo.add", "Create a todo item from a title.")
                .with_effects(vec![InvokeEffect::Write])
                .with_arg(InvokeArg::required("title", InvokeArgType::String)),
            InvokeSpec::new("todo.list", "List todo items.")
                .with_effects(vec![InvokeEffect::Read])
                .idempotent(),
        ]
    }

    #[test]
    fn serde_shape_is_self_describing() {
        let spec = InvokeSpec::new("todo.add", "Create a todo item from a title.")
            .with_effects(vec![InvokeEffect::Write])
            .with_arg(InvokeArg::required("title", InvokeArgType::String));
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "name": "todo.add",
                "description": "Create a todo item from a title.",
                "effects": ["write"],
                "idempotent": false,
                "args": [{"name": "title", "type": "string", "required": true}],
            })
        );
        let back: InvokeSpec = serde_json::from_value(json).unwrap();
        assert_eq!(back, spec);
    }

    #[test]
    fn null_embedded_schemas_normalize_to_absent_on_construction_and_output() {
        let arg =
            InvokeArg::required("meta", InvokeArgType::Object).with_schema(serde_json::Value::Null);
        assert_eq!(arg.schema, None);
        let json = serde_json::to_value(&arg).unwrap();
        assert!(!json.as_object().unwrap().contains_key("schema"), "{json}");

        // Even a public-field mutation cannot put the rejected `null`
        // spelling onto the wire; serialization treats it as absent.
        let mut arg = InvokeArg::required("meta", InvokeArgType::Object);
        arg.schema = Some(serde_json::Value::Null);
        let json = serde_json::to_value(&arg).unwrap();
        assert!(!json.as_object().unwrap().contains_key("schema"), "{json}");
    }

    #[test]
    fn embedded_argument_schema_is_additive_wire_metadata() {
        let schema = serde_json::json!({
            "type": "array",
            "items": {"type": "object", "required": ["id"]},
        });
        let spec = InvokeSpec::new("x.save", "Save rows.").with_arg(
            InvokeArg::required("rows", InvokeArgType::Array).with_schema(schema.clone()),
        );
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(json["args"][0]["schema"], schema);
        let back: InvokeSpec = serde_json::from_value(json).unwrap();
        assert_eq!(back, spec);

        // Boolean schemas are plain metadata here too; whether one is a
        // usable validator is the recipe layer's compile step.
        let spec = InvokeSpec::new("x.never", "Never accepts a payload.").with_arg(
            InvokeArg::optional("payload", InvokeArgType::Any)
                .with_schema(serde_json::json!(false)),
        );
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(json["args"][0]["schema"], serde_json::json!(false));
        let back: InvokeSpec = serde_json::from_value(json).unwrap();
        assert_eq!(back, spec);
    }

    #[test]
    fn table_json_roundtrips_through_table_from() {
        let json = invoke_table_json(&table());
        assert_eq!(json["invokes"][0]["name"], "todo.add");
        assert_eq!(json["invokes"][1]["idempotent"], true);
        let parsed = InvokeSpec::table_from(Some(&json)).unwrap();
        assert_eq!(parsed, table());
        // A present empty array is the host's own statement, not a
        // missing field — it parses as empty.
        assert_eq!(
            InvokeSpec::table_from(Some(&serde_json::json!({"invokes": []}))).unwrap(),
            vec![]
        );
    }

    #[test]
    fn table_from_refuses_absent_null_and_non_array_invokes() {
        // A host with an empty table refuses the op, so a successful
        // reply always carries the field: anything missing it is a
        // malformed reply, never an empty table.
        for result in [
            serde_json::json!({"invokes": null}),
            serde_json::json!({"other": 1}),
            serde_json::json!({}),
        ] {
            let err = InvokeSpec::table_from(Some(&result)).unwrap_err();
            assert!(err.contains("invokes"), "{err} must name the missing field");
        }
        // No `result` payload at all is the same malformed shape.
        assert!(InvokeSpec::table_from(None).is_err());
        // Present but not an array of rows.
        for result in [
            serde_json::json!({"invokes": 42}),
            serde_json::json!({"invokes": "todo.add"}),
            serde_json::json!({"invokes": {"todo.add": {}}}),
            serde_json::json!({"invokes": [{"name": 1}]}),
        ] {
            assert!(
                InvokeSpec::table_from(Some(&result)).is_err(),
                "{result} must not parse as a table"
            );
        }
    }

    #[test]
    fn check_args_accepts_null_missing_optional_and_correct_types() {
        let table = table();
        let add =
            check_invoke_args(&table, "todo.add", &serde_json::json!({"title": "x"})).unwrap();
        assert_eq!(add.name, "todo.add");
        // `todo.list` takes no arguments; null and `{}` are the same empty call.
        check_invoke_args(&table, "todo.list", &serde_json::Value::Null).unwrap();
        check_invoke_args(&table, "todo.list", &serde_json::json!({})).unwrap();
    }

    #[test]
    fn check_args_refuses_unknown_invoke_with_the_legacy_wording() {
        let err = check_invoke_args(&table(), "todo.nope", &serde_json::Value::Null).unwrap_err();
        assert_eq!(err, "unknown invoke `todo.nope`");
    }

    #[test]
    fn check_args_refuses_missing_required() {
        let err = check_invoke_args(&table(), "todo.add", &serde_json::json!({})).unwrap_err();
        assert_eq!(err, "invoke `todo.add` is missing required arg `title`");
    }

    #[test]
    fn check_args_refuses_undeclared_names_even_for_zero_arg_invokes() {
        let err =
            check_invoke_args(&table(), "todo.list", &serde_json::json!({"junk": 1})).unwrap_err();
        assert_eq!(err, "invoke `todo.list` has no arg `junk` (declares: none)");
        let err = check_invoke_args(
            &table(),
            "todo.add",
            &serde_json::json!({"title": "x", "titl": "y"}),
        )
        .unwrap_err();
        assert_eq!(err, "invoke `todo.add` has no arg `titl` (declares: title)");
    }

    #[test]
    fn check_args_refuses_type_mismatch_and_non_object_args() {
        let err =
            check_invoke_args(&table(), "todo.add", &serde_json::json!({"title": 5})).unwrap_err();
        assert_eq!(err, "invoke `todo.add` arg `title` must be string, got 5");
        let err = check_invoke_args(&table(), "todo.add", &serde_json::json!([1])).unwrap_err();
        assert_eq!(err, "invoke `todo.add` args must be an object");
    }

    #[test]
    fn explicit_null_schema_is_rejected_while_absent_stays_none() {
        // Absent: `schema` is `None` and no key materializes on the wire.
        let json = serde_json::json!({"name": "title", "type": "string", "required": true});
        let arg: InvokeArg = serde_json::from_value(json).expect("absent schema parses");
        assert_eq!(arg.schema, None);
        assert!(
            !serde_json::to_value(&arg)
                .expect("serializes")
                .as_object()
                .expect("object")
                .contains_key("schema"),
            "an absent schema must not materialize on the wire"
        );

        // Explicit null is not a schema and not the absent spelling:
        // refuse it on the wire rather than reading it as `None`.
        let err = serde_json::from_value::<InvokeArg>(serde_json::json!({
            "name": "title",
            "type": "string",
            "required": true,
            "schema": null,
        }))
        .unwrap_err();
        assert!(err.to_string().contains("not null"), "{err}");

        // …inside a full table row too, where `table_from` surfaces it.
        let err = InvokeSpec::table_from(Some(&serde_json::json!({
            "invokes": [{
                "name": "x.save",
                "description": "Save.",
                "effects": [],
                "idempotent": false,
                "args": [{"name": "rows", "type": "array", "required": true, "schema": null}],
            }],
        })))
        .unwrap_err();
        assert!(err.contains("bad invokes response"), "{err}");

        // Boolean schemas remain valid JSON Schemas on the wire.
        let arg: InvokeArg = serde_json::from_value(serde_json::json!({
            "name": "payload",
            "type": "any",
            "required": false,
            "schema": false,
        }))
        .expect("boolean schemas parse");
        assert_eq!(arg.schema, Some(serde_json::json!(false)));
    }

    #[test]
    fn embedded_schema_does_not_change_the_live_names_and_types_gate() {
        // Deep validation is recipe-side/app-side by design. The central
        // gate only proves `rows` is the declared array; it does not
        // compile or apply the embedded schema.
        let table = vec![InvokeSpec::new("x.save", "Save rows.").with_arg(
            InvokeArg::required("rows", InvokeArgType::Array).with_schema(serde_json::json!({
                "type": "array",
                "items": {"type": "object", "required": ["id"]},
            })),
        )];
        check_invoke_args(
            &table,
            "x.save",
            &serde_json::json!({"rows": [1, "x", null]}),
        )
        .expect("the live gate checks only the top-level type");
        let err =
            check_invoke_args(&table, "x.save", &serde_json::json!({"rows": {}})).unwrap_err();
        assert_eq!(err, "invoke `x.save` arg `rows` must be array, got {}");
    }

    #[test]
    fn arg_type_accepts_matches_the_recipe_vocabulary() {
        assert!(InvokeArgType::Integer.accepts(&serde_json::json!(1)));
        assert!(!InvokeArgType::Integer.accepts(&serde_json::json!(1.5)));
        assert!(!InvokeArgType::Integer.accepts(&serde_json::json!("1")));
        assert!(InvokeArgType::Bool.accepts(&serde_json::json!(true)));
        assert!(InvokeArgType::Object.accepts(&serde_json::json!({})));
        assert!(InvokeArgType::Array.accepts(&serde_json::json!([])));
        assert!(InvokeArgType::Any.accepts(&serde_json::Value::Null));
        assert!(!InvokeArgType::Number.accepts(&serde_json::Value::Null));
        // A present null is still the wrong type — only absence is optional.
        let spec =
            InvokeSpec::new("x", "y").with_arg(InvokeArg::optional("q", InvokeArgType::String));
        assert!(spec.check_args(&serde_json::json!({"q": null})).is_err());
    }

    #[test]
    fn effect_and_type_spellings_match_the_recipe_schema_file() {
        // The schema-file conversion in gpui-agent-recipe copies these
        // strings verbatim; a drift breaks the exported file.
        assert_eq!(InvokeEffect::Read.as_str(), "read");
        assert_eq!(InvokeEffect::Write.as_str(), "write");
        assert_eq!(InvokeEffect::Exit.as_str(), "exit");
        for (ty, want) in [
            (InvokeArgType::String, "string"),
            (InvokeArgType::Number, "number"),
            (InvokeArgType::Integer, "integer"),
            (InvokeArgType::Bool, "bool"),
            (InvokeArgType::Object, "object"),
            (InvokeArgType::Array, "array"),
            (InvokeArgType::Any, "any"),
        ] {
            assert_eq!(ty.as_str(), want);
            assert_eq!(
                serde_json::to_value(ty).unwrap(),
                serde_json::Value::String(want.into())
            );
        }
    }
}
