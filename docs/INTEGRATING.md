# Integrating gpui-agent into another GPUI Kit app

The CLI does **not** attach to an arbitrary GPUI Kit process. You embed
`AgentHost`, assign stable ids, and start the server under `GPUI_AGENT=1`.

`gpui-agent` is a **generic** control plane. Your app supplies the
semantic tree and action handlers; the CLI/MCP never learn your domain.
Cookbook and `TestHost`: [SDK.md](SDK.md).

## 1. Opt in

| Gate | What you do |
| --- | --- |
| Compile | Feature-gate the in-process bridge. This repo’s sample uses `embedded-host` (default **off**). Other apps often name the flag `agent`. Default it **off** in product builds. |
| Runtime | Start the server only when `GPUI_AGENT=1` (`true`/`yes`/`on`). |
| Release | Also require `GPUI_AGENT_ALLOW_RELEASE=1`. |
| Bind | Loopback default. `from_env` / `authorize_bind`. Non-loopback needs `GPUI_AGENT_REMOTE=1` and a token. See [SECURITY.md](SECURITY.md). |
| Token | **Required** on the host (`GPUI_AGENT_TOKEN`) to bind. `GPUI_AGENT_INSECURE_NO_TOKEN=1` restores untokened loopback for local demos (prints a banner). When a token is set, clients send v2 `auth` HMAC (never the raw token). CLI **`recipe run` and `mcp` require** a non-empty client token. Set the **same** value on host and client. `hello.auth` is `"required"` or `"none"`. |
| DoS caps | The server caps line size (1 MiB), concurrent connections (32), mailbox depth (128), and idle sockets (30s). See [SECURITY.md](SECURITY.md). |

```rust
if let Ok(Some(config)) = gpui_agent::from_env() {
    // bind config.addr, remember config.token
}
```

## 2. Implement `AgentHost`

```rust
impl AgentHost for MyStore {
    fn hello(&self) -> HelloInfo { /* app name, platform, ready; server fills hello.auth */ }
    fn snapshot(&self) -> UiTree { /* nodes with stable ids */ }
    fn keybindings(&self) -> Vec<gpui_agent::KeybindingInfo> { /* Action catalog */ }
    fn is_app_focused(&self) -> bool { false }
    fn dispatch(&mut self, op: &Op) -> Result<DispatchResult, String> {
        if op.is_virtual_input() {
            return Err(gpui_agent::virtual_unavailable(
                "this host has no GPUI event pipeline",
            ));
        }
        match op {
            Op::Click { target, .. } => self.click(target),
            Op::SetValue { target, value } => self.set_value(target, value),
            Op::Type { target, text, .. } => self.type_into(target, text),
            Op::Key { target, key, .. } => self.key(target, key),
            Op::Keybinding { .. } => self.fire_keybinding(op),
            Op::Keybindings => Ok(DispatchResult::json(
                gpui_agent::keybinding_list_json(&self.keybindings()),
            )),
            Op::Invoke { name, args } => self.invoke(name, args),
            Op::Shutdown => { self.shutdown = true; Ok(DispatchResult::empty()) }
            _ => Ok(DispatchResult::empty()),
        }
    }
}
```

Desktop GPUI: spawn `spawn_mailbox` and drain `AgentMailbox` on the UI
thread (the TCP thread must not touch GPUI objects). Intercept
`delivery=virtual` there and call `Window::dispatch_event` /
`dispatch_keystroke` — never OS HID. Intercept `Op::Keybinding` the
same way: resolve the Action id, then `Window::dispatch_action` only
(the same path the keymap uses). Listeners / `on_action` handlers own
store mutation. **Do not** call the Action body from the intercept as a
fallback — a no-op `dispatch_action` must fail closed
(`keybinding_unavailable: Action handler did not run`), not look green.
Reply after GPUI has run the handler (`cx.defer` / next effect if
`Window::dispatch_action` defers). `scope=focused` must not
auto-activate; `scope=global` is this app’s global map only — fail
closed if you cannot dispatch without focus (`keybinding_unavailable`).
Never synthesize OS HID. Intercept `Op::Screenshot` the
same way: on macOS call `gpui_agent::capture_window_via_screencapture`
with this window’s `CGWindowID` (viewport). For `mode=scrolled`,
resolve `target`, set scroll offset, wait for paint, capture tiles,
stitch, and restore offset (no OS HID). Other OSes return
`screenshot_unavailable` (including scrolled). Headless / tests:
`spawn_host` with `Arc<Mutex<YourStore>>` and return
`virtual_unavailable` / `screenshot_unavailable`.

### Snapshot revision (`fn revision(&self) -> Option<u64>`)

Default is `None`: every `snapshot`/`assert`/`wait_until` poll rebuilds
the tree — always correct, never fast. To opt into caching, return a
monotonically increasing `u64` and **bump it on every mutation that can
change what `snapshot()` returns**: items, draft, page/route, sidebar,
settings, focus if you reflect it, shutdown-relevant state, and anything
applied on top of the tree (e.g. painted bounds maps — compare before
insert and bump only on real change so repaints don't churn `rev`).

The contract is strict: **if a snapshot-affecting change can happen
without a bump, return `None` instead.** A stale `rev` produces stale
asserts and stale diffs — worse than no cache. When `Some(rev)` is
returned, the server reuses the cached tree for `assert`, `wait_until`,
and `snapshot`, keeps the last 8 revisions, and answers
`snapshot {since}` with `{"unchanged":true}`, a `{"diff":...}` against a
remembered revision, or the full tree plus `{"full":true}` when the
client's base has aged out. `hello.features` advertises `rev`,
`snapshot_since`, `snapshot_compact` automatically.

### Fingerprint gate (`expect_fingerprint`)

`snapshot {fingerprints:true}` returns an `id → fingerprint` map
(`UiNode::fingerprint` — FNV-1a over the node's stable fields; bounds
and focus excluded). Mutation ops accept `expect_fingerprint`; the
server locates the target and recomputes the hash **on the dispatch
thread, in the same call as the dispatch**:

- mismatch → `stale_target: <id>` — nothing dispatched
- target absent → `target_gone: <id>` — nothing dispatched

Implement this gate in your `dispatch` path before mutating
(`gpui_agent::tree::find_node` + `UiNode::fingerprint`, or reuse the
helper the sample stores use). It replaces "assert then click" races:
the client proves it is acting on the exact node it last observed.
Hosts that support it list `expect_fingerprint` in `hello.features`.

### Input capabilities (`secondary_press`, `modifiers`)

`press` may carry `button: "secondary"` and `press` / `click` / `key` may
carry a `modifiers` list (`ctrl`, `shift`, `alt`, `cmd`). List a
capability in `hello.features` **only** when your dispatch honours it:
a client trusts the list absolutely and sends the input as written. The
todo store is the reference implementation, and its rules are the honest
ones:

- implement the chord shapes that mean something in your app and refuse
  the rest with an error that says nothing ran — never deliver the bare
  input, which is exactly the wrong-input failure the capability exists
  to prevent;
- Control-click is the macOS secondary click, so a host on any platform
  documents its own mapping or refuses;
- `cmd` is the platform command/meta key — on another platform map it to
  your own meta or do not list `modifiers` at all;
- the shared dispatch refuses a capability you omit before your
  `dispatch` runs, so an op you never implemented cannot reach the app.

Virtual delivery carries no modifiers in this slice: refuse a modified
virtual input rather than dropping the modifier.

### The invoke table

Only the app knows its invokes. Declare each one **once**, in a table,
and everything else comes from the table — `keybindings` is the
precedent:

```rust
use gpui_agent::invoke::{InvokeArg, InvokeArgType, InvokeEffect, InvokeSpec};

fn invoke_table() -> Vec<InvokeSpec> {
    vec![
        InvokeSpec::new("todo.add", "Create a todo item from a title.")
            .with_effects(vec![InvokeEffect::Write])
            .with_arg(InvokeArg::required("title", InvokeArgType::String)),
        InvokeSpec::new("todo.list", "List todo items.")
            .with_effects(vec![InvokeEffect::Read])
            .idempotent(),
    ]
}

impl AgentHost for MyStore {
    fn invokes(&self) -> Vec<InvokeSpec> {
        invoke_table()
    }
    // …
}
```

An argument whose contents have a stable shape may carry a standard JSON
Schema as additive metadata:

```rust
InvokeArg::required("rows", InvokeArgType::Array).with_schema(serde_json::json!({
    "type": "array",
    "items": {"type": "object", "required": ["id"]},
}))
```

That schema round-trips over `invokes` and into the exported schema file.
`gpui-agent-recipe` compiles it when the schema row loads and validates
recipe values with it. It is still not applied by the live pre-dispatch
gate: deep/runtime validation is recipe-side before send or app-side in
your handler. Use self-contained schemas; the recipe validator builds
offline (network/file `$ref`s fail to compile, though internal `#/…`
references work) and bounds regex backtracking, so a hostile `pattern`
errors rather than stalls validation. `"schema": null` is rejected on
the wire — leave the key out for an argument without one.

Four things read that one declaration:

1. **The wire listing.** The shared dispatch answers the read-only
   `invokes` op itself (`{"invokes":[{name, description, effects,
   idempotent, args}…]}`); `dispatch` never sees it. Clients read it
   with `AgentClient::invoke_table()`.
2. **The pre-dispatch argument check.** The shared dispatch runs
   `check_invoke_args` against `invokes()` for you, before
   `host.dispatch` sees the call: an unknown name, a missing required
   argument, an undeclared name (a typo never reaches the handler as a
   silent no-op), a mistyped **top-level** value — all refused before
   anything runs. The table you serve is therefore the table you are held
   to; you cannot publish rows your dispatch does not follow. What runs
   after the gate stays yours: handler bodies live in your own `dispatch`,
   reading and validating values — the table is metadata plus the
   names-and-top-level-types gate, deliberately **not** a
   closure-registration dispatch mechanism, and deliberately **not** a
   deep JSON Schema validator. If your `dispatch` is also called directly
   in-process, put the same helper (`gpui_agent::check_invoke_args`)
   at the top of your `invoke` handler, against the same one table, so
   the two paths cannot diverge — the demo host does exactly this.
3. **The schema file, made not written.**
   `gpui_agent_recipe::schema_file_json_from_invoke_table(&table)`
   exports the `{"schemas":[…]}` shape `--schema` reads, so editors and
   CI keep working with no app running. It is a `Result`: a row naming a
   protocol op, repeating an argument name, or carrying an embedded schema
   this build cannot compile is refused rather than written into a file
   that would misvalidate the invoke it describes.
   Pin it with a test that
   compares the export against the committed file — a file that drifts
   from the table fails the test, instead of failing your agents. (The
   sample todo host is the proof of why: its `nav.go` was answered in
   the Rust dispatch long before it reached the hand-written
   `examples/schemas/todo.json` — nothing compared the two. The parity
   test in `invoke_table_export.rs` now does, both ways.)
4. **Live recipe validation.** `recipe validate` / `plan` / `resolve`
   with a target, `recipe run` always, and every MCP recipe tool merge
   the table into the schema registry before validating — live rows
   replace same-name file rows wholesale, file-only *invoke* rows are
   pruned (the gate you publish would reject them, so they must not
   validate), stable-id and protocol rows survive, and a row colliding
   with a protocol op or stable id is a hard error.
   Details: [RECIPES.md](RECIPES.md#invoke-and-app-schemas).

**Compatibility.** The default `invokes()` is empty, and an empty table
is indistinguishable from a pre-feature host: the op is refused with
`unsupported_op` and `hello.features` omits `invokes`. Clients fall
back to schema files exactly as before — additive only, no wire version
bump. `invoke` calls to a host without a table pass to `dispatch`
unchecked, exactly as they always have (hosts built before tables
existed answer names the SDK knows nothing about); the pre-dispatch
gate exists only where a table is published. What the table
deliberately does not carry yet: aliases and refused names have no
representation, and result shapes / intent keywords stay documentation
in the schema file, not metadata here.

## 3. Assign stable ids

Ids are **your** contract with agents. Prefer names that survive layout
changes:

- Page roots: `page-inbox`, `page-settings`
- Nav: `nav-inbox`, `nav-settings`
- Fields / buttons: `search-input`, `compose-send`
- Rows: `thread-1842`, `thread-archive-1842`

Put the same strings on GPUI `.id(...)` (for humans) and in `UiTree`
(for agents). Do not expose tree indices.

Numbered suffixes: `gpui_agent::parse_numbered_id("thread-", target)`.

## 4. How agents navigate

No special “open page” op. Agents:

```bash
gpui-agent click nav-settings
gpui-agent assert --id page-settings
gpui-agent click nav-toggle-sidebar
gpui-agent wait-until --timeout-ms 1000 --id todo-nav --visible false
```

Or register `invoke nav.go --arg page=settings` if a named command is
clearer than clicking. Both are generic CLI; only the **ids / names**
are yours.

### Visible vs exists vs in_viewport

| You want | Do this |
| --- | --- |
| Modal / alert / auth overlay | Keep a stable id (`auth-modal`), `role: dialog` (or `UiNode::dialog`), set `visible=false` when closed. Assert `--visible` / `--visible false`. |
| Sidebar | Keep the sidebar node when collapsed; `visible=false` (and hide descendants). Sample todo: `todo-nav` + `nav-toggle-sidebar` / `invoke todo.toggle_sidebar`. |
| Toast appeared then gone | Either drop the node (`exists=false`) or keep it with `visible=false`. Pick one and document it. |
| Scrolled into the painted window | `assert --in-viewport` when bounds are real. Headless / zero bounds: `in_viewport_unavailable` — do not fake geometry. |

Do **not** overload `states` with `"hidden"` / `"invisible"` as the only
signal. Optional human-readable `states` is fine; PROTOCOL is `visible`.

Mailbox drains: apply painted bounds onto the snapshot **before**
`assert` / `wait_until` so `in_viewport` sees the same clip as
`snapshot`. Zero leftover bounds for nodes you stopped painting.
`wait_until` is polled on the TCP thread for `spawn_mailbox` so the UI
thread can paint between tries. `wait` remains ready/paint only.

## 5. App-specific verbs

Put domain language in one of two places — **not** in a fork of the CLI:

1. **Host `invoke` names** (`prefs.set`, `mail.archive`) — declared in
   the [invoke table](#the-invoke-table), never loose in the dispatch
2. **Agent prompts** (“to add a task, `set-value todo-input` then `click todo-add`”)

`examples/todo.sh` shows how a sample app can wrap `invoke` in a shell
script without polluting `gpui-agent`.

## 6. Claude Code

```json
{
  "mcpServers": {
    "gpui-agent": {
      "command": "gpui-agent",
      "args": ["mcp"],
      "env": {
        "GPUI_AGENT_ADDR": "127.0.0.1:17421",
        "GPUI_AGENT_TOKEN": "dev-secret"
      }
    }
  }
}
```

MCP tools are the protocol ops only, plus the `recipe_*`
batching tools (not app-specific verbs). `gpui-agent mcp` **refuses to
start** without a non-empty `GPUI_AGENT_TOKEN` / `--token`. Set the
same token on the host. List your ids and invoke names in the project
instructions. Recipe format (JSON canonical) and `--yes`:
[RECIPES.md](RECIPES.md). The MCP process holds one `AgentClient` and
reuses a single TCP session across `tools/call`.

## 7. Checklist

- [ ] `AgentHost` + stable ids on every actionable widget
- [ ] Server starts only with `GPUI_AGENT=1`, loopback bind
- [ ] Desktop mailbox drain on the UI thread
- [ ] Page roots assertable after nav clicks
- [ ] Overlays/sidebar/modals: stable id + `visible` (keep the node when closed if agents must assert “known but hidden”)
- [ ] Honest bounds for `in_viewport`; headless stays `in_viewport_unavailable`
- [ ] `invokes()` returns the one table every invoke is declared in
      (the shared dispatch gates wire calls on it; handler bodies stay
      in your own `dispatch`); a test pins every table row to a dispatch
      arm and the committed schema file to the export
- [ ] Optional `invoke` map documented for agents
- [ ] Optional: check in a JSON `recipe` of those ops so agents run one
      CLI invocation instead of one process per click
      ([RECIPES.md](RECIPES.md)).
      `invoke` names in the recipe must match the host allow-list;
      shutdown recipes need `--yes`. Optional `--screenshot-dir` is
      observe-only; headless / Linux / Windows stay
      `screenshot_unavailable`. macOS **embedded-host** writes this
      window (`screencapture -l`). Recipes still cannot bypass
      [SECURITY.md](SECURITY.md#recipes). Visual note:
      [RECORDING.md](RECORDING.md).
- [ ] Product builds leave the feature off
- [ ] `revision()` bumps on every snapshot-affecting mutation — or returns `None` (never a stale `rev`)
- [ ] `expect_fingerprint` checked on the dispatch thread before mutating (`stale_target` / `target_gone`, nothing dispatched)
- [ ] `hello.deliveries` lists `semantic` and, on a painted GPUI window, `virtual`
- [ ] `hello.auth` is `"required"` when `GPUI_AGENT_TOKEN` is set on the host (`"none"` otherwise)
- [ ] Recipe / MCP clients export the **same** `GPUI_AGENT_TOKEN` as the host
- [ ] Virtual click/type/key go through the mailbox → UI thread → `Window::dispatch_event` / `dispatch_keystroke` (never OS HID)
- [ ] `keybinding` fire goes through the mailbox → UI thread → the **Action** the keymap would dispatch (never OS HID). Listeners own mutation; no intercept fallback. `scope=focused` does not auto-activate. `scope=global` is this app’s global map only.
- [ ] Destructive bindings (`app.quit`, …) require `confirm=true` and list as `dangerous: true`
- [ ] Free-form `key` stays modifier-free (`keystroke_token` rejects `cmd-q`)
- [ ] Headless returns `virtual_unavailable` / `screenshot_unavailable`
      instead of pretending
- [ ] Desktop screenshot runs on the UI thread with a real `Window`
      (macOS **embedded-host**: `screencapture -l` of that window only).
      `mode=scrolled` stitches named-scroller tiles and restores offset.
      A GUI that is only a daemon client cannot serve a window PNG.

## 8. Copy-paste GPUI adapter

Do **not** add `gpui-kit` to `gpui-agent`. Copy this into the app crate:

1. **Mailbox drain (desktop).** `spawn_mailbox` on a background thread; drain `AgentMailbox` on the GPUI UI thread. Never touch GPUI objects from the TCP thread. `spawn_mailbox_named(…, "<your hello().app>")` lists the app under that name for `--connect`; plain `spawn_mailbox` lists it under the executable.
2. **Virtual dispatch.** On the UI thread, intercept `delivery=virtual` and call `Window::dispatch_event` / `dispatch_keystroke`. Never OS HID.
3. **Keybinding dispatch.** On the UI thread, intercept `Op::Keybinding`, authorize against the host catalog (`confirm` for dangerous, no silent scope promote), then dispatch the GPUI Action the keymap would. Do **not** mutate the store from the intercept as a fallback if Action dispatch is a no-op — reply after the handler runs, or fail closed (`keybinding_unavailable: Action handler did not run`). `scope=global` must not activate. If the kit pin cannot dispatch a global Action without focus, return `keybinding_unavailable`.
4. **macOS screenshot intercept.** On the UI thread, intercept `Op::Screenshot`. Viewport: `capture_window_via_screencapture` with this window’s `CGWindowID`. `mode=scrolled`: resolve `target`, set scroll offset, wait for paint, capture tiles, stitch, restore offset (no OS HID). Other OSes: `screenshot_unavailable` (including scrolled). Path confinement is unchanged.
5. **`spawn_mailbox` vs `spawn_host`.** Painted GPUI: mailbox. Headless / tests: `spawn_host(Arc<Mutex<Store>>)`.
6. **Default-deny token.** Bind via `from_env` requires `GPUI_AGENT_TOKEN` unless `GPUI_AGENT_INSECURE_NO_TOKEN=1`.
7. **Confined screenshots.** Host writes relative `.png` names under `GPUI_AGENT_SCREENSHOT_DIR` (default `{temp_dir}/gpui-agent-screenshots/`). Clients send a file name, not an absolute path.
8. **Protocol v2 HMAC.** After accept the host sends a challenge nonce; clients send `auth` = hex(`HMAC-SHA256(token, nonce)`). Do not put the raw token on the wire.
