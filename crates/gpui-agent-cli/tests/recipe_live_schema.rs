//! Live invoke-table validation: `recipe validate` / `plan` / `run` read
//! the host's own table when a target is named, and stay offline when
//! none is. The probe is `probe.echo` — an invoke the probe host answers
//! but no schema file anywhere declares, so only a live read can
//! validate it. (`nav.go` was the probe until it joined
//! `examples/schemas/todo.json` when the file came to exact parity with
//! the live table; a row a file can name no longer proves the read was
//! live.)

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use common::RuntimeRoot;
use gpui_agent::dispatch::DispatchResult;
use gpui_agent::invoke::{InvokeArg, InvokeArgType, InvokeEffect, InvokeSpec};
use gpui_agent::protocol::{Op, PlatformKind};
use gpui_agent::server::spawn_host;
use gpui_agent::{AgentHost, KeybindingInfo};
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

const PROBE_NAME: &str = "probe.echo";

/// A todo host whose table carries one invoke no schema file anywhere
/// declares. Every other op delegates to the wrapped store, so the host
/// is the real todo host plus exactly one live-only row — the probe the
/// offline/online contrast in this file is proven with.
struct ProbeHost {
    store: TodoStore,
}

impl ProbeHost {
    fn table() -> Vec<InvokeSpec> {
        let mut table = TodoStore::invoke_table();
        table.push(
            InvokeSpec::new(PROBE_NAME, "Echo the note back (live-only test probe).")
                .with_effects(vec![InvokeEffect::Read])
                .idempotent()
                .with_arg(InvokeArg::required("note", InvokeArgType::String)),
        );
        table
    }
}

impl AgentHost for ProbeHost {
    fn hello(&self) -> gpui_agent::HelloInfo {
        self.store.hello()
    }

    fn snapshot(&self) -> gpui_agent::UiTree {
        self.store.snapshot()
    }

    fn revision(&self) -> Option<u64> {
        self.store.revision()
    }

    fn event_ring(&self) -> Option<&gpui_agent::event::EventRing> {
        self.store.event_ring()
    }

    fn keybindings(&self) -> Vec<KeybindingInfo> {
        self.store.keybindings()
    }

    fn invokes(&self) -> Vec<InvokeSpec> {
        Self::table()
    }

    fn is_app_focused(&self) -> bool {
        self.store.is_app_focused()
    }

    fn dispatch(&mut self, op: &Op) -> Result<DispatchResult, String> {
        if let Op::Invoke { name, args } = op {
            if name == PROBE_NAME {
                let note = args
                    .get("note")
                    .and_then(|value| value.as_str())
                    .ok_or("probe.echo requires args.note")?;
                return Ok(DispatchResult::json(serde_json::json!({ "echo": note })));
            }
        }
        self.store.dispatch(op)
    }
}

/// A spawned probe host; `token` is the HMAC secret when `Some`, so both
/// the tokenless and the token-requiring shapes come from one fixture.
struct Probe {
    addr: String,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    host: Arc<Mutex<ProbeHost>>,
}

impl Probe {
    fn spawn(token: Option<&str>) -> Self {
        let host = Arc::new(Mutex::new(ProbeHost {
            store: TodoStore::new(PlatformKind::Headless),
        }));
        let (addr, shutdown) = spawn_host(
            "127.0.0.1:0".parse().expect("test fixture"),
            token.map(str::to_owned),
            Arc::clone(&host),
        )
        .expect("bind");
        Self {
            addr: addr.to_string(),
            shutdown,
            host,
        }
    }

    fn done_titles(&self) -> Vec<String> {
        self.host
            .lock()
            .expect("test fixture")
            .store
            .items()
            .iter()
            .filter(|item| item.done)
            .map(|item| item.title.clone())
            .collect()
    }
}

impl Drop for Probe {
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

const PROBE_RECIPE: &str = r#"{
    "name": "probe",
    "steps": [
        {"id": "echo", "op": "invoke", "name": "probe.echo", "args": {"note": "hi"}}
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
    let _live = Probe::spawn(None);
    let recipe = write_file(runtime.path(), "probe.json", PROBE_RECIPE);

    // No --addr/--connect/--session: nothing dials out, `probe.echo` is in
    // no file, so the recipe fails closed exactly as before this feature —
    // even though the host that would answer it is right there.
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
    let recipe = write_file(runtime.path(), "probe.json", PROBE_RECIPE);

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
    let live = Probe::spawn(None);
    let recipe = write_file(runtime.path(), "probe.json", PROBE_RECIPE);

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
    let live = Probe::spawn(None);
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
    let recipe = write_file(runtime.path(), "probe.json", PROBE_RECIPE);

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
    let live = Probe::spawn(Some(TOKEN));
    let recipe = write_file(runtime.path(), "probe.json", PROBE_RECIPE);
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
    let live = Probe::spawn(None);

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
fn file_only_invokes_are_pruned_online_and_survive_offline() {
    let runtime = RuntimeRoot::new();
    let live = Probe::spawn(None);

    // `todo.legacy` is in no live table: the connected host's gate would
    // reject it, so validating it online would approve a recipe that
    // cannot run. The non-empty live table is the closed set of invokes
    // and the file-only row is pruned out of validation.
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
    let recipe = recipe.to_str().expect("utf-8 path").to_string();
    let schema = schema.to_str().expect("utf-8 path").to_string();

    // Offline the file is the only source there is: the recipe validates.
    let offline = cli(
        &runtime,
        &["recipe", "validate", &recipe, "--schema", &schema],
    );
    assert!(
        offline.status.success(),
        "offline, the file-only invoke is the file's own coverage: {}",
        stderr(&offline)
    );

    // Online the same recipe fails exactly like a name the host never
    // answered — which is what the gate would say at run time.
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
    assert_eq!(online.status.code(), Some(1), "{online:?}");
    let envelope: Value = serde_json::from_str(&stdout(&online)).expect("envelope");
    assert_eq!(
        envelope["error_code"], "recipe_unknown_invoke",
        "the pruned file-only invoke must not validate online: {envelope}"
    );
}

#[test]
fn run_merges_the_live_table_without_any_schema_file() {
    let runtime = RuntimeRoot::new();
    let live = Probe::spawn(Some(TOKEN));
    let recipe = write_file(runtime.path(), "probe.json", PROBE_RECIPE);

    // `probe.echo` is in no schema file anywhere: this run validates,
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
        "probe.echo writes no todos"
    );
}

#[test]
fn session_targets_read_the_live_table_too() {
    let runtime = RuntimeRoot::new();
    let live = Probe::spawn(Some(TOKEN));
    let recipe = write_file(runtime.path(), "probe.json", PROBE_RECIPE);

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
    let live = Probe::spawn(Some(TOKEN));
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
        let compact: Value = serde_json::from_str(PROBE_RECIPE).expect("test fixture");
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
        "probe.echo must validate against the live table: {reply}"
    );
    let text: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["ok"], true, "{text}");
}

/// Invoke names carried by a printed `recipe schema` document: one branch
/// per invoke the registry behind the command knew.
fn schema_invoke_names(schema: &Value) -> Vec<&str> {
    schema["$defs"]["step"]["oneOf"]
        .as_array()
        .expect("step variants")
        .iter()
        .filter(|branch| branch["properties"]["op"]["const"] == "invoke")
        .map(|branch| {
            branch["properties"]["name"]["const"]
                .as_str()
                .expect("every generated invoke branch pins its name")
        })
        .collect()
}

#[test]
fn schema_is_offline_without_a_target() {
    let runtime = RuntimeRoot::new();
    let _live = Probe::spawn(None);

    // No --addr/--connect/--session and no --schema: nothing dials out,
    // so no invoke branch exists at all — `probe.echo` least of all,
    // although the host answering it is right there.
    let output = cli(&runtime, &["recipe", "schema"]);
    assert!(
        output.status.success(),
        "offline schema failed: {}",
        stderr(&output)
    );
    let schema: Value = serde_json::from_str(&stdout(&output)).expect("schema json");
    assert!(
        schema_invoke_names(&schema).is_empty(),
        "an invokeless registry replaces the generic branch with nothing: {}",
        schema_invoke_names(&schema).join(", ")
    );
}

#[test]
fn schema_reads_the_live_table_when_addr_is_supplied() {
    let runtime = RuntimeRoot::new();
    let live = Probe::spawn(None);

    // The host's own table is the whole source: `probe.echo` is in no
    // schema file anywhere, so only a live read can grow its branch.
    let output = cli(
        &runtime,
        &["--addr", live.addr.as_str(), "recipe", "schema"],
    );
    assert!(
        output.status.success(),
        "live schema failed: {}",
        stderr(&output)
    );
    let schema: Value = serde_json::from_str(&stdout(&output)).expect("schema json");
    let names = schema_invoke_names(&schema);
    assert!(
        names.contains(&PROBE_NAME),
        "the live-only probe must be a branch: {}",
        names.join(", ")
    );
    let probe = schema["$defs"]["step"]["oneOf"]
        .as_array()
        .expect("step variants")
        .iter()
        .find(|branch| branch["properties"]["name"]["const"] == PROBE_NAME)
        .expect("probe.echo branch");
    assert_eq!(
        probe["properties"]["args"]["required"],
        serde_json::json!(["note"]),
        "the live table's required arg is the branch's: {probe}"
    );
    assert_eq!(
        probe["properties"]["args"]["properties"]["note"]["type"],
        serde_json::json!("string"),
        "{probe}"
    );
}

#[test]
fn schema_takes_invoke_metadata_from_schema_files() {
    let runtime = RuntimeRoot::new();
    let todo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/schemas/todo.json")
        .canonicalize()
        .expect("the workspace has examples/schemas/todo.json");

    // Offline, the exported schema file is the invoke metadata source.
    let output = cli(
        &runtime,
        &[
            "recipe",
            "schema",
            "--schema",
            todo.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        output.status.success(),
        "file schema failed: {}",
        stderr(&output)
    );
    let schema: Value = serde_json::from_str(&stdout(&output)).expect("schema json");
    let names = schema_invoke_names(&schema);
    for expected in ["todo.add", "todo.toggle", "todo.list"] {
        assert!(
            names.contains(&expected),
            "{expected} must be a branch: {}",
            names.join(", ")
        );
    }
    assert!(
        !names.contains(&PROBE_NAME),
        "the live-only probe is in no file: {}",
        names.join(", ")
    );
}

#[test]
fn ambient_target_env_vars_do_not_turn_schema_into_a_dial_out() {
    let runtime = RuntimeRoot::new();

    // GPUI_AGENT_ADDR/CONNECT/SESSION are ambient shell state, sometimes
    // stale. Pointing them at a dead port, a missing app and a missing
    // session, `recipe schema` stays offline exactly like validate: no
    // dial-out, no failure, files only.
    let output = Command::new(env!("CARGO_BIN_EXE_gpui-agent"))
        .args(["recipe", "schema"])
        .env("GPUI_AGENT_RUNTIME_DIR", runtime.path())
        .env("GPUI_AGENT_ADDR", "127.0.0.1:9")
        .env("GPUI_AGENT_CONNECT", "missing-app")
        .env("GPUI_AGENT_SESSION", "missing")
        .env_remove("GPUI_AGENT_TOKEN")
        .env_remove("GPUI_AGENT_SCHEMA")
        .env_remove("GPUI_AGENT_ALLOW_REMOTE")
        .output()
        .expect("spawn gpui-agent");
    assert!(
        output.status.success(),
        "ambient env must not dial out: {}",
        stderr(&output)
    );
    let schema: Value = serde_json::from_str(&stdout(&output)).expect("schema json");
    assert!(
        schema_invoke_names(&schema).is_empty(),
        "offline without files, no invoke branches: {}",
        schema_invoke_names(&schema).join(", ")
    );
}
