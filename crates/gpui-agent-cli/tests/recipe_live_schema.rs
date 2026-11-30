//! Live invoke-table validation: `recipe validate` / `plan` / `run` read
//! the host's own table when a target is named, and stay offline when
//! none is. `nav.go` is the probe — it is in `TodoStore::invoke_table`
//! but deliberately not in `examples/schemas/todo.json`, so only a live
//! read can validate it.

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use common::{RuntimeRoot, Todo};
use gpui_agent::protocol::PlatformKind;
use gpui_agent::server::spawn_host;
use serde_json::Value;
use todo_core::TodoStore;

const TOKEN: &str = "live-schema-secret";

fn cli(runtime: &RuntimeRoot, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gpui-agent"))
        .args(args)
        .env("GPUI_AGENT_RUNTIME_DIR", runtime.path())
        .env_remove("GPUI_AGENT_SESSION")
        .env_remove("GPUI_AGENT_ADDR")
        .env_remove("GPUI_AGENT_CONNECT")
        .env_remove("GPUI_AGENT_TOKEN")
        .env_remove("GPUI_AGENT_SCHEMA")
        .env_remove("GPUI_AGENT_ALLOW_REMOTE")
        .output()
        .expect("spawn gpui-agent")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A tokenless todo host: validate/plan/resolve must not require a token
/// the host itself does not ask for.
struct Tokenless {
    addr: String,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
}

impl Tokenless {
    fn spawn() -> Self {
        let store = Arc::new(Mutex::new(TodoStore::new(PlatformKind::Headless)));
        let (addr, shutdown) =
            spawn_host("127.0.0.1:0".parse().expect("test fixture"), None, store).expect("bind");
        Self {
            addr: addr.to_string(),
            shutdown,
        }
    }
}

impl Drop for Tokenless {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Write `text` next to the test's runtime root and return the path.
fn write_file(dir: &Path, name: &str, text: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("test fixture");
    path
}

const NAV_GO_RECIPE: &str = r#"{
    "name": "nav",
    "steps": [
        {"id": "go", "op": "invoke", "name": "nav.go", "args": {"page": "settings"}}
    ]
}"#;

const TODO_ADD_RECIPE: &str = r#"{
    "name": "add",
    "params": ["title"],
    "steps": [
        {"id": "add", "op": "invoke", "name": "todo.add", "args": {"title": "$title"}}
    ]
}"#;

#[test]
fn validate_is_offline_without_a_target_even_when_a_host_runs() {
    let runtime = RuntimeRoot::new();
    let _live = Tokenless::spawn();
    let recipe = write_file(runtime.path(), "nav.json", NAV_GO_RECIPE);

    // No --addr/--connect/--session: nothing dials out, `nav.go` is not in
    // any file, so the recipe fails closed exactly as before this feature.
    let output = cli(
        &runtime,
        &["recipe", "validate", recipe.to_str().expect("utf-8 path")],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let envelope: Value = serde_json::from_str(&stdout(&output)).expect("envelope");
    assert_eq!(
        envelope["error_code"], "recipe_unknown_invoke",
        "{envelope}"
    );
}

#[test]
fn ambient_target_env_vars_do_not_turn_offline_validation_into_a_dial_out() {
    let runtime = RuntimeRoot::new();
    let recipe = write_file(runtime.path(), "nav.json", NAV_GO_RECIPE);

    // GPUI_AGENT_ADDR/CONNECT/SESSION are ambient shell state, sometimes
    // stale. Even pointing them at a dead port, a missing app and a
    // missing session, validate stays offline: the env vars are not an
    // explicit target, so nothing dials out and the recipe fails closed
    // on the file-only registry exactly as before.
    let output = Command::new(env!("CARGO_BIN_EXE_gpui-agent"))
        .args(["recipe", "validate", recipe.to_str().expect("utf-8 path")])
        .env("GPUI_AGENT_RUNTIME_DIR", runtime.path())
        .env("GPUI_AGENT_ADDR", "127.0.0.1:9")
        .env("GPUI_AGENT_CONNECT", "missing-app")
        .env("GPUI_AGENT_SESSION", "missing")
        .env_remove("GPUI_AGENT_TOKEN")
        .env_remove("GPUI_AGENT_SCHEMA")
        .env_remove("GPUI_AGENT_ALLOW_REMOTE")
        .output()
        .expect("spawn gpui-agent");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let envelope: Value = serde_json::from_str(&stdout(&output)).expect("envelope");
    assert_eq!(
        envelope["error_code"], "recipe_unknown_invoke",
        "{envelope}"
    );
}

#[test]
fn validate_reads_the_live_table_when_addr_is_supplied() {
    let runtime = RuntimeRoot::new();
    let live = Tokenless::spawn();
    let recipe = write_file(runtime.path(), "nav.json", NAV_GO_RECIPE);

    // No --schema anywhere: the host's own table is the whole source, and
    // no token is required — the host does not ask for one either.
    let output = cli(
        &runtime,
        &[
            "--addr",
            live.addr.as_str(),
            "recipe",
            "validate",
            recipe.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        output.status.success(),
        "live validate failed: {}",
        stderr(&output)
    );
    let out: Value = serde_json::from_str(&stdout(&output)).expect("validate json");
    assert_eq!(out["ok"], true, "{out}");
}

#[test]
fn validate_and_plan_share_the_live_read() {
    let runtime = RuntimeRoot::new();
    let live = Tokenless::spawn();
    let recipe = write_file(runtime.path(), "add.json", TODO_ADD_RECIPE);

    for args in [
        vec!["recipe", "validate", "RECIPE"],
        vec!["recipe", "plan", "RECIPE", "--set", "title=Milk"],
    ] {
        let args: Vec<&str> = args
            .into_iter()
            .map(|arg| {
                if arg == "RECIPE" {
                    recipe.to_str().expect("utf-8 path")
                } else {
                    arg
                }
            })
            .collect();
        let mut full: Vec<&str> = vec!["--addr", live.addr.as_str()];
        full.extend(args);
        let output = cli(&runtime, &full);
        assert!(
            output.status.success(),
            "{full:?} failed: {}",
            stderr(&output)
        );
    }
}

#[test]
fn validate_against_a_dead_host_is_live_schema_not_a_silent_file_fallback() {
    let runtime = RuntimeRoot::new();
    let recipe = write_file(runtime.path(), "nav.json", NAV_GO_RECIPE);

    // The user named a target: validating against stale files instead
    // would be exactly the drift this feature removes, so it is an error.
    let output = cli(
        &runtime,
        &[
            "--addr",
            "127.0.0.1:1",
            "recipe",
            "validate",
            recipe.to_str().expect("utf-8 path"),
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let envelope: Value = serde_json::from_str(&stdout(&output)).expect("envelope");
    assert_eq!(envelope["ok"], false, "{envelope}");
    assert_eq!(envelope["error_code"], "recipe_live_schema", "{envelope}");
}

#[test]
fn validate_against_a_token_host_without_a_token_surfaces_the_hosts_own_refusal() {
    let runtime = RuntimeRoot::new();
    let live = Todo::spawn(TOKEN);
    let recipe = write_file(runtime.path(), "nav.json", NAV_GO_RECIPE);
    let path = recipe.to_str().expect("utf-8 path").to_string();

    // The CLI does not require a token for validate — but this host does,
    // and its own auth refusal is what surfaces.
    let refused = cli(
        &runtime,
        &["--addr", live.addr.as_str(), "recipe", "validate", &path],
    );
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let envelope: Value = serde_json::from_str(&stdout(&refused)).expect("envelope");
    assert_eq!(envelope["error_code"], "recipe_live_schema", "{envelope}");

    // With the token the same command validates.
    let ok = cli(
        &runtime,
        &[
            "--addr",
            live.addr.as_str(),
            "--token",
            TOKEN,
            "recipe",
            "validate",
            &path,
        ],
    );
    assert!(ok.status.success(), "{}", stderr(&ok));
}

#[test]
fn a_stale_file_row_does_not_override_the_live_host() {
    let runtime = RuntimeRoot::new();
    let live = Tokenless::spawn();

    // The hand-written file drifted: it says `todo.add` takes `titl`.
    let stale_schema = write_file(
        runtime.path(),
        "stale.json",
        r#"{"schemas": [{
            "name": "todo.add",
            "kind": "invoke",
            "description": "stale copy",
            "effects": ["write"],
            "required": ["titl"],
            "args": {"titl": {"type": "string", "required": true}}
        }]}"#,
    );
    let recipe = write_file(runtime.path(), "add.json", TODO_ADD_RECIPE);
    let recipe = recipe.to_str().expect("utf-8 path").to_string();
    let schema = stale_schema.to_str().expect("utf-8 path").to_string();

    // Offline, the stale file rules and the good recipe is refused.
    let offline = cli(
        &runtime,
        &["recipe", "validate", &recipe, "--schema", &schema],
    );
    assert_eq!(offline.status.code(), Some(1), "{offline:?}");

    // Live, the host's table replaces the same-name file row: the recipe
    // the app would actually take now validates.
    let online = cli(
        &runtime,
        &[
            "--addr",
            live.addr.as_str(),
            "recipe",
            "validate",
            &recipe,
            "--schema",
            &schema,
        ],
    );
    assert!(
        online.status.success(),
        "live table must win over the stale file: {}",
        stderr(&online)
    );

    // And the stale spelling is refused, exactly as the app refuses it.
    let stale_recipe = write_file(
        runtime.path(),
        "stale-recipe.json",
        r#"{
            "name": "add",
            "steps": [
                {"id": "add", "op": "invoke", "name": "todo.add", "args": {"titl": "Milk"}}
            ]
        }"#,
    );
    let online_stale = cli(
        &runtime,
        &[
            "--addr",
            live.addr.as_str(),
            "recipe",
            "validate",
            stale_recipe.to_str().expect("utf-8 path"),
            "--schema",
            &schema,
        ],
    );
    assert_eq!(online_stale.status.code(), Some(1), "{online_stale:?}");
    let envelope: Value = serde_json::from_str(&stdout(&online_stale)).expect("envelope");
    assert_eq!(envelope["error_code"], "recipe_invalid_args", "{envelope}");
}

#[test]
fn file_only_invokes_survive_the_merge() {
    let runtime = RuntimeRoot::new();
    let live = Tokenless::spawn();

    // `todo.legacy` is in no live table; the file is the only source and
    // unrelated rows are not the merge's business.
    let schema = write_file(
        runtime.path(),
        "legacy.json",
        r#"{"schemas": [{
            "name": "todo.legacy",
            "kind": "invoke",
            "description": "only in the file",
            "effects": ["write"],
            "args": {}
        }]}"#,
    );
    let recipe = write_file(
        runtime.path(),
        "legacy-recipe.json",
        r#"{
            "name": "legacy",
            "steps": [
                {"id": "x", "op": "invoke", "name": "todo.legacy"}
            ]
        }"#,
    );
    let output = cli(
        &runtime,
        &[
            "--addr",
            live.addr.as_str(),
            "recipe",
            "validate",
            recipe.to_str().expect("utf-8 path"),
            "--schema",
            schema.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        output.status.success(),
        "file-only rows must survive: {}",
        stderr(&output)
    );
}

#[test]
fn run_merges_the_live_table_without_any_schema_file() {
    let runtime = RuntimeRoot::new();
    let live = Todo::spawn(TOKEN);
    let recipe = write_file(runtime.path(), "nav.json", NAV_GO_RECIPE);

    // `nav.go` is in no committed schema file: this run validates,
    // compiles and executes on the host's own table alone.
    let output = cli(
        &runtime,
        &[
            "--addr",
            live.addr.as_str(),
            "--token",
            TOKEN,
            "recipe",
            "run",
            recipe.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        output.status.success(),
        "live run failed: {}",
        stderr(&output)
    );
    let receipt: Value = serde_json::from_str(&stdout(&output)).expect("receipt");
    assert_eq!(receipt["ok"], true, "{receipt}");
    assert_eq!(
        live.done_titles(),
        Vec::<String>::new(),
        "nav.go writes no todos"
    );
}

#[test]
fn session_targets_read_the_live_table_too() {
    let runtime = RuntimeRoot::new();
    let live = Todo::spawn(TOKEN);
    let recipe = write_file(runtime.path(), "nav.json", NAV_GO_RECIPE);

    let attached = cli(
        &runtime,
        &["--session", "s", "--token", TOKEN, "attach", &live.addr],
    );
    assert!(
        attached.status.success(),
        "attach failed: {}",
        stderr(&attached)
    );

    // The session carries the address and the token; routing through it
    // is the same live validation.
    let output = cli(
        &runtime,
        &[
            "--session",
            "s",
            "recipe",
            "validate",
            recipe.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        output.status.success(),
        "session validate failed: {}",
        stderr(&output)
    );
    let out: Value = serde_json::from_str(&stdout(&output)).expect("validate json");
    assert_eq!(out["ok"], true, "{out}");
}

#[test]
fn mcp_recipe_validate_reads_the_live_table() {
    let runtime = RuntimeRoot::new();
    let live = Todo::spawn(TOKEN);
    let mut child = Command::new(env!("CARGO_BIN_EXE_gpui-agent"))
        .args(["--addr", live.addr.as_str(), "--token", TOKEN, "mcp"])
        .env("GPUI_AGENT_RUNTIME_DIR", runtime.path())
        .env_remove("GPUI_AGENT_SCHEMA")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        // The recipe rides inside one NDJSON line, so it is the compact
        // spelling, not the pretty fixture the CLI file tests use.
        let compact: Value = serde_json::from_str(NAV_GO_RECIPE).expect("test fixture");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"recipe_validate","arguments":{{"recipe":{compact}}}}}}}"#
        )
        .expect("write call");
        stdin.flush().ok();
    }
    let output = child.wait_with_output().expect("mcp exit");
    let reply_line = stdout(&output)
        .lines()
        .next()
        .expect("one reply")
        .to_string();
    let reply: Value = serde_json::from_str(&reply_line).expect("json-rpc line");
    assert!(
        reply["result"].get("isError").is_none(),
        "nav.go must validate against the live table: {reply}"
    );
    let text: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["ok"], true, "{text}");
}
