use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui_agent::invoke::{InvokeEffect, InvokeSpec};
use serde_json::json;

use crate::error::{RecipeError, RecipeErrorCode, err};
use crate::schema::{ArgSchema, Effect, OpSchema, SchemaKind, invalid_embedded_schema};

/// In-process schema registry. No network, no shell data sources.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    schemas: BTreeMap<String, OpSchema>,
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a schema after validating it.
    ///
    /// Embedded argument schemas are compiled into their caches here, so
    /// recipe validation against a registered schema never recompiles
    /// per step. The compile is unconditional — a cache re-entering with
    /// a cloned schema cannot outlive the `schema` value it derives from.
    ///
    /// # Errors
    /// [`OpSchema::validate`] violations.
    pub fn insert(&mut self, mut schema: OpSchema) -> Result<(), RecipeError> {
        schema.validate()?;
        // `validate` already compiled every embedded schema once to prove
        // compilability; this second compile is the cached copy validation
        // reuses. It cannot fail after validation passed, but an error is
        // an error — never a silently skipped cache.
        for (arg_name, spec) in schema.args.iter_mut().flatten() {
            if spec.schema.is_some()
                && let Err(error) = spec.compile_cache()
            {
                return Err(invalid_embedded_schema(&schema.name, arg_name, &error));
            }
        }
        self.schemas.insert(schema.name.clone(), schema);
        Ok(())
    }

    /// Merge `other` into self; names must not collide.
    ///
    /// # Errors
    /// [`RecipeErrorCode::InvalidSchema`] naming the first duplicate or invalid schema.
    pub fn merge(&mut self, other: Registry) -> Result<(), RecipeError> {
        for schema in other.schemas.into_values() {
            if self.schemas.contains_key(&schema.name) {
                return Err(err(
                    RecipeErrorCode::InvalidSchema,
                    format!("duplicate schema `{}`", schema.name),
                ));
            }
            self.insert(schema)?;
        }
        Ok(())
    }

    /// Merge a host's **live** invoke table into self; a non-empty table
    /// is the closed set of invokes the connected host answers.
    ///
    /// Unlike [`merge`](Self::merge) — where two files naming one schema
    /// is an error, because neither knows the other — a file schema and
    /// the live host table naming one invoke is *not* a conflict: the
    /// file was always a hand-written copy of what the app answers, and
    /// the app is the authority. So a same-name `Invoke` entry is
    /// replaced, never merged around.
    ///
    /// **Closed table.** The authority is the whole table, not just the
    /// rows it names: the host's shared dispatch refuses every invoke
    /// its table does not declare, so a file-only `Invoke` row describes
    /// a call the connected host would reject at the gate — validating
    /// it online would approve a recipe that cannot run. File rows of
    /// kind `Invoke` the table does not name are therefore **pruned**,
    /// not kept. Pruning rather than hard-failing is deliberate: a broad
    /// multi-app schema file must not become an error just because the
    /// connected host is one of the apps it describes. The cost is the
    /// mirror image — a merged registry is bound to the one host whose
    /// table it read and can no longer validate invokes aimed at another
    /// app. Validate those offline, or build a fresh registry per host.
    /// Non-invoke rows are not the table's business and survive
    /// untouched: `Id` schemas (`todo-input`) still resolve as click
    /// targets, and protocol rows are the registry's own.
    ///
    /// Two shapes keep the files authoritative, exactly as before tables
    /// existed:
    ///
    /// - an **empty** table merges nothing and prunes nothing. A host
    ///   with an empty table is unchecked at the gate (the legacy
    ///   shape), so the files are the only schema source there is; that
    ///   is also why a foreign host's successful `{"invokes": []}` — a
    ///   permitted representation of an empty table — merges as no rows
    ///   rather than pruning every invoke the files declare;
    /// - never merging at all (offline validation) leaves the registry
    ///   exactly the files'.
    ///
    /// Some collisions stay errors, because replacing there would corrupt
    /// something that is not the same invoke at all:
    ///
    /// - the table repeats a name in its own rows;
    /// - a row names a protocol op (`click`, `press`, `scroll`, …).
    ///   Conversion refuses every wire `op` tag — registered here or
    ///   not — because the names share one namespace in every consumer
    ///   (see [`op_schema_from_invoke`]);
    /// - the table names a registered non-invoke schema of another kind
    ///   (an `Id` schema like `todo-input`, or a file-declared extra
    ///   `Protocol` row): one registry key cannot describe both, and
    ///   keeping either silently misvalidates the other. That is a host
    ///   naming bug — invokes belong in an app-prefixed namespace
    ///   (`todo.add`), and the error says so.
    ///
    /// The merge is all-or-nothing: a rejected table changes nothing,
    /// prunes nothing. Returns the number of rows merged.
    ///
    /// # Errors
    /// [`RecipeErrorCode::InvalidSchema`] naming the duplicate or the
    /// colliding non-invoke schema.
    pub fn merge_live_table(&mut self, table: &[InvokeSpec]) -> Result<usize, RecipeError> {
        let mut converted = Vec::with_capacity(table.len());
        for spec in table {
            // Conversion itself refuses rows naming a protocol op or
            // repeating an argument name — see `op_schema_from_invoke`.
            let schema = op_schema_from_invoke(spec)?;
            schema.validate()?;
            if converted
                .iter()
                .any(|row: &OpSchema| row.name == schema.name)
            {
                return Err(err(
                    RecipeErrorCode::InvalidSchema,
                    format!("live invoke table repeats `{}`", schema.name),
                ));
            }
            if let Some(existing) = self.schemas.get(&schema.name) {
                match existing.kind {
                    SchemaKind::Invoke => {}
                    other => {
                        return Err(err(
                            RecipeErrorCode::InvalidSchema,
                            format!(
                                "live invoke `{}` collides with the registered {} schema of the same name; rename the invoke into the app's own namespace (e.g. `app.{}`) — one name cannot describe both",
                                schema.name,
                                other.as_str(),
                                schema.name,
                            ),
                        ));
                    }
                }
            }
            converted.push(schema);
        }
        let count = converted.len();
        for schema in converted {
            // Validated above; `insert` replacing the same-name Invoke
            // row *is* the live-wins rule.
            self.insert(schema)?;
        }
        if count > 0 {
            // Closed table: every Invoke row the live table does not
            // name describes a call the host's gate would reject, so it
            // must not validate online. An empty table prunes nothing —
            // the file fallback is its documented meaning.
            let live: std::collections::BTreeSet<&str> =
                table.iter().map(|spec| spec.name.as_str()).collect();
            self.schemas.retain(|name, schema| {
                !matches!(schema.kind, SchemaKind::Invoke) || live.contains(name.as_str())
            });
        }
        Ok(count)
    }

    /// Look a schema up by name.
    pub fn get(&self, name: &str) -> Option<&OpSchema> {
        self.schemas.get(name)
    }

    /// Every registered schema, name-sorted.
    pub fn iter(&self) -> impl Iterator<Item = &OpSchema> {
        self.schemas.values()
    }
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "`required` is the schema's own flag — a bool is the field"
)]
fn arg(ty: &str, required: bool) -> ArgSchema {
    ArgSchema {
        ty: ty.into(),
        required,
        schema: None,
        compiled: None,
    }
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "`idempotent` is the schema's own flag — a bool is the field"
)]
fn protocol(
    name: &str,
    description: &str,
    effects: Vec<Effect>,
    idempotent: bool,
    keywords: &[&str],
    required: &[&str],
) -> OpSchema {
    OpSchema {
        name: name.into(),
        kind: SchemaKind::Protocol,
        description: description.into(),
        effects,
        idempotent,
        verified: true,
        required: required.iter().map(|s| (*s).to_string()).collect(),
        args: None,
        result: None,
        keywords: keywords.iter().map(|s| (*s).to_string()).collect(),
    }
}

/// Protocol ops only. App invoke/id schemas load from `--schema` / `GPUI_AGENT_SCHEMA`.
///
/// # Panics
/// Unreachable: the built-in schemas are validated at construction.
#[expect(
    clippy::too_many_lines,
    reason = "one table entry per protocol op; splitting the table buys nothing"
)]
pub fn protocol_registry() -> Registry {
    let mut reg = Registry::new();
    let protocol_ops = [
        protocol(
            "hello",
            "Handshake: protocol version, app name, platform.",
            vec![Effect::Read],
            true,
            &["hello", "handshake"],
            &[],
        ),
        protocol(
            "wait",
            "Block until the host answers hello/ready.",
            vec![Effect::Read],
            true,
            &["wait", "ready"],
            &[],
        ),
        protocol(
            "wait_until",
            "Poll assert fields until they match or timeout_ms elapses.",
            vec![Effect::Read],
            true,
            &["wait_until"],
            &["target"],
        ),
        protocol(
            "snapshot",
            "Read the semantic UI tree.",
            vec![Effect::Read],
            true,
            &["snapshot", "tree", "perceive"],
            &[],
        ),
        protocol(
            "revision",
            "Read the snapshot revision counter (None = untracked).",
            vec![Effect::Read],
            true,
            &["revision", "rev"],
            &[],
        ),
        protocol(
            "invokes",
            "List the host's declared invoke table.",
            vec![Effect::Read],
            true,
            &["invokes", "table"],
            &[],
        ),
        protocol(
            "screenshot",
            "Write an observe-only PNG of the app surface (not the desktop).",
            vec![Effect::Read],
            true,
            &["screenshot", "png", "frame"],
            &[],
        ),
        protocol(
            "click",
            "Activate a widget by stable id.",
            vec![Effect::Write],
            false,
            &["click", "press", "tap"],
            &["target"],
        ),
        protocol(
            "type",
            "Type text into an editable widget at the end or a chosen caret placement.",
            vec![Effect::Write],
            false,
            &["type", "append", "insert"],
            &["target", "text"],
        ),
        protocol(
            "replace",
            "Select one occurrence in an editable widget, then type replacement text over it.",
            vec![Effect::Write],
            false,
            &["replace", "substitute"],
            &["target", "old", "new"],
        ),
        protocol(
            "set_value",
            "Replace the value of an editable widget.",
            vec![Effect::Write],
            true,
            &["set", "value", "fill"],
            &["target", "value"],
        ),
        protocol(
            "key",
            "Send a key to a widget (no modifiers).",
            vec![Effect::Write],
            false,
            &["key", "enter", "backspace"],
            &["target", "key"],
        ),
        protocol(
            "keybinding",
            "Fire a GPUI Action by id (keymap path, never OS HID).",
            vec![Effect::Write],
            false,
            &["keybinding", "shortcut", "chord"],
            &["binding", "scope"],
        ),
        protocol(
            "keybindings",
            "List registered Action-id keybindings.",
            vec![Effect::Read],
            true,
            &["keybindings", "shortcuts"],
            &[],
        ),
        protocol(
            "assert",
            "Check snapshot fields on a stable id (exists, visible, in_viewport, …).",
            vec![Effect::Read],
            true,
            &["assert", "check", "verify"],
            &["target"],
        ),
        protocol(
            "invoke",
            "Call a named host command (allow-listed by the app).",
            vec![Effect::Write],
            false,
            &["invoke", "command"],
            &["name"],
        ),
        protocol(
            "shutdown",
            "Ask the host to exit.",
            vec![Effect::Exit],
            false,
            &["shutdown", "exit", "quit"],
            &[],
        ),
    ];
    for schema in protocol_ops {
        reg.insert(schema).expect("protocol schema");
    }
    reg
}

#[expect(
    clippy::too_many_lines,
    reason = "one entry per todo invoke schema; splitting the table buys nothing"
)]
fn todo_app_registry() -> Registry {
    let mut reg = Registry::new();
    let mut add_args = BTreeMap::new();
    add_args.insert("title".into(), arg("string", true));
    reg.insert(OpSchema {
        name: "todo.add".into(),
        kind: SchemaKind::Invoke,
        description: "Create a todo item from a title.".into(),
        effects: vec![Effect::Write],
        idempotent: false,
        verified: true,
        required: vec!["title".into()],
        args: Some(add_args),
        result: Some(json!({"id": "u64", "title": "string", "done": "bool"})),
        keywords: vec![
            "add".into(),
            "create".into(),
            "new".into(),
            "todo".into(),
            "task".into(),
        ],
    })
    .expect("built-in schema is valid");

    let mut id_args = BTreeMap::new();
    id_args.insert("id".into(), arg("integer", true));
    reg.insert(OpSchema {
        name: "todo.toggle".into(),
        kind: SchemaKind::Invoke,
        description: "Toggle a todo item's done state.".into(),
        effects: vec![Effect::Write],
        idempotent: false,
        verified: true,
        required: vec!["id".into()],
        args: Some(id_args.clone()),
        result: Some(json!({"id": "u64", "title": "string", "done": "bool"})),
        keywords: vec![
            "toggle".into(),
            "check".into(),
            "complete".into(),
            "todo".into(),
        ],
    })
    .expect("built-in schema is valid");

    reg.insert(OpSchema {
        name: "todo.delete".into(),
        kind: SchemaKind::Invoke,
        description: "Delete a todo item.".into(),
        effects: vec![Effect::Write],
        idempotent: false,
        verified: true,
        required: vec!["id".into()],
        args: Some(id_args),
        result: Some(json!({"id": "u64", "title": "string", "done": "bool"})),
        keywords: vec!["delete".into(), "remove".into(), "todo".into()],
    })
    .expect("built-in schema is valid");

    reg.insert(OpSchema {
        name: "todo.list".into(),
        kind: SchemaKind::Invoke,
        description: "List todo items.".into(),
        effects: vec![Effect::Read],
        idempotent: true,
        verified: true,
        required: vec![],
        args: Some(BTreeMap::new()),
        result: Some(json!([{"id": "u64", "title": "string", "done": "bool"}])),
        keywords: vec!["list".into(), "todos".into(), "items".into()],
    })
    .expect("built-in schema is valid");

    reg.insert(OpSchema {
        name: "todo.toggle_sidebar".into(),
        kind: SchemaKind::Invoke,
        description: "Toggle the nav sidebar (sets todo-nav visible).".into(),
        effects: vec![Effect::Write],
        idempotent: false,
        verified: true,
        required: vec![],
        args: Some(BTreeMap::new()),
        result: Some(json!({"sidebar_open": "bool"})),
        keywords: vec!["sidebar".into(), "nav".into()],
    })
    .expect("built-in schema is valid");

    for (name, description, keywords) in [
        (
            "todo-input",
            "Draft text field for a new todo.",
            &["input", "draft", "textbox"][..],
        ),
        (
            "todo-add",
            "Add button that commits the draft.",
            &["add", "button"],
        ),
        ("todo-list", "List of todo items.", &["list"]),
        (
            "todo-window",
            "Root window of the sample todo app.",
            &["window"],
        ),
    ] {
        reg.insert(OpSchema {
            name: name.into(),
            kind: SchemaKind::Id,
            description: description.into(),
            effects: vec![Effect::Write],
            idempotent: false,
            verified: true,
            required: vec![],
            args: None,
            result: None,
            keywords: keywords.iter().map(|s| (*s).to_string()).collect(),
        })
        .expect("built-in schema is valid");
    }

    reg
}

/// Demo registry: protocol ops + sample todo invoke/ids.
///
/// Other apps should ship JSON schemas; this in-process copy keeps unit
/// tests independent of `examples/schemas/todo.json`.
///
/// # Panics
/// Unreachable: the built-in schemas are validated at construction.
pub fn todo_registry() -> Registry {
    let mut reg = protocol_registry();
    reg.merge(todo_app_registry()).expect("todo schemas");
    reg
}

/// Load invoke/id (or extra protocol) schemas from a JSON file.
///
/// Accepts a top-level array or `{ "schemas": [ ... ] }`. Every row is
/// validated; unknown invoke names stay fail-closed at recipe validate.
///
/// # Errors
/// [`RecipeErrorCode::Io`] on read failure, [`RecipeErrorCode::InvalidSchema`]
/// on JSON or schema-validation failure.
pub fn load_schema_file(path: &Path) -> Result<Registry, RecipeError> {
    let invalid = |detail: &dyn std::fmt::Display| {
        err(
            RecipeErrorCode::InvalidSchema,
            format!("{}: {detail}", path.display()),
        )
    };
    let text = std::fs::read_to_string(path)
        .map_err(|e| err(RecipeErrorCode::Io, format!("{}: {e}", path.display())))?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| invalid(&e))?;
    let rows = if let Some(arr) = value.as_array() {
        arr.clone()
    } else if let Some(arr) = value.get("schemas").and_then(|v| v.as_array()) {
        arr.clone()
    } else {
        return Err(invalid(&"expected a JSON array or { \"schemas\": [...] }"));
    };
    let mut reg = Registry::new();
    for row in rows {
        let schema: OpSchema = serde_json::from_value(row).map_err(|e| invalid(&e))?;
        reg.insert(schema)?;
    }
    Ok(reg)
}

/// `protocol_registry()` plus files from `GPUI_AGENT_SCHEMA` and `paths`.
///
/// # Errors
/// As [`load_schema_file`], plus [`RecipeErrorCode::InvalidSchema`] on duplicates.
pub fn registry_from_schema_paths(paths: &[PathBuf]) -> Result<Registry, RecipeError> {
    let mut reg = protocol_registry();
    let mut all = Vec::new();
    if let Some(env) = std::env::var_os("GPUI_AGENT_SCHEMA") {
        all.extend(std::env::split_paths(&env));
    }
    all.extend(paths.iter().cloned());
    for path in all {
        if path.as_os_str().is_empty() {
            continue;
        }
        reg.merge(load_schema_file(&path)?)?;
    }
    Ok(reg)
}

/// Convert one host invoke-table row into the schema shape.
///
/// The mapping is lossless for everything the table declares: kind is
/// always `Invoke`, required names come from the argument specs, and
/// `args` is always `Some` — even empty — so the schema is closed
/// exactly like the table. `verified` is true because the app itself is
/// the source; result shapes and keywords stay unrepresented (the table
/// does not carry them), matching what a hand-written file may omit.
///
/// Three table shapes are refused rather than converted:
///
/// - a row naming a protocol op (`press`, `scroll`, … — the wire's own
///   `op` tags, see [`gpui_agent::protocol::PROTOCOL_OP_NAMES`]). Those
///   names are reserved whether or not this build's registry happens to
///   carry a row for them: invoke and protocol names share one namespace
///   in every consumer, and one name cannot describe both. A host doing
///   this has a naming bug — invokes belong in an app-prefixed namespace.
/// - a row repeating an argument name. At dispatch the host's check is
///   first-match, but the `BTreeMap` conversion below is last-wins, so
///   converting would validate against a different row than the host
///   dispatches on. A host doing this has a table bug.
/// - an embedded argument schema this build cannot compile. Conversion
///   must not write metadata that would fail only when a consumer later
///   validates the file.
///
/// # Errors
///
/// [`RecipeErrorCode::InvalidSchema`] naming the invoke and the shape
/// refused.
pub fn op_schema_from_invoke(spec: &InvokeSpec) -> Result<OpSchema, RecipeError> {
    if gpui_agent::protocol::is_protocol_op_name(&spec.name) {
        return Err(err(
            RecipeErrorCode::InvalidSchema,
            format!(
                "live invoke `{}` names the protocol op `{}`; rename the invoke into the app's own namespace (e.g. `app.{}`) — one name cannot describe both",
                spec.name, spec.name, spec.name
            ),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for arg in &spec.args {
        if !seen.insert(arg.name.as_str()) {
            return Err(err(
                RecipeErrorCode::InvalidSchema,
                format!(
                    "live invoke `{}` repeats the arg `{}`; the host dispatches first-match but a schema converts last-wins — one name cannot mean two arguments",
                    spec.name, arg.name
                ),
            ));
        }
    }
    let effects = spec
        .effects
        .iter()
        .map(|effect| match effect {
            InvokeEffect::Read => Effect::Read,
            InvokeEffect::Exit => Effect::Exit,
            // Write — and any effect this build does not know yet — is
            // not read-only: fail closed, like an empty effects list.
            _ => Effect::Write,
        })
        .collect();
    // A host table is metadata, not proof that its embedded schemas
    // compile: conversion/export must not write a file that fails only
    // when someone later validates it. The compile doubles as the cache
    // population, so a converted schema never recompiles per step either.
    let mut args = BTreeMap::new();
    for arg in &spec.args {
        let mut converted = ArgSchema {
            ty: arg.ty.as_str().to_string(),
            required: arg.required,
            schema: arg.schema.clone(),
            compiled: None,
        };
        if converted.schema.is_some()
            && let Err(error) = converted.compile_cache()
        {
            return Err(invalid_embedded_schema(&spec.name, &arg.name, &error));
        }
        args.insert(arg.name.clone(), converted);
    }
    let args: BTreeMap<String, ArgSchema> = args;
    Ok(OpSchema {
        name: spec.name.clone(),
        kind: SchemaKind::Invoke,
        description: spec.description.clone(),
        effects,
        idempotent: spec.idempotent,
        verified: true,
        required: spec
            .args
            .iter()
            .filter(|arg| arg.required)
            .map(|arg| arg.name.clone())
            .collect(),
        args: Some(args),
        result: None,
        keywords: Vec::new(),
    })
}

/// Convert a host invoke table into a registry of `Invoke` schemas.
///
/// Duplicate names are rejected rather than replaced: in a file they are
/// a merge error, and the generated file must not hide them either.
///
/// # Errors
/// [`RecipeErrorCode::InvalidSchema`] on a duplicate or invalid row, or
/// on a row conversion refuses (a protocol op's name, a repeated
/// argument — see [`op_schema_from_invoke`]).
pub fn registry_from_invoke_table(table: &[InvokeSpec]) -> Result<Registry, RecipeError> {
    let mut reg = Registry::new();
    for spec in table {
        if reg.get(&spec.name).is_some() {
            return Err(err(
                RecipeErrorCode::InvalidSchema,
                format!("duplicate schema `{}`", spec.name),
            ));
        }
        reg.insert(op_schema_from_invoke(spec)?)?;
    }
    Ok(reg)
}

/// Fetch the host's live invoke table through `client` and merge it
/// into `registry` with [`Registry::merge_live_table`].
///
/// This is the one composition the CLI and the MCP server both use, so
/// the fallback contract lives in exactly one place: a host without a
/// table (old, or declaring none — including a foreign host's successful
/// `{"invokes": []}`, a permitted empty-table representation) yields an
/// empty merge and validation is the files', exactly as before; a host
/// with a table is authoritative for the whole invoke namespace — every
/// row it names replaces the file's, and file-only `Invoke` rows are
/// pruned so validation cannot approve invokes the connected host's
/// gate would reject (see [`Registry::merge_live_table`]). The fetch
/// failing — the host unreachable, auth refused, the reply malformed —
/// is [`RecipeErrorCode::LiveSchema`], not a silent file fallback: the
/// caller asked for the live truth and a stale file must not stand in
/// for it.
///
/// # Errors
/// [`RecipeErrorCode::LiveSchema`] when the table cannot be read;
/// [`RecipeErrorCode::InvalidSchema`] when a read table cannot merge
/// (see [`Registry::merge_live_table`]).
pub fn merge_live_invokes(
    registry: &mut Registry,
    client: &mut gpui_agent::client::AgentClient,
) -> Result<usize, RecipeError> {
    let table = client.invoke_table().map_err(|e| {
        err(
            RecipeErrorCode::LiveSchema,
            format!("the host's live invoke table could not be read: {e}"),
        )
    })?;
    registry.merge_live_table(&table)
}

/// Export a host invoke table in the schema-file shape
/// (`{"schemas": […]}`) that [`load_schema_file`] reads.
///
/// The file is made, not written: a host that declares its invokes once
/// in the table regenerates this file instead of keeping a hand-written
/// copy in step. Merging the result with [`protocol_registry`] is the
/// caller's job, exactly as with a loaded file.
///
/// # Errors
///
/// [`RecipeErrorCode::InvalidSchema`] on a row conversion refuses (a
/// protocol op's name, a repeated argument — see
/// [`op_schema_from_invoke`]): exporting it would write a file that
/// misvalidates the very invoke it describes.
///
/// # Panics
///
/// Never in practice — [`crate::OpSchema`] always serializes — but the
/// conversion uses `expect` rather than a lossy fallback.
pub fn schema_file_json_from_invoke_table(
    table: &[InvokeSpec],
) -> Result<serde_json::Value, RecipeError> {
    let mut schemas = Vec::with_capacity(table.len());
    for spec in table {
        schemas
            .push(serde_json::to_value(op_schema_from_invoke(spec)?).expect("OpSchema serializes"));
    }
    Ok(json!({ "schemas": schemas }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_agent::invoke::{InvokeArg, InvokeArgType, InvokeEffect, InvokeSpec};

    fn sample_table() -> Vec<InvokeSpec> {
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
    fn op_schema_from_invoke_maps_every_declared_field() {
        let schema = op_schema_from_invoke(&sample_table()[0]).expect("valid row converts");
        assert_eq!(schema.name, "todo.add");
        assert_eq!(schema.kind, SchemaKind::Invoke);
        assert_eq!(schema.description, "Create a todo item from a title.");
        assert_eq!(schema.effects, vec![Effect::Write]);
        assert!(!schema.idempotent);
        assert!(schema.verified, "the app itself is the source");
        assert_eq!(schema.required, vec!["title".to_string()]);
        schema.validate().expect("converted schema is valid");
        let args = schema.args.expect("args always listed");
        assert_eq!(args.len(), 1);
        assert_eq!(args["title"].ty, "string");
        assert!(args["title"].required);
    }

    #[test]
    fn op_schema_from_invoke_closes_zero_arg_invokes() {
        let schema = op_schema_from_invoke(&sample_table()[1]).expect("valid row converts");
        assert_eq!(schema.effects, vec![Effect::Read]);
        assert!(schema.idempotent);
        assert_eq!(schema.required.len(), 0);
        // `Some({})`, not `None`: the table knows the invoke takes no
        // arguments, so an arg passed anyway is refused downstream.
        assert_eq!(schema.args, Some(BTreeMap::new()));
    }

    #[test]
    fn insert_and_conversion_populate_the_compiled_validator_cache() {
        use gpui_agent::invoke::{InvokeArg, InvokeArgType};

        // Conversion compiles once, into the cache: the converted schema
        // never needs the check-time fallback.
        let spec = InvokeSpec::new("x.save", "Save rows.").with_arg(
            InvokeArg::required("rows", InvokeArgType::Array).with_schema(json!({
                "type": "array",
                "items": {"type": "integer"},
            })),
        );
        let converted = op_schema_from_invoke(&spec).expect("converts");
        let spec = &converted.args.as_ref().expect("args")["rows"];
        assert!(
            spec.compiled.is_some(),
            "conversion must populate the compiled cache"
        );

        // Insertion compiles freshly, so even a cache that somehow lagged
        // its `schema` cannot survive into the registry.
        let mut reg = Registry::new();
        reg.insert(converted).expect("inserts");
        let cached = &reg
            .get("x.save")
            .expect("x.save")
            .args
            .as_ref()
            .expect("args")["rows"];
        let validator = cached.compiled_validator().expect("insert populates");
        assert!(validator.is_valid(&json!([1, 2])));
        assert!(!validator.is_valid(&json!(["x"])));

        // The cached compile is the bounded offline one: the same
        // backtracking budget as a fresh compile, not the engine default.
        let hostile = json!(format!("{}b", "a".repeat(35)));
        let mut schema = OpSchema::new("x.pat", SchemaKind::Invoke, "pattern fixture");
        schema.args = Some(BTreeMap::from([(
            "text".to_string(),
            ArgSchema::new("string").with_schema(json!({
                "type": "string",
                "pattern": r"^(a|aa)+\1$",
            })),
        )]));
        let mut reg = Registry::new();
        reg.insert(schema).expect("hostile pattern compiles");
        let cached = &reg
            .get("x.pat")
            .expect("x.pat")
            .args
            .as_ref()
            .expect("args")["text"];
        let err = cached
            .compiled_validator()
            .expect("cache")
            .validate(&hostile)
            .unwrap_err();
        assert!(
            err.to_string().contains("backtrack"),
            "the cached validator must be the bounded one: {err}"
        );
    }

    #[test]
    fn schema_file_json_roundtrips_through_load_schema_file() {
        let json =
            schema_file_json_from_invoke_table(&sample_table()).expect("valid table exports");
        let path = std::env::temp_dir().join(format!(
            "gpui-agent-exported-schema-{}.json",
            std::process::id()
        ));
        std::fs::write(&path, serde_json::to_string_pretty(&json).unwrap()).unwrap();
        let reg = load_schema_file(&path).expect("exported file must parse as a schema file");
        let _ = std::fs::remove_file(&path);
        let schema = reg.get("todo.add").expect("todo.add");
        assert_eq!(schema.required, vec!["title".to_string()]);
        assert_eq!(schema.args.as_ref().unwrap()["title"].ty, "string");
        assert!(reg.get("todo.list").expect("todo.list").idempotent);
    }

    #[test]
    fn registry_from_invoke_table_rejects_duplicates() {
        let mut table = sample_table();
        table.push(table[0].clone());
        let err = registry_from_invoke_table(&table).unwrap_err().to_string();
        assert!(err.contains("duplicate schema `todo.add`"), "{err}");
    }

    #[test]
    fn converted_registry_validates_recipes_like_the_handwritten_file() {
        let table = sample_table();
        let mut reg = protocol_registry();
        reg.merge(registry_from_invoke_table(&table).unwrap())
            .expect("no overlap with protocol names");

        let good = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.add", "args": {"title": "x"}}]
            }"#,
            "x",
            true,
        )
        .unwrap();
        crate::recipe::validate_recipe(&good, &reg).expect("valid args pass");

        for (args, detail) in [
            ("{}", "missing required arg `title`"),
            (r#"{"title": 5}"#, "must be string"),
            (r#"{"title": "x", "junk": 1}"#, "has no arg `junk`"),
        ] {
            let bad = crate::recipe::parse_recipe_source(
                &format!(
                    r#"{{"name": "x", "steps": [{{"id": "a", "op": "invoke", "name": "todo.add", "args": {args}}}]}}"#
                ),
                "x",
                true,
            )
            .unwrap();
            let err = crate::recipe::validate_recipe(&bad, &reg)
                .unwrap_err()
                .to_string();
            assert!(err.contains(detail), "{detail} not in {err}");
        }
    }

    #[test]
    fn todo_registry_has_verified_invoke_names() {
        let reg = todo_registry();
        assert!(reg.get("todo.add").unwrap().verified);
        assert_eq!(reg.get("todo.add").unwrap().effects, vec![Effect::Write]);
        assert!(reg.get("shutdown").unwrap().effects.contains(&Effect::Exit));
        assert!(reg.get("click").is_some());
        assert!(reg.get("keybinding").unwrap().verified);
        assert!(reg.get("keybindings").unwrap().idempotent);
        assert!(reg.get("wait_until").unwrap().idempotent);
        assert!(reg.get("assert").unwrap().idempotent);
        assert!(reg.get("screenshot").unwrap().idempotent);
        assert!(reg.get("todo-input").is_some());
    }

    #[test]
    fn fractional_ids_fail_invoke_validation() {
        // `todo.toggle` / `todo.delete` take an `integer` id — the items
        // are u64-keyed, so a fractional id is nonsense validation can
        // refuse before anything is dispatched.
        for id in ["1.5", "1.0"] {
            let recipe = crate::recipe::parse_recipe_source(
                &format!(
                    r#"{{"name": "x", "steps": [{{"id": "a", "op": "invoke", "name": "todo.toggle", "args": {{"id": {id}}}}}]}}"#
                ),
                "x",
                true,
            )
            .unwrap();
            let err = crate::recipe::validate_recipe(&recipe, &todo_registry())
                .unwrap_err()
                .to_string();
            assert!(err.contains("must be integer"), "{id}: {err}");
        }
        // …while a whole id still validates.
        let recipe = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.toggle", "args": {"id": 1}}]
            }"#,
            "x",
            true,
        )
        .unwrap();
        crate::recipe::validate_recipe(&recipe, &todo_registry()).expect("integer ids validate");
    }

    /// A hand-written file row for `todo.add` gone stale: the app renamed
    /// its argument to `title` and the file still says `titl`. The live
    /// table must replace it, not merge around it.
    fn stale_file_registry() -> Registry {
        let mut reg = protocol_registry();
        let mut args = BTreeMap::new();
        args.insert("titl".into(), arg("string", true));
        reg.insert(OpSchema {
            name: "todo.add".into(),
            kind: SchemaKind::Invoke,
            description: "stale copy".into(),
            effects: vec![Effect::Read], // wrong on purpose: the file drifted
            idempotent: true,
            verified: false,
            required: vec!["titl".into()],
            args: Some(args),
            result: None,
            keywords: vec!["stale".into()],
        })
        .expect("stale file row is itself valid");
        // An invoke the live table does not know: the file's own coverage,
        // pruned by a non-empty live merge because the host's gate would
        // reject it.
        reg.insert(OpSchema {
            name: "todo.legacy".into(),
            kind: SchemaKind::Invoke,
            description: "only in the file".into(),
            effects: vec![Effect::Write],
            idempotent: false,
            verified: false,
            required: vec![],
            args: Some(BTreeMap::new()),
            result: None,
            keywords: vec![],
        })
        .expect("file-only row is valid");
        // A stable-id row: never the table's business, always survives.
        reg.insert(OpSchema {
            name: "todo-input".into(),
            kind: SchemaKind::Id,
            description: "Draft text field for a new todo.".into(),
            effects: vec![Effect::Write],
            idempotent: false,
            verified: true,
            required: vec![],
            args: None,
            result: None,
            keywords: vec!["input".into()],
        })
        .expect("id row is valid");
        reg
    }

    #[test]
    fn merge_live_table_replaces_stale_file_rows_and_prunes_file_only_invokes() {
        let mut reg = stale_file_registry();
        let merged = reg.merge_live_table(&sample_table()).expect("merge");
        assert_eq!(merged, 2);

        // The live row wins every field the file drifted on.
        let add = reg.get("todo.add").expect("todo.add");
        assert_eq!(add.required, vec!["title".to_string()]);
        assert_eq!(add.effects, vec![Effect::Write]);
        assert!(!add.idempotent);
        assert!(add.verified, "the app itself is the source");
        assert_eq!(add.description, "Create a todo item from a title.");
        let recipe = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.add", "args": {"title": "x"}}]
            }"#,
            "x",
            true,
        )
        .unwrap();
        crate::recipe::validate_recipe(&recipe, &reg)
            .expect("the live args validate, not the stale file's");
        // …and the stale spelling is now refused, exactly as the app refuses it.
        let stale = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.add", "args": {"titl": "x"}}]
            }"#,
            "x",
            true,
        )
        .unwrap();
        let err = crate::recipe::validate_recipe(&stale, &reg)
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing required arg `title`"), "{err}");

        // Closed table: the file-only invoke the live table does not name
        // is pruned — the host's gate would reject it, so it must not
        // validate online. Non-invoke rows are not the table's business:
        // the id row and the protocol rows survive untouched.
        assert!(
            reg.get("todo.legacy").is_none(),
            "a file-only invoke is pruned by the closed live table"
        );
        assert_eq!(
            reg.get("todo-input").expect("id rows survive").kind,
            SchemaKind::Id
        );
        assert!(reg.get("click").is_some());
        assert!(reg.get("invokes").is_some());
        // After the merge the registry's invoke rows are exactly the
        // table's — no more, no less.
        let invokes: Vec<&str> = reg
            .iter()
            .filter(|schema| matches!(schema.kind, SchemaKind::Invoke))
            .map(|schema| schema.name.as_str())
            .collect();
        assert_eq!(invokes, ["todo.add", "todo.list"]);
    }

    #[test]
    fn pruned_file_only_invokes_no_longer_validate_online_but_ids_still_work() {
        let legacy_recipe = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.legacy"}]
            }"#,
            "x",
            true,
        )
        .unwrap();

        // Offline the file rules: the file-only invoke validates.
        let offline = stale_file_registry();
        crate::recipe::validate_recipe(&legacy_recipe, &offline)
            .expect("offline, the file-only invoke is the file's own coverage");

        // Online the host's table is the closed set: the same recipe now
        // fails exactly like a name the host never answered, because the
        // gate would reject it the same way.
        let mut online = stale_file_registry();
        online.merge_live_table(&sample_table()).expect("merge");
        let err = crate::recipe::validate_recipe(&legacy_recipe, &online)
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown invoke"), "{err}");
        assert!(err.contains("todo.legacy"), "{err}");

        // The id rows the file carries still work — they are click
        // targets, never the invoke table's business, so pruning never
        // touches them: same row, same kind, still resolvable by name.
        let id = online.get("todo-input").expect("id rows survive");
        assert_eq!(id.kind, SchemaKind::Id);
        assert_eq!(id.description, "Draft text field for a new todo.");
    }

    #[test]
    fn merge_live_table_prunes_a_multi_app_file_without_hard_failing() {
        // A broad schema file describing a second app must not become an
        // error because the connected host is not that app: the other
        // app's invoke rows are pruned, the merge itself succeeds.
        let mut reg = stale_file_registry();
        reg.insert(OpSchema {
            name: "other-app.act".into(),
            kind: SchemaKind::Invoke,
            description: "an invoke of a different app".into(),
            effects: vec![Effect::Write],
            idempotent: false,
            verified: false,
            required: vec![],
            args: Some(BTreeMap::new()),
            result: None,
            keywords: vec![],
        })
        .expect("multi-app file row is valid");
        let merged = reg.merge_live_table(&sample_table()).expect("merge");
        assert_eq!(merged, 2);
        assert!(
            reg.get("other-app.act").is_none(),
            "the other app's rows are pruned, not an error"
        );
    }

    #[test]
    fn merge_live_table_refuses_a_table_that_repeats_a_name() {
        let mut table = sample_table();
        table.push(table[0].clone());
        let mut reg = protocol_registry();
        let err = reg.merge_live_table(&table).unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidSchema);
        assert!(err.to_string().contains("repeats `todo.add`"), "{err}");
    }

    #[test]
    fn merge_live_table_refuses_collisions_with_protocol_and_id_kinds() {
        for (name, kind_word) in [("click", "protocol"), ("todo-input", "id")] {
            let table = vec![InvokeSpec::new(name, "badly named invoke")];
            let mut reg = todo_registry();
            let err = reg.merge_live_table(&table).unwrap_err();
            assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{name}");
            let text = err.to_string();
            assert!(text.contains(&format!("`{name}`")), "{text}");
            assert!(text.contains(kind_word), "{text}");
            // All-or-nothing: the failed merge changed nothing.
            assert_eq!(
                reg.get(name).expect("untouched").kind,
                if name == "click" {
                    SchemaKind::Protocol
                } else {
                    SchemaKind::Id
                }
            );
        }
    }

    #[test]
    fn live_table_refuses_protocol_op_names_the_registry_does_not_register() {
        // `press`, `scroll` and friends are wire ops without a row in
        // `protocol_registry`: the collision protection must come from
        // the wire's own op list, not from registration — an invoke
        // called `press` would otherwise merge cleanly and shadow (or
        // be shadowed by) the protocol op in every consumer.
        for name in [
            "press",
            "scroll",
            "events",
            "system",
            "paste",
            "viewport",
            "hover",
            "drag",
            "swipe",
            "long_press",
            "pinch",
            "blob",
        ] {
            assert!(
                protocol_registry().get(name).is_none(),
                "{name}: the fixture premise — unregistered but reserved"
            );
            // A valid row ahead of the bad one, so the all-or-nothing
            // property is exercised, not just the refusal.
            let table = vec![
                InvokeSpec::new("demo.ok", "a well-named invoke"),
                InvokeSpec::new(name, "badly named invoke"),
            ];

            let mut reg = protocol_registry();
            let err = reg.merge_live_table(&table).unwrap_err();
            assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{name}");
            let text = err.to_string();
            assert!(text.contains(&format!("`{name}`")), "{name}: {text}");
            assert!(text.contains("protocol op"), "{name}: {text}");
            assert!(
                reg.get("demo.ok").is_none() && reg.get(name).is_none(),
                "{name}: a rejected table merges nothing"
            );

            let err = registry_from_invoke_table(&table).unwrap_err();
            assert_eq!(err.code, RecipeErrorCode::InvalidSchema, "{name}");
            assert!(
                schema_file_json_from_invoke_table(&table).is_err(),
                "{name}: the export path refuses too"
            );
        }
        // The wire alias is reserved exactly like the canonical tags.
        let table = vec![InvokeSpec::new("keybinding.list", "badly named invoke")];
        assert!(registry_from_invoke_table(&table).is_err());
    }

    #[test]
    fn live_table_refuses_repeated_argument_names() {
        // The runtime check is first-match (`InvokeSpec::arg` finds the
        // first row) but the schema conversion keys args in a BTreeMap —
        // last-wins. A table row repeating a name would validate against
        // one argument while the host dispatches on the other, so every
        // conversion/export path refuses it instead of picking a winner.
        let spec = InvokeSpec::new("todo.add", "Create a todo item from a title.")
            .with_arg(InvokeArg::required("title", InvokeArgType::String))
            .with_arg(InvokeArg::optional("title", InvokeArgType::Integer));
        let err = op_schema_from_invoke(&spec).unwrap_err();
        assert_eq!(err.code, RecipeErrorCode::InvalidSchema);
        let text = err.to_string();
        assert!(text.contains("repeats the arg `title`"), "{text}");
        assert!(text.contains("`todo.add`"), "{text}");

        // A valid row ahead of the bad one: the refusal is all-or-nothing.
        let table = vec![InvokeSpec::new("demo.ok", "a well-named invoke"), spec];
        let mut reg = protocol_registry();
        assert!(reg.merge_live_table(&table).is_err());
        assert!(
            reg.get("demo.ok").is_none(),
            "a rejected table merges nothing"
        );
        assert!(registry_from_invoke_table(&table).is_err());
        assert!(schema_file_json_from_invoke_table(&table).is_err());
    }

    #[test]
    fn merge_live_table_is_all_or_nothing() {
        // One bad row late in the table must not keep the good early rows.
        let mut table = sample_table();
        table.push(InvokeSpec::new("click", "badly named invoke"));
        let mut reg = protocol_registry();
        assert!(reg.merge_live_table(&table).is_err());
        assert!(
            reg.get("todo.add").is_none(),
            "a rejected table merges no rows at all"
        );
    }

    #[test]
    fn merge_live_table_empty_is_a_no_op() {
        // The file-fallback path: a host without a table merges nothing
        // and nothing changes — validation is exactly the file's. In
        // particular the file-only invokes are NOT pruned: an empty table
        // is unchecked at the host's gate, so the files stay the only
        // schema source there is.
        let mut reg = todo_registry();
        let before: Vec<String> = reg.iter().map(|schema| schema.name.clone()).collect();
        assert_eq!(reg.merge_live_table(&[]).expect("empty merges"), 0);
        let after: Vec<String> = reg.iter().map(|schema| schema.name.clone()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn a_successful_empty_invokes_array_merges_as_no_rows() {
        // A foreign host may answer the `invokes` op successfully with
        // `{"invokes": []}` — a permitted representation of an empty
        // table. It merges exactly like the empty table it parses to: no
        // rows, no pruning, the files rule. (A conforming gpui-agent host
        // with nothing to declare refuses the op instead; both read as
        // the same fallback.)
        let parsed = InvokeSpec::table_from(Some(&json!({"invokes": []}))).expect("parses empty");
        assert_eq!(parsed, vec![]);
        let mut reg = todo_registry();
        let before: Vec<String> = reg.iter().map(|schema| schema.name.clone()).collect();
        assert_eq!(reg.merge_live_table(&parsed).expect("empty merges"), 0);
        let after: Vec<String> = reg.iter().map(|schema| schema.name.clone()).collect();
        assert_eq!(before, after, "an empty foreign table prunes nothing");
        // …and a file-only invoke still validates, exactly as offline.
        let recipe = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.add", "args": {"title": "x"}}]
            }"#,
            "x",
            true,
        )
        .unwrap();
        crate::recipe::validate_recipe(&recipe, &reg).expect("the files still rule");
    }

    #[test]
    fn insert_rejects_non_allowlisted_schema_name() {
        let mut reg = Registry::new();
        let err = reg
            .insert(OpSchema {
                name: "rm -rf".into(),
                kind: SchemaKind::Invoke,
                description: "no".into(),
                effects: vec![Effect::Write],
                idempotent: false,
                verified: false,
                required: vec![],
                args: None,
                result: None,
                keywords: vec![],
            })
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("alphanumeric") || err.contains("name"),
            "{err}"
        );
        assert!(reg.get("rm -rf").is_none());
    }

    #[test]
    fn recipe_rejects_unknown_invoke_with_protocol_only_registry() {
        let recipe = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.add", "args": {"title": "x"}}]
            }"#,
            "x",
            true,
        )
        .expect("built-in schema is valid");
        let err = crate::recipe::validate_recipe(&recipe, &protocol_registry())
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown invoke"), "{err}");
        assert!(err.contains("todo.add"), "{err}");
    }

    #[test]
    fn empty_registry_rejects_all_invoke() {
        let recipe = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.add", "args": {"title": "x"}}]
            }"#,
            "x",
            true,
        )
        .expect("built-in schema is valid");
        let err = crate::recipe::validate_recipe(&recipe, &Registry::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown invoke"), "{err}");
        assert!(err.contains("todo.add"), "{err}");
    }

    #[test]
    fn recipe_accepts_invoke_from_schema_file() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/schemas/todo.json");
        let mut reg = protocol_registry();
        reg.merge(load_schema_file(&path).expect("todo.json"))
            .expect("built-in schema is valid");
        let recipe = crate::recipe::parse_recipe_source(
            r#"{
                "name": "x",
                "steps": [{"id": "a", "op": "invoke", "name": "todo.add", "args": {"title": "x"}}]
            }"#,
            "x",
            true,
        )
        .expect("built-in schema is valid");
        crate::recipe::validate_recipe(&recipe, &reg).expect("schema file should allow todo.add");
        assert!(reg.get("todo.add").unwrap().verified);
    }
}
