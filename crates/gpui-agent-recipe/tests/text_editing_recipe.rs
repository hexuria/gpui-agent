//! Recipe-level text placement and failure coverage against the todo host.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_agent::client::AgentClient;
use gpui_agent::protocol::PlatformKind;
use gpui_agent::server::spawn_host;
use gpui_agent_recipe::{RunError, RunOptions, compile_plan, run_plan, todo_registry};
use todo_core::TodoStore;

fn spawn_todo() -> (AgentClient, Arc<std::sync::atomic::AtomicBool>) {
    let store = Arc::new(Mutex::new(TodoStore::new(PlatformKind::Headless)));
    let (addr, shutdown) =
        spawn_host("127.0.0.1:0".parse().expect("valid addr"), None, store).expect("bind");
    let client = AgentClient::connect(addr).with_timeout(Duration::from_secs(3));
    (client, shutdown)
}

fn compile_json(json: &str) -> gpui_agent_recipe::Plan {
    let recipe = gpui_agent_recipe::Recipe::from_json(json).expect("recipe parses");
    compile_plan(&recipe, &BTreeMap::new(), &todo_registry()).expect("recipe compiles")
}

#[test]
fn example_text_editing_recipe_passes_on_headless() {
    let json = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/recipes/todo-text-editing.json"),
    )
    .expect("example recipe");
    let plan = compile_json(&json);
    let (mut client, shutdown) = spawn_todo();
    let receipt = run_plan(&mut client, &plan, &RunOptions::new()).expect("run");
    assert!(receipt.ok, "{receipt:?}");
    shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn missing_ambiguous_and_out_of_range_placements_type_nothing() {
    let cases = [
        (
            r#"{"op":"type","target":"todo-input","text":"X","after":"z"}"#,
            "0 times",
        ),
        (
            r#"{"op":"type","target":"todo-input","text":"X","after":"a"}"#,
            "3 times; add --nth",
        ),
        (
            r#"{"op":"type","target":"todo-input","text":"X","after":"a","nth":4}"#,
            "--nth 4 is past the last occurrence",
        ),
        (
            r#"{"op":"replace","target":"todo-input","old":"z","new":"X"}"#,
            "0 times",
        ),
        (
            r#"{"op":"replace","target":"todo-input","old":"a","new":"X"}"#,
            "3 times; add --nth",
        ),
    ];
    for (op, expected) in cases {
        let mut failing: serde_json::Value = serde_json::from_str(op).expect("case op");
        failing["id"] = "fails".into();
        failing["needs"] = serde_json::json!(["seed"]);
        let document = serde_json::json!({
            "name": "negative",
            "steps": [
                {"id":"seed","op":"set_value","target":"todo-input","value":"banana"},
                failing,
            ]
        });
        let json = serde_json::to_string(&document).expect("json");
        let plan = compile_json(&json);
        let (mut client, shutdown) = spawn_todo();
        let error = run_plan(&mut client, &plan, &RunOptions::new()).expect_err("step must fail");
        let RunError::Step { error, .. } = error else {
            panic!("expected a step error, got {error:?}");
        };
        assert!(error.contains(expected), "{error:?} lacks {expected:?}");
        let snapshot = client.snapshot().expect("snapshot");
        let tree = snapshot.tree.expect("tree");
        let input = tree.find("todo-input").expect("input");
        assert_eq!(input.value.as_deref(), Some("banana"));
        shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
