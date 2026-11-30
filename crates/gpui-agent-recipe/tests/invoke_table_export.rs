//! The todo invoke table, exported as a schema registry and file.
//!
//! The table in `todo-core` is the single declaration; these tests pin
//! what the conversion hands the recipe layer: exact parity with the
//! invoke rows of the hand-written `examples/schemas/todo.json` — every
//! live row in the file, no phantom file invoke — and a live `invokes`
//! answer that validates recipes end to end.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_agent::client::AgentClient;
use gpui_agent::invoke::{InvokeArg, InvokeArgType, InvokeEffect, InvokeSpec};
use gpui_agent::protocol::{Op, PlatformKind};
use gpui_agent::server::spawn_host;
use gpui_agent_recipe::{
    compile_plan, load_schema_file, op_schema_from_invoke, parse_recipe_source, protocol_registry,
    registry_from_invoke_table, schema_file_json_from_invoke_table, validate_recipe,
};
use todo_core::TodoStore;

fn todo_json_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/schemas/todo.json")
}

#[test]
fn exported_rows_and_the_handwritten_file_are_exactly_the_live_table() {
    let handwritten = load_schema_file(&todo_json_path()).expect("todo.json parses");
    let table = TodoStore::invoke_table();

    // Every live row is in the file, field for field — nothing the host
    // answers is missing or drifted in the offline copy. (The table does
    // not carry `verified`/`result`/`keywords`, so those stay the file's
    // own enrichment and are not compared.)
    for spec in &table {
        let file_row = handwritten
            .get(&spec.name)
            .unwrap_or_else(|| panic!("{} is answered live but missing from todo.json", spec.name));
        let exported = op_schema_from_invoke(spec).expect("todo table rows convert");
        assert_eq!(exported.name, file_row.name, "{}", spec.name);
        assert_eq!(exported.kind, file_row.kind, "{}", spec.name);
        assert_eq!(exported.description, file_row.description, "{}", spec.name);
        assert_eq!(exported.effects, file_row.effects, "{}", spec.name);
        assert_eq!(exported.idempotent, file_row.idempotent, "{}", spec.name);
        assert_eq!(exported.required, file_row.required, "{}", spec.name);
        assert_eq!(exported.args, file_row.args, "{}", spec.name);
    }

    // …and the other direction: no file invoke is a phantom the host
    // does not answer. Together with the loop above the file's invoke
    // rows and the live table are the same set — exact parity, not
    // intersection. `id` rows are the file's own business (the table
    // only ever describes invokes) and are excluded.
    let live: std::collections::BTreeSet<&str> =
        table.iter().map(|spec| spec.name.as_str()).collect();
    let file_invokes: Vec<&str> = handwritten
        .iter()
        .filter(|row| matches!(row.kind, gpui_agent_recipe::SchemaKind::Invoke))
        .map(|row| row.name.as_str())
        .collect();
    for name in &file_invokes {
        assert!(
            live.contains(name),
            "todo.json names `{name}` but the host does not answer it live"
        );
    }
    assert_eq!(
        file_invokes.len(),
        live.len(),
        "the file's invoke rows and the live table must be the same set"
    );
}

#[test]
fn exported_file_is_exactly_the_invokes_the_host_answers() {
    let table = TodoStore::invoke_table();
    let json = schema_file_json_from_invoke_table(&table).expect("the todo table exports");
    let rows = json["schemas"].as_array().expect("schemas array");
    let names: Vec<&str> = rows
        .iter()
        .map(|row| row["name"].as_str().expect("name"))
        .collect();
    // Not containment: the export is the table, in declaration order —
    // no missing row, no extra row.
    assert_eq!(
        names,
        [
            "todo.add",
            "todo.toggle",
            "todo.delete",
            "todo.list",
            "nav.go",
            "todo.toggle_sidebar",
        ]
    );
    // The exported shape is the closed-args form: even zero-arg invokes
    // write `args` so a passed arg is refused downstream.
    let list = rows.iter().find(|row| row["name"] == "todo.list").unwrap();
    assert_eq!(list["args"], serde_json::json!({}));
    assert_eq!(list["effects"], serde_json::json!(["read"]));
    assert_eq!(list["idempotent"], true);
    // No schema materializes where a row did not declare one: files and
    // wire rows without embedded schemas keep their previous shape.
    assert!(
        rows.iter()
            .flat_map(|row| row["args"].as_object().into_iter().flatten())
            .all(|(_, arg)| !arg.as_object().expect("arg row").contains_key("schema")),
        "absent embedded schemas must remain absent"
    );
}

fn embedded_schema_table() -> Vec<InvokeSpec> {
    vec![
        InvokeSpec::new("x.save", "Save rows.")
            .with_effects(vec![InvokeEffect::Write])
            .with_arg(
                InvokeArg::required("rows", InvokeArgType::Array).with_schema(serde_json::json!({
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {"id": {"type": "integer"}},
                        "required": ["id"],
                        "additionalProperties": false,
                    },
                })),
            ),
    ]
}

#[test]
fn conversion_and_export_roundtrip_embedded_schemas() {
    let table = embedded_schema_table();
    let embedded = table[0].args[0].schema.clone().expect("fixture schema");

    let converted = op_schema_from_invoke(&table[0]).expect("valid schema converts");
    assert_eq!(
        converted.args.as_ref().expect("args")["rows"]
            .schema
            .as_ref(),
        Some(&embedded)
    );

    let exported = schema_file_json_from_invoke_table(&table).expect("valid table exports");
    assert_eq!(exported["schemas"][0]["args"]["rows"]["schema"], embedded);
    let path = std::env::temp_dir().join(format!(
        "gpui-agent-embedded-export-{}.json",
        std::process::id()
    ));
    std::fs::write(&path, exported.to_string()).expect("write exported schema");
    let loaded = load_schema_file(&path).expect("exported embedded schema loads");
    let _ = std::fs::remove_file(&path);
    assert_eq!(
        loaded
            .get("x.save")
            .expect("x.save")
            .args
            .as_ref()
            .expect("args")["rows"]
            .schema
            .as_ref(),
        Some(&embedded)
    );

    let registry = registry_from_invoke_table(&table).expect("table converts to a registry");
    assert_eq!(
        registry
            .get("x.save")
            .expect("x.save")
            .args
            .as_ref()
            .expect("args")["rows"]
            .schema
            .as_ref(),
        Some(&embedded)
    );
}

#[test]
fn conversion_and_export_reject_embedded_schemas_that_do_not_compile() {
    let mut table = embedded_schema_table();
    table[0].args[0].schema = Some(serde_json::json!({"type": "strng"}));
    for err in [
        op_schema_from_invoke(&table[0]).unwrap_err(),
        registry_from_invoke_table(&table).unwrap_err(),
        schema_file_json_from_invoke_table(&table).unwrap_err(),
    ] {
        assert_eq!(
            err.code,
            gpui_agent_recipe::RecipeErrorCode::InvalidSchema,
            "{err}"
        );
        assert!(
            err.to_string().contains("invalid embedded JSON Schema"),
            "{err}"
        );
    }
}

#[test]
fn live_invokes_answer_converts_into_a_registry_that_validates_recipes() {
    let store = Arc::new(Mutex::new(TodoStore::new(PlatformKind::Headless)));
    let (addr, shutdown) =
        spawn_host("127.0.0.1:0".parse().expect("valid addr"), None, store).expect("bind");
    let mut client = AgentClient::connect(addr).with_timeout(Duration::from_secs(3));

    // Capability gating over the wire: the feature is listed, the op answers.
    let hello = client.rpc(Op::Hello).expect("hello");
    let info = hello.hello.expect("hello info");
    assert!(
        info.features.iter().any(|f| f == "invokes"),
        "{:?}",
        info.features
    );

    let resp = client.rpc(Op::Invokes).expect("invokes roundtrip");
    assert!(resp.ok, "{resp:?}");
    let table = InvokeSpec::table_from(resp.result.as_ref()).expect("parse table");
    assert_eq!(table, TodoStore::invoke_table());

    // The registry a live table converts into validates a recipe the
    // hand-written file also validates — no file involved.
    let mut registry = protocol_registry();
    registry
        .merge(registry_from_invoke_table(&table).expect("convert"))
        .expect("no overlap");
    let recipe = parse_recipe_source(
        r#"{
            "name": "crud",
            "steps": [
                {"id": "add", "op": "invoke", "name": "todo.add", "args": {"title": "Milk"}},
                {"id": "list", "op": "invoke", "name": "todo.list", "needs": ["add"]}
            ]
        }"#,
        "crud",
        true,
    )
    .expect("parse");
    validate_recipe(&recipe, &registry).expect("live-table registry validates the recipe");
    compile_plan(&recipe, &BTreeMap::new(), &registry).expect("plan compiles");

    shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn client_invoke_table_is_the_ergonomic_read() {
    let store = Arc::new(Mutex::new(TodoStore::new(PlatformKind::Headless)));
    let (addr, shutdown) =
        spawn_host("127.0.0.1:0".parse().expect("valid addr"), None, store).expect("bind");
    let mut client = AgentClient::connect(addr).with_timeout(Duration::from_secs(3));

    let table = client.invoke_table().expect("live table");
    assert_eq!(table, TodoStore::invoke_table());

    shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// A minimal host whose table carries an embedded schema, used to prove
/// the metadata survives the real `invokes` wire roundtrip.
struct EmbeddedSchemaHost;

impl gpui_agent::AgentHost for EmbeddedSchemaHost {
    fn hello(&self) -> gpui_agent::HelloInfo {
        gpui_agent::HelloInfo {
            protocol: gpui_agent::PROTOCOL_VERSION,
            framework: None,
            device: None,
            app: "embedded-schema".into(),
            platform: PlatformKind::Headless,
            os: "test".into(),
            ready: true,
            deliveries: vec![],
            auth: gpui_agent::HelloAuth::None,
            bundle_id: None,
            executable: None,
            features: vec![],
        }
    }

    fn snapshot(&self) -> gpui_agent::UiTree {
        gpui_agent::UiTree {
            app: "embedded-schema".into(),
            platform: PlatformKind::Headless,
            ready: true,
            nodes: vec![gpui_agent::UiNode::new("w", "window", "w")],
            rev: None,
        }
    }

    fn dispatch(&mut self, _op: &Op) -> Result<gpui_agent::dispatch::DispatchResult, String> {
        Err("unsupported".into())
    }

    fn invokes(&self) -> Vec<InvokeSpec> {
        embedded_schema_table()
    }
}

#[test]
fn embedded_schema_survives_the_live_wire_roundtrip_and_validates() {
    let store = Arc::new(Mutex::new(EmbeddedSchemaHost));
    let (addr, shutdown) =
        spawn_host("127.0.0.1:0".parse().expect("valid addr"), None, store).expect("bind");
    let mut client = AgentClient::connect(addr).with_timeout(Duration::from_secs(3));

    let table = client.invoke_table().expect("live table");
    assert_eq!(table, embedded_schema_table());
    assert!(table[0].args[0].schema.is_some());

    let mut registry = protocol_registry();
    gpui_agent_recipe::merge_live_invokes(&mut registry, &mut client).expect("live table merges");
    let good = parse_recipe_source(
        r#"{"name":"x","steps":[{"id":"a","op":"invoke","name":"x.save","args":{"rows":[{"id":1}]}}]}"#,
        "x",
        true,
    )
    .expect("parse");
    validate_recipe(&good, &registry).expect("valid nested rows validate live");
    let bad = parse_recipe_source(
        r#"{"name":"x","steps":[{"id":"a","op":"invoke","name":"x.save","args":{"rows":[{"id":"x"}]}}]}"#,
        "x",
        true,
    )
    .expect("parse");
    let err = validate_recipe(&bad, &registry).unwrap_err();
    assert_eq!(
        err.code,
        gpui_agent_recipe::RecipeErrorCode::InvalidArgs,
        "{err}"
    );

    shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// A host without a table: the default `AgentHost::invokes` is empty, so
/// the op reads exactly like one a pre-feature host would refuse.
struct Tableless;

impl gpui_agent::AgentHost for Tableless {
    fn hello(&self) -> gpui_agent::HelloInfo {
        gpui_agent::HelloInfo {
            protocol: gpui_agent::PROTOCOL_VERSION,
            framework: None,
            device: None,
            app: "tableless".into(),
            platform: PlatformKind::Headless,
            os: "test".into(),
            ready: true,
            deliveries: vec![],
            auth: gpui_agent::HelloAuth::None,
            bundle_id: None,
            executable: None,
            features: vec![],
        }
    }

    fn snapshot(&self) -> gpui_agent::UiTree {
        gpui_agent::UiTree {
            app: "tableless".into(),
            platform: PlatformKind::Headless,
            ready: true,
            nodes: vec![gpui_agent::UiNode::new("w", "window", "w")],
            rev: None,
        }
    }

    fn dispatch(&mut self, _op: &Op) -> Result<gpui_agent::dispatch::DispatchResult, String> {
        Err("unsupported".into())
    }
}

#[test]
fn client_invoke_table_on_a_tableless_host_is_empty_not_an_error() {
    let store = Arc::new(Mutex::new(Tableless));
    let (addr, shutdown) =
        spawn_host("127.0.0.1:0".parse().expect("valid addr"), None, store).expect("bind");
    let mut client = AgentClient::connect(addr).with_timeout(Duration::from_secs(3));

    // The fallback contract: callers fall back to schema files without
    // caring whether the host is old or simply declares nothing.
    assert_eq!(client.invoke_table().expect("empty table"), vec![]);
    // `merge_live_invokes` of that empty table is a no-op: the files rule.
    let mut registry = protocol_registry();
    gpui_agent_recipe::merge_live_invokes(&mut registry, &mut client).expect("merge empty");
    assert!(registry.get("todo.add").is_none());

    shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn merge_live_invokes_surfaces_transport_failure_as_live_schema() {
    // Nothing listens here: the helper must not fall back to files — the
    // caller asked for the live truth and the error says so.
    let mut client = AgentClient::connect("127.0.0.1:1".parse().expect("valid addr"))
        .with_timeout(Duration::from_millis(200));
    let mut registry = protocol_registry();
    let err = gpui_agent_recipe::merge_live_invokes(&mut registry, &mut client).unwrap_err();
    assert_eq!(
        err.code,
        gpui_agent_recipe::RecipeErrorCode::LiveSchema,
        "{err}"
    );
}
