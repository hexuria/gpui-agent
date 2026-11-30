use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{RecipeError, RecipeErrorCode, err};

/// TMP-shaped operation contract: effects, required inputs, result hint.
///
/// This is a local mapping schema, not a `tmp-core` dependency. Unknown
/// intents fail closed; nothing here shells out. In code, start from
/// [`OpSchema::new`] and set the fields that apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct OpSchema {
    /// Stable schema name (`todo.add`, `click`, `shutdown`).
    pub name: String,
    /// How `name` is dispatched: protocol op, `invoke`, or widget id.
    pub kind: SchemaKind,
    /// Human/agent-facing description used in intent matching.
    pub description: String,
    /// Declared side effects; empty is treated as Write (fail closed
    /// — it cannot join a pipelined read wave).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
    /// True when replaying the op is safe.
    #[serde(default)]
    pub idempotent: bool,
    /// True when the schema was verified against a real app.
    #[serde(default)]
    pub verified: bool,
    /// Arg names that must be filled before dispatch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    /// Per-arg type specs for `Invoke` schemas. `None` (the file leaves
    /// `args` out): the invoke's args are not listed, and only `required`
    /// is enforced. `Some` (even `{}`): these are all of them, and an arg
    /// named neither here nor in `required` is refused.
    #[serde(
        default,
        deserialize_with = "listed_args",
        skip_serializing_if = "Option::is_none"
    )]
    pub args: Option<BTreeMap<String, ArgSchema>>,
    /// Expected result shape (documentation/eval only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// Intent-matching keywords beyond the name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
}

/// `args` when the file writes it: a map, never `null`. Left out, the
/// field's default (`None`) applies and this is not called.
fn listed_args<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, ArgSchema>>, D::Error> {
    BTreeMap::deserialize(deserializer).map(Some)
}

/// How a schema name maps onto the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SchemaKind {
    /// A first-class protocol op (`click`, `snapshot`, …).
    Protocol,
    /// Host `invoke` name (`todo.add`).
    Invoke,
    /// Stable widget id (`todo-add`).
    Id,
}

impl SchemaKind {
    /// The `snake_case` wire spelling (`protocol`, `invoke`, `id`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Protocol => "protocol",
            Self::Invoke => "invoke",
            Self::Id => "id",
        }
    }
}

/// A schema's declared side effects (fail closed: unknown = Write).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Effect {
    /// Observation only.
    Read,
    /// Mutates app state.
    Write,
    /// Terminates the host.
    Exit,
}

/// Type/required spec for one `Invoke` arg.
///
/// `schema` is optional standard JSON Schema metadata for what is inside
/// the arg. It is compiled when the containing [`OpSchema`] is validated
/// or loaded into a [`Registry`](crate::registry::Registry), and recipe
/// validation applies it to the argument value once placeholders no
/// longer stand in the way. Deep validation stays client-side here or
/// app-side in the invoke handler; the live host gate in `gpui-agent`
/// never applies it.
///
/// Equality is the declared metadata only — `ty`, `required`, `schema`.
/// The compiled-validator cache is derived from `schema` and ignored,
/// so a schema cloned out of a registry still equals its file twin.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ArgSchema {
    /// Wire type name (`string`, `number`, `integer`, `bool`, `boolean`,
    /// `object`, `array`, or `any`).
    #[serde(rename = "type")]
    pub ty: String,
    /// True when the arg must be filled.
    #[serde(default)]
    pub required: bool,
    /// Standard JSON Schema for the argument's value. Object and boolean
    /// schemas are both valid; an explicit `null` is neither and is
    /// rejected — leave the key out instead. External references fail to
    /// compile: the validator is built offline, so self-contained
    /// schemas are the portable form.
    #[serde(
        default,
        deserialize_with = "embedded_schema",
        skip_serializing_if = "schema_absent_or_null"
    )]
    pub schema: Option<serde_json::Value>,
    /// The compiled form of `schema`, populated when the schema enters a
    /// [`Registry`](crate::registry::Registry) or is converted from a
    /// live invoke table, so recipe validation does not recompile per
    /// step. Derived from `schema` with the same offline/bounded options
    /// as [`compile_embedded_schema`]; serde never sees it, equality
    /// ignores it, and a hand-built schema that never entered a registry
    /// simply compiles at check time instead.
    #[serde(skip)]
    pub(crate) compiled: Option<(serde_json::Value, Arc<jsonschema::Validator>)>,
}

#[expect(
    clippy::ref_option,
    reason = "serde's skip_serializing_if hook receives the whole Option field"
)]
fn schema_absent_or_null(schema: &Option<serde_json::Value>) -> bool {
    !matches!(schema, Some(value) if !value.is_null())
}

/// `schema` when the file writes it: a JSON Schema, never `null`. Left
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

impl std::fmt::Debug for ArgSchema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The compiled validator is a derived cache; dumping its compiled
        // node tree would bury the metadata the debug output is for.
        f.debug_struct("ArgSchema")
            .field("ty", &self.ty)
            .field("required", &self.required)
            .field("schema", &self.schema)
            .finish_non_exhaustive()
    }
}

impl PartialEq for ArgSchema {
    fn eq(&self, other: &Self) -> bool {
        // The cache is derived from `schema`, so it carries no equality
        // meaning of its own.
        self.ty == other.ty && self.required == other.required && self.schema == other.schema
    }
}

impl Eq for ArgSchema {}

impl ArgSchema {
    /// An optional arg of wire type `ty`.
    pub fn new(ty: impl Into<String>) -> Self {
        Self {
            ty: ty.into(),
            required: false,
            schema: None,
            compiled: None,
        }
    }

    /// Attach a standard JSON Schema for what is inside the arg.
    #[must_use]
    pub fn with_schema(mut self, schema: serde_json::Value) -> Self {
        self.schema = (!schema.is_null()).then_some(schema);
        self.compiled = None;
        self
    }

    /// Compile `schema` into the cache, proving it compiles. No-op when
    /// the arg carries no embedded schema; recompiles unconditionally,
    /// so a cache can never lag the `schema` it was derived from.
    pub(crate) fn compile_cache(&mut self) -> Result<(), jsonschema::ValidationError<'static>> {
        self.compiled = match &self.schema {
            Some(schema) => Some((schema.clone(), Arc::new(compile_embedded_schema(schema)?))),
            None => None,
        };
        Ok(())
    }

    /// The cached validator when it was compiled from the exact current
    /// `schema` value. `schema` is public metadata, so a caller can clone
    /// a registered row and mutate it; a cache that does not match the
    /// current value must be ignored, never trusted.
    pub(crate) fn compiled_validator(&self) -> Option<&Arc<jsonschema::Validator>> {
        let schema = self.schema.as_ref()?;
        let (compiled_from, validator) = self.compiled.as_ref()?;
        (compiled_from == schema).then_some(validator)
    }
}

/// Top-level invoke argument type spellings recipe validation accepts.
///
/// `boolean` is the long spelling of `bool`; `any` is the explicit
/// opt-out the invoke-table conversion writes for
/// [`gpui_agent::invoke::InvokeArgType::Any`]. Unknown spellings are
/// schema errors, never an unchecked argument.
pub(crate) const SUPPORTED_ARG_TYPES: &[&str] = &[
    "string", "number", "integer", "bool", "boolean", "object", "array", "any",
];

/// The canonical meaning of one supported argument type spelling. The
/// public schema metadata keeps its original string (`bool` stays `bool`,
/// not `boolean`); this internal enum keeps every consumer from reparsing
/// — and potentially disagreeing about — the accepted spellings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ArgType {
    String,
    Number,
    Integer,
    Boolean,
    Object,
    Array,
    Any,
}

impl ArgType {
    /// Parse a supported spelling, canonicalizing `bool` and `boolean` to
    /// the one boolean meaning. Unknown spellings are schema errors.
    pub(crate) fn parse(spelling: &str) -> Option<Self> {
        match spelling {
            "string" => Some(Self::String),
            "number" => Some(Self::Number),
            "integer" => Some(Self::Integer),
            "bool" | "boolean" => Some(Self::Boolean),
            "object" => Some(Self::Object),
            "array" => Some(Self::Array),
            "any" => Some(Self::Any),
            _ => None,
        }
    }

    /// True when `value` satisfies this top-level type. `integer` means a
    /// JSON integer literal, not a floating-point value such as `1.0`.
    pub(crate) fn accepts(self, value: &serde_json::Value) -> bool {
        match self {
            Self::String => value.is_string(),
            Self::Number => value.is_number(),
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::Boolean => value.is_boolean(),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
            Self::Any => true,
        }
    }

    /// The JSON Schema type keyword for this type, except `any`, which
    /// constrains nothing and therefore has no keyword to emit.
    pub(crate) fn json_schema_type(self) -> Option<&'static str> {
        match self {
            Self::String => Some("string"),
            Self::Number => Some("number"),
            Self::Integer => Some("integer"),
            Self::Boolean => Some("boolean"),
            Self::Object => Some("object"),
            Self::Array => Some("array"),
            Self::Any => None,
        }
    }
}

/// Backtracking steps one embedded `pattern`/`patternProperties` match
/// may take before the match is undecided (and validation errors when
/// the outcome depends on it). JSON Schema patterns are full regexes on
/// the `fancy-regex` engine, so without a bound a hostile pattern with
/// nested quantifiers backtracks exponentially in the input length.
/// 10k steps is far beyond what a legitimate input-validation pattern
/// needs and small enough that even a pathological match is noise, not
/// a denial of service.
pub(crate) const EMBEDDED_PATTERN_BACKTRACK_LIMIT: usize = 10_000;

/// Approximate compiled-size budget, in bytes, for one embedded pattern.
/// Generous on purpose: legitimate patterns compile to a few hundred
/// bytes, so a megabyte of compiled regex admits every reasonable schema
/// while a hostile pattern cannot compile to unbounded memory.
pub(crate) const EMBEDDED_PATTERN_SIZE_LIMIT: usize = 1024 * 1024;

/// Compile `schema` once to prove it is a JSON Schema this build can use.
///
/// The build is explicitly offline and pattern-bounded, independent of
/// how cargo feature unification resolves `jsonschema` features across
/// the workspace: `offline()` overrides the retriever even if another
/// crate enables `resolve-http`/`resolve-file`, so self-contained
/// schemas compile and external references fail closed instead of
/// becoming a runtime network/file IO path. Bounded fancy-regex options
/// keep hostile `pattern`s from backtracking or compiling unbounded —
/// the dependency's own defaults (1M backtrack steps, engine size
/// limits) are a ceiling, not a budget an invoke schema should spend.
pub(crate) fn compile_embedded_schema(
    schema: &serde_json::Value,
) -> Result<jsonschema::Validator, jsonschema::ValidationError<'static>> {
    jsonschema::options()
        .offline()
        .with_pattern_options(
            jsonschema::PatternOptions::fancy_regex()
                .backtrack_limit(EMBEDDED_PATTERN_BACKTRACK_LIMIT)
                .size_limit(EMBEDDED_PATTERN_SIZE_LIMIT),
        )
        .build(schema)
}

pub(crate) fn invalid_embedded_schema(
    op_name: &str,
    arg_name: &str,
    error: &jsonschema::ValidationError<'_>,
) -> RecipeError {
    err(
        RecipeErrorCode::InvalidSchema,
        format!("schema `{op_name}` arg `{arg_name}` has an invalid embedded JSON Schema: {error}"),
    )
}

impl OpSchema {
    /// The spec of arg `name`, when `args` lists it.
    pub fn arg(&self, name: &str) -> Option<&ArgSchema> {
        self.args.as_ref()?.get(name)
    }

    /// Every required argument name: the legacy `required` list unioned
    /// with the argument specs marked required. Iterating the union here
    /// keeps validation and schema generation from drifting apart.
    pub(crate) fn required_args(&self) -> impl Iterator<Item = &str> {
        self.required.iter().map(String::as_str).chain(
            self.args
                .iter()
                .flatten()
                .filter(|(_, spec)| spec.required)
                .map(|(name, _)| name.as_str()),
        )
    }

    /// A schema with only its name, kind and description: no declared
    /// effects (treated as Write), args not listed, not idempotent, not
    /// verified.
    pub fn new(name: impl Into<String>, kind: SchemaKind, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind,
            description: description.into(),
            effects: Vec::new(),
            idempotent: false,
            verified: false,
            required: Vec::new(),
            args: None,
            result: None,
            keywords: Vec::new(),
        }
    }

    /// Reject empty/invalid names, unknown argument type spellings,
    /// embedded JSON Schemas that do not compile, and `required` entries
    /// with no `args` spec. Duplicate names are the registry's job:
    /// [`Registry::insert`](crate::registry::Registry::insert) replaces,
    /// [`Registry::merge`](crate::registry::Registry::merge) rejects.
    ///
    /// # Errors
    /// [`RecipeErrorCode::InvalidSchema`] naming the broken invariant.
    pub fn validate(&self) -> Result<(), RecipeError> {
        if self.name.trim().is_empty() {
            return Err(err(
                RecipeErrorCode::InvalidSchema,
                "schema name cannot be empty",
            ));
        }
        if self
            .name
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'))
        {
            return Err(err(
                RecipeErrorCode::InvalidSchema,
                format!("schema name `{}` must be alphanumeric plus _-. ", self.name),
            ));
        }
        for (arg_name, spec) in self.args.iter().flatten() {
            if ArgType::parse(&spec.ty).is_none() {
                return Err(err(
                    RecipeErrorCode::InvalidSchema,
                    format!(
                        "schema `{}` arg `{arg_name}` has unknown type `{}` (supported: {})",
                        self.name,
                        spec.ty,
                        SUPPORTED_ARG_TYPES.join(", ")
                    ),
                ));
            }
            if let Some(schema) = &spec.schema
                && let Err(error) = compile_embedded_schema(schema)
            {
                return Err(invalid_embedded_schema(&self.name, arg_name, &error));
            }
        }
        for req in &self.required {
            if self.arg(req).is_none()
                && !matches!(
                    req.as_str(),
                    "target"
                        | "text"
                        | "value"
                        | "key"
                        | "name"
                        | "binding"
                        | "scope"
                        | "old"
                        | "new"
                )
            {
                return Err(err(
                    RecipeErrorCode::InvalidSchema,
                    format!(
                        "schema `{}` lists required `{req}` with no args entry",
                        self.name
                    ),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_name() {
        let schema = OpSchema {
            name: String::new(),
            kind: SchemaKind::Protocol,
            description: "x".into(),
            effects: vec![],
            idempotent: true,
            verified: true,
            required: vec![],
            args: None,
            result: None,
            keywords: vec![],
        };
        assert!(schema.validate().is_err());
    }

    #[test]
    fn rejects_invalid_schema_name_chars() {
        let schema = OpSchema {
            name: "todo add".into(),
            kind: SchemaKind::Invoke,
            description: "x".into(),
            effects: vec![],
            idempotent: false,
            verified: false,
            required: vec![],
            args: None,
            result: None,
            keywords: vec![],
        };
        assert!(schema.validate().is_err());
    }

    #[test]
    fn rejects_required_without_args_entry() {
        let schema = OpSchema {
            name: "custom.op".into(),
            kind: SchemaKind::Invoke,
            description: "x".into(),
            effects: vec![],
            idempotent: false,
            verified: false,
            required: vec!["payload".into()],
            args: None,
            result: None,
            keywords: vec![],
        };
        let err = schema.validate().unwrap_err().to_string();
        assert!(err.contains("payload"), "{err}");
    }

    fn schema_with_arg(arg: ArgSchema) -> OpSchema {
        OpSchema {
            name: "custom.op".into(),
            kind: SchemaKind::Invoke,
            description: "x".into(),
            effects: vec![],
            idempotent: false,
            verified: false,
            required: vec![],
            args: Some(BTreeMap::from([("payload".to_string(), arg)])),
            result: None,
            keywords: vec![],
        }
    }

    #[test]
    fn rejects_unknown_arg_type_spellings() {
        for ty in ["strng", "booleanish", ""] {
            let schema = schema_with_arg(ArgSchema::new(ty));
            let err = schema.validate().unwrap_err();
            assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{ty}");
            let text = err.to_string();
            assert!(text.contains("unknown type"), "{text}");
            assert!(text.contains(ty), "{text}");
        }
        // The closed vocabulary, including both boolean spellings and the
        // invoke table's explicit `any`.
        for ty in [
            "string", "number", "integer", "bool", "boolean", "object", "array", "any",
        ] {
            schema_with_arg(ArgSchema::new(ty))
                .validate()
                .unwrap_or_else(|err| panic!("{ty} must be accepted: {err}"));
        }
    }

    #[test]
    fn embedded_boolean_schemas_compile() {
        for value in [serde_json::json!(true), serde_json::json!(false)] {
            schema_with_arg(ArgSchema::new("any").with_schema(value))
                .validate()
                .expect("boolean JSON Schemas are valid when jsonschema accepts them");
        }
    }

    #[test]
    fn embedded_refs_are_internal_only_with_retrieval_disabled() {
        schema_with_arg(ArgSchema::new("any").with_schema(serde_json::json!({
            "$defs": {"id": {"type": "integer"}},
            "$ref": "#/$defs/id",
        })))
        .validate()
        .expect("internal JSON pointers compile");
        // The build is explicitly offline, so no `$ref` becomes a network
        // or file read — regardless of how feature unification resolves
        // jsonschema's resolve-http/resolve-file features.
        for reference in [
            "https://example.com/schema.json",
            "http://example.com/schema.json",
            "file:///etc/passwd",
            "file:///tmp/schema.json",
        ] {
            let err = schema_with_arg(ArgSchema::new("any").with_schema(serde_json::json!({
                "$ref": reference,
            })))
            .validate()
            .unwrap_err();
            assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{reference}");
            assert!(
                err.to_string().contains("invalid embedded JSON Schema"),
                "{reference}: {err}"
            );
        }
    }

    #[test]
    fn explicit_null_embedded_schema_is_rejected_while_absent_stays_none() {
        // Absent: `schema` stays `None` and no `schema` key materializes
        // in the serialized shape.
        let arg: ArgSchema =
            serde_json::from_value(serde_json::json!({"type": "string"})).expect("absent parses");
        assert_eq!(arg.schema, None);
        assert!(
            !serde_json::to_value(&arg)
                .expect("serializes")
                .as_object()
                .expect("object")
                .contains_key("schema"),
            "an absent schema must not materialize"
        );

        // Explicit null is not a schema and not the absent spelling:
        // refuse it rather than silently reading it as `None`.
        let err = serde_json::from_value::<ArgSchema>(serde_json::json!({
            "type": "string",
            "schema": null,
        }))
        .unwrap_err();
        assert!(err.to_string().contains("not null"), "{err}");

        // Builders normalize the same non-schema spelling to absent, and
        // serialization refuses to emit it even after public-field mutation.
        let arg = ArgSchema::new("string").with_schema(serde_json::Value::Null);
        assert_eq!(arg.schema, None);
        let mut arg = ArgSchema::new("string");
        arg.schema = Some(serde_json::Value::Null);
        assert!(
            !serde_json::to_value(&arg)
                .expect("serializes")
                .as_object()
                .expect("object")
                .contains_key("schema"),
            "a null schema must serialize as absent"
        );

        // Boolean schemas remain valid JSON Schemas.
        for value in [serde_json::json!(true), serde_json::json!(false)] {
            let arg: ArgSchema = serde_json::from_value(serde_json::json!({
                "type": "string",
                "schema": value,
            }))
            .expect("boolean schemas parse");
            assert_eq!(arg.schema, Some(value));
        }
    }

    #[test]
    fn equality_ignores_the_compiled_cache() {
        let mut cached =
            ArgSchema::new("string").with_schema(serde_json::json!({"type": "string"}));
        let uncached = cached.clone();
        assert_eq!(cached, uncached);
        cached.compile_cache().expect("schema compiles");
        assert!(cached.compiled.is_some());
        assert!(uncached.compiled.is_none());
        // The cache is derived from `schema`: it is not part of equality.
        assert_eq!(cached, uncached);
        assert_eq!(uncached, cached);
    }

    #[test]
    fn compile_cache_recompiles_the_current_schema_value() {
        let mut arg = ArgSchema::new("string").with_schema(serde_json::json!({"type": "string"}));
        arg.compile_cache().expect("compiles");
        arg.schema = Some(serde_json::json!({"type": "integer"}));
        arg.compile_cache().expect("recompiles");
        let validator = arg.compiled_validator().expect("cache populated");
        assert!(validator.is_valid(&serde_json::json!(1)));
        assert!(!validator.is_valid(&serde_json::json!("x")));
    }

    #[test]
    fn a_cache_compiled_from_another_schema_value_is_not_trusted() {
        let mut arg = ArgSchema::new("string").with_schema(serde_json::json!({"type": "string"}));
        arg.compile_cache().expect("compiles");
        assert!(arg.compiled_validator().is_some());
        // `schema` is public metadata. If a caller mutates it without
        // recompiling, the cache no longer proves anything about it.
        arg.schema = Some(serde_json::json!({"type": "integer"}));
        assert!(
            arg.compiled_validator().is_none(),
            "the stale cache must be ignored until compile_cache runs again"
        );
        arg.compile_cache().expect("recompiles");
        assert!(arg.compiled_validator().is_some());

        arg.schema = None;
        arg.compile_cache().expect("clearing compiles clean");
        assert!(arg.compiled.is_none());
    }

    #[test]
    fn hostile_patterns_are_backtrack_bounded() {
        // `(a|aa)+\1` backtracks exponentially in the input length on a
        // non-matching tail: the backreference cannot be delegated to the
        // linear-time engine, so without a bound the match explores every
        // a/aa partition. Compile-time succeeds — the pattern is valid —
        // but the match must error, not explore.
        let validator = compile_embedded_schema(&serde_json::json!({
            "type": "string",
            "pattern": r"^(a|aa)+\1$",
        }))
        .expect("hostile pattern is a valid schema");
        let hostile = serde_json::json!(format!("{}b", "a".repeat(35)));
        let err = validator.validate(&hostile).unwrap_err();
        assert!(
            err.to_string().contains("backtrack"),
            "the bounded engine must report the tripped limit: {err}"
        );
        // …while an input that matches still validates: the bound only
        // cuts off pathological exploration.
        validator
            .validate(&serde_json::json!("aa"))
            .expect("a matching input still validates");
    }

    #[test]
    fn rejects_embedded_schemas_that_do_not_compile() {
        for schema in [
            serde_json::json!("not a schema"),
            serde_json::json!({"type": "strng"}),
        ] {
            let schema = schema_with_arg(ArgSchema::new("any").with_schema(schema));
            let err = schema.validate().unwrap_err();
            assert_eq!(err.code, RecipeErrorCode::InvalidSchema);
            let text = err.to_string();
            assert!(text.contains("invalid embedded JSON Schema"), "{text}");
            assert!(text.contains("payload"), "{text}");
        }
    }
}
