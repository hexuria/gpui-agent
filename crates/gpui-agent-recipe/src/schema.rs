use std::collections::BTreeMap;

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// schemas are both valid; external references compile only when the
    /// validator build can resolve them (this crate disables network and
    /// file retrieval, so self-contained schemas are the portable form).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<serde_json::Value>,
}

impl ArgSchema {
    /// An optional arg of wire type `ty`.
    pub fn new(ty: impl Into<String>) -> Self {
        Self {
            ty: ty.into(),
            required: false,
            schema: None,
        }
    }

    /// Attach a standard JSON Schema for what is inside the arg.
    #[must_use]
    pub fn with_schema(mut self, schema: serde_json::Value) -> Self {
        self.schema = Some(schema);
        self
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

/// Compile `schema` once to prove it is a JSON Schema this build can use.
///
/// Network/file retrieval is disabled in the `jsonschema` dependency, so
/// self-contained schemas compile and external references fail closed
/// instead of becoming a runtime IO path.
pub(crate) fn compile_embedded_schema(
    schema: &serde_json::Value,
) -> Result<jsonschema::Validator, jsonschema::ValidationError<'static>> {
    jsonschema::validator_for(schema)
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
            if !SUPPORTED_ARG_TYPES.contains(&spec.ty.as_str()) {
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
        let err = schema_with_arg(ArgSchema::new("any").with_schema(serde_json::json!({
            "$ref": "https://example.com/schema.json",
        })))
        .validate()
        .unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidSchema);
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
