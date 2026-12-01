# Recipes

A recipe is a JSON file of gpui-agent protocol ops (`click`, `set_value`,
`assert`, `invoke`, …). `gpui-agent recipe run` validates it, compiles it
to a plan, and runs every step in **one** process on **one** TCP session,
then prints a receipt. It replaces a tool round-trip per action.

Recipes are a client feature. The host still sees one ordinary NDJSON
request per step ([PROTOCOL.md](PROTOCOL.md)); there is no wire `batch`
op, and no cap or auth check is skipped
([SECURITY.md](SECURITY.md#recipes)).

## Stability

Recipes are stable as of **0.4.0**. Within recipe format `v: 1`, the
following are frozen. Additions arrive only as new optional fields, new
error codes, or new commands; nothing listed here is renamed or removed
without a new format version or a new major crate version.

| Surface | Frozen |
| --- | --- |
| Recipe file | Fields and rules in [Recipe format](#recipe-format); `schemas/recipe.v1.schema.json` |
| `.wants` | Line grammar in [`.wants`](#wants) |
| CLI | `recipe validate`, `recipe plan`, `recipe run`, `recipe schema`, their flags, exit status, and what is printed on stdout |
| MCP | `recipe_validate`, `recipe_plan`, `recipe_run`, their arguments and results |
| Plan JSON | Fields in [Plan](#plan), versioned by `v` |
| Receipt JSON | Fields in [Receipt](#receipt), versioned by `v` |
| Errors | The `error_code` strings in [Errors](#errors) |
| Fingerprint | The algorithm in [Plan](#plan) |
| Rust API | Public items of `gpui-agent-recipe`, under semver |

Not frozen:

- Human-readable `error` text. Match on `error_code`.
- `recipe resolve` / `recipe_resolve` and `resolve_intent`: scoring is
  heuristic and stays labeled experimental.
- Timing fields' values, and the order of keys in printed JSON.

A recipe that validates under one 0.4+ release validates under later
ones, provided the app schema it is checked against is unchanged. A
recipe with an unsupported `v` is rejected with
`recipe_unsupported_version`, never run best-effort.

Rust callers: `RecipeErrorCode`, `RunError`, `SchemaKind`, `Effect` and
every public struct are `#[non_exhaustive]`. Add a wildcard arm when
matching, and read struct fields rather than writing a struct literal.
Build with `Recipe::new`, `RecipeStep::new`, `OpSchema::new`,
`ArgSchema::new`, `ScreenshotCapture::new`, `RunOptions::new` and
`Param::named`, then set fields; a recipe or schema file is read with
`Recipe::from_json` / `load_schema_file`.

## Recipe format

```json
{
  "$schema": "../../schemas/recipe.v1.schema.json",
  "v": 1,
  "name": "todo-crud",
  "app": "todo",
  "params": ["title"],
  "steps": [
    { "id": "wait", "op": "wait" },
    { "id": "add", "op": "invoke", "name": "todo.add", "args": { "title": "$title" }, "needs": ["wait"] },
    { "id": "seen", "op": "assert", "target": "todo-item-1", "name": "$title", "checked": false, "needs": ["add"] }
  ]
}
```

Top level:

| Field | Required | Rule |
| --- | --- | --- |
| `v` | No (default `1`) | Must be `1` |
| `name` | Yes | Non-empty |
| `app` | No | Informational; copied to the plan |
| `params` | No | Bare names or [typed entries](#typed-params); names unique, matching `[A-Za-z_][A-Za-z0-9_]*`; each must be used by a step |
| `steps` | Yes | 1 to 256 steps |
| `$schema` | No | Editor hint; ignored |

Each step:

| Field | Required | Rule |
| --- | --- | --- |
| `id` | Yes | Non-empty, unique, no `$param` |
| `op` | Yes | A protocol op name, snake_case (`set_value`, `wait_until`, …) |
| `needs` | No | Ids of other steps; no duplicates, no self, no `$param`, no cycle |
| `screenshot` | No | `true` marks the step for `--screenshot-flagged` |
| `key_delay_ms` | No | `type` only: [pace](#paced-typing) the text, this many milliseconds (1 to 10000) between two keys, 120000 ms of pauses at most |
| op fields | Per op | The same fields the op takes on the wire ([PROTOCOL.md](PROTOCOL.md)) |

**Unknown fields are errors**, at the top level and in a step. A step may
only carry the fields its own op reads, so `"need"` or `"tagret"` fails
with `recipe_unknown_field` instead of being ignored.

`schemas/recipe.v1.schema.json` is the JSON Schema (2020-12) for this
structure, for editors and pre-checks. `recipe validate` is the
authority: it also checks ids, `needs`, params, and invoke args, which a
JSON Schema cannot. One more thing a JSON Schema cannot say: its
`integer` admits a whole number written with a decimal point (`1.0`),
and a whole-number step field here must be written without one (`1`).

File handling: a `.json` path is always parsed as JSON. Any other path
is `.wants`, unless the text starts with `{`. Path `-` reads stdin.

### Params

- Write `$name` or `${name}` inside any string op field: targets, text,
  values, assert fields, and strings nested in `invoke` args.
- `$$` is a literal `$`. `"$$5"` is the text `$5`; `"$$title"` is the
  text `$title`.
- A `$` not followed by a name or `{name}` is a literal `$`.
- Every placeholder must be declared in `params`, and every declared
  param must be used. Both fail `validate` with `recipe_invalid_param`.
- `plan` and `run` need a value for every required param
  (`recipe_missing_param`) and reject values for names the recipe does
  not declare (`recipe_unknown_param`). Repeating `--set` for one name is
  an error.
- Values are substituted as text. Two exceptions: a **top-level** `invoke`
  arg written as exactly one placeholder (`"id": "$id"`) whose schema type is
  `number`, `integer`, or `bool` is converted to that type, so
  `--set id=1` sends `1`, not `"1"`; and a numeric field written as exactly
  one placeholder (`"x": "$x"`) is bound as a number before that field is
  validated. Numeric fields that take this form are `x`, `y`, `within.x`,
  `within.y`, `dx`, `dy`, `duration_ms`, `key_delay_ms`, and `max_steps`.
  This numeric-placeholder form is JSON only: `.wants` numeric flags take
  literal numbers. The bound value must still be finite, the right kind of
  number, and in the field's range. A value that does not convert or is out of range fails
  with `recipe_invalid_param_value` or `recipe_invalid_step`.
  There is deliberately **no deep type coercion**: a placeholder nested in
  an object or array (for example `"rows": [{"id": "$id"}]`) remains the
  string `"1"` after substitution. Authors of embedded argument schemas
  must describe that string shape, or bind/validate a top-level arg where
  the documented coercion applies.
- Step `id` and `needs` are graph identity and are never substituted.

### Typed params

A `params` entry is a bare name (a required string) or an object:

```json
"params": [
  "title",
  {"name": "count", "type": "integer", "default": 1},
  {"name": "kind", "enum": ["task", "note"], "description": "What to add"},
  {"name": "amount", "pattern": "^[0-9]+\\.00$", "required": false}
]
```

| Key | Rule |
| --- | --- |
| `name` | Required |
| `type` | `string` (default), `number`, `integer`, `bool` |
| `required` | Default `true`, or `false` when `default` is set. `true` with a `default` is rejected |
| `default` | Used when the caller gives no value; must itself pass the checks |
| `enum` | Non-empty list; the value must equal one entry. `number` and `integer` entries compare as numbers (`1`, `1.0` and `1e0` are one value); the rest compare as text |
| `pattern` | `string` params only. Regular expression that must match somewhere in the value; anchor with `^…$` |
| `description` | Free text for people and form builders |

- The input schema `validate` prints carries `pattern` as ECMAScript
  reads it, which is what JSON Schema validators run. Three things are
  spelled out there, because this tool reads them more narrowly: `.` is
  any character but a line feed, and `\s` / `\S` are the six ASCII
  whitespace characters (a no-break space is not one). A pattern in
  syntax only this tool reads (an inline flag such as `(?i)`,
  `(?P<name>…)`, `\A`, `\z`, `[[:alpha:]]`), or a class with a `-` that
  is not first, last, or between two single characters, is left out of
  the schema and still checked at `plan` / `run`. The exported pattern is
  meant for a validator that compiles it with the Unicode (`u`) flag, as
  Ajv does by default.
- A value that fails `type`, `enum`, or `pattern` fails `plan` / `run`
  with `recipe_invalid_param_value`. A bad declaration fails `validate`
  with `recipe_invalid_param`; an unknown key in the object fails with
  `recipe_parse`.
- An optional param with no `default` and no value is absent: every
  `invoke` arg written as exactly its placeholder (`"amount": "$amount"`,
  at any depth in `args`) is left out. Such a param may not be used
  anywhere else; `validate` rejects that.
  If the left-out arg is one the invoke schema requires, `plan` / `run`
  fail with `recipe_invalid_args`.
- `type` checks the value. It does not change how the value is sent:
  see the `invoke` arg conversion above.
- `recipe validate` prints `input_schema`, a JSON Schema (2020-12) object
  built from `params`, for callers that collect or check the values
  before running.

### Paced typing

A `type` step sends its text as one request. With `key_delay_ms` the
client sends it one character at a time instead: one ordinary `type`
request per character, `key_delay_ms` apart, as a person types.

- **Nothing new on the wire.** The host sees ordinary `type` requests, so a
  paced step runs against any host that takes `type`.
- **The target is focused once.** The first key goes to the step's
  target. Before every later key the client reads a snapshot, and the key
  goes to:
  - the node the key before went to, while it has the focus;
  - the next text box after that node among its parent's children, when
    the focus moved on to it: the next cell of a code box whose focus
    moves on with each digit. Never a box before it or further on, never
    when the parent is a window, a page, a dialog or the tree's root (a
    screen of fields), and never after a `\n` or a `\t` key;
  - the target, while the focus has not moved from where it was before
    the first key (a host whose `type` does not focus its target), or no
    node has ever reported it.
  Anywhere else (an autocomplete or a dialog took it, a full box moved it
  to the next field of a screen, a line break or a tab moved it, it left
  the code box) the step stops as a partial delivery: `the focus left
  <target> for <node>`. So a host that focuses
  only an unfocused `type` target presses the box once, and its caret
  stays after the typed text. NSH's strict hosts do (and an NSH code box
  is one text field over its cells); a host that presses its target on
  every `type` moves the caret on every key.
- **No fingerprint on the later keys.** Between the snapshot and the key
  the focus could still move (an app's own timer); the later keys carry
  no `expect_fingerprint`, since the value a controlled input echoes back
  may change in that window. Each snapshot is a whole tree (a diff
  against `since` would be cheaper on a large form).
- **All or nothing before the first key.** A `virtual` step whose text has
  a character with no keystroke (only ASCII, space, `\n` and `\t` have one)
  fails before any key is sent, as one virtual `type` does.
- **A refusal part way is a partial delivery.** The step stops at the
  first key the host refuses. After the first key the error says how many
  keys reached the app (`paced type stopped at key 3 of 4: the first 2
  reached the app ...`) and the status is `delivery_uncertain`: snapshot
  before retrying, the box already holds those keys. Its receipt `result`
  is the last key's.
- **The pace is a floor.** Each key waits for the reply and a snapshot
  before the next; a slow host makes the pace slower, never faster.
- **Bounded.** `key_delay_ms` is 1 to 10000 (anything else is refused when
  the file is read, `recipe_parse`; on any op but `type`,
  `recipe_unknown_field`), and the pauses of one step together at most
  120000 ms (`MAX_PACED_TYPE_MS`; `plan` / `run` refuse a longer one with
  `recipe_invalid_step` before anything is sent).
- **A key is a Unicode scalar value, not a grapheme:** a combining mark or
  a joined emoji goes as its parts (`\r\n` stays one key). Type such text
  without pacing.
- Only the first key carries the step's `expect_fingerprint`: each key
  changes the node's value, and with it the fingerprint.
- `key_delay_ms` is not part of the plan [fingerprint](#plan): it changes
  how the text is delivered, not what the plan does.
- A 0.4.0 client refuses the field (`recipe_unknown_field`): a recipe that
  paces needs gpui-agent-cli 0.4.1 or later.

### Text placement and caret checks

A `type` step appends at the end by default. The same optional fields as
the wire op choose where text lands:

```json
{"id":"insert","op":"type","target":"todo-input","text":"x","after":"a","nth":2}
{"id":"all","op":"type","target":"todo-input","text":"replacement","replace_all":true}
{"id":"replace","op":"replace","target":"todo-input","old":"this word","new":"that word"}
{"id":"caret","op":"assert","target":"todo-input","view":"replacement^"}
```

`.wants` spelling:

```text
type todo-input x --after a --nth 2
type todo-input replacement --replace-all
replace todo-input "this word" "that word"
assert todo-input view=replacement^
```

`--at` takes the current value in marker notation (`^` caret, `[` … `]`
selection). `^^`, `[[` and `]]` are literal characters. `before` /
`after` take optional `nth` (1-based). A missing, ambiguous, or
out-of-range occurrence fails before anything is typed. `key` accepts
`Left`, `Right`, `Home` and `End`; `assert` and `wait_until` accept
`view` / `view=` in marker notation. Recipes can use these fields with
`delivery: "virtual"` as well as the default semantic delivery.

### Scrolling and bounded `scroll_until`

`scroll` moves a scrollable target by a delta in logical points:

```json
{"op":"scroll","target":"list","dy":120}
```

`.wants` spelling: `scroll list --dy 120` (plus `--dx <n>` when needed).

`scroll_until` is a recipe-level bounded loop, not a wire op:

```json
{"op":"scroll_until","target":"list","until":"row-42","dy":120,"max_steps":8}
```

```text
scroll_until list row-42 --dy 120 --max-steps 8
```

The client snapshots before the first scroll. It searches only the target
container's visible descendants, skipping hidden subtrees; the container itself
and matching nodes elsewhere in the tree do not count. Container lookup ignores
hidden containers and their subtrees, prefers an exact stable-id match over a
visible-name match, and refuses duplicate visible matches as ambiguous instead
of choosing the first one. `until` is a regex-lite
pattern anchored to the whole stable id or whole visible text (`row-1` does not
match `row-10`; use `row-.*` for a prefix). When the host provides bounds for
both container and node, the node must intersect the container's bounds; when
geometry is unavailable the host's `visible` flag is the fallback. Parameter
values substituted into `until` are regex-escaped literals.

If a match is already present the step succeeds with zero scrolls and no
`delivery_status`, because nothing was delivered. Otherwise it sends one
ordinary `scroll`, polls snapshots for up to 250 ms until the container revision
or structural signature changes, and repeats for at most 60 seconds overall.
The 60-second budget is checked after scroll, wait, and snapshot operations, not
only at the top of the loop. The host never receives a `scroll_until` op, so
this runs against any host that already lists ordinary `scroll`. `max_steps` is
1 to 50 (default 10; larger values are refused at parse). `dx` and `dy` mean
the same as in `scroll`; both zero is refused, and a repeated `.wants` `--dx`,
`--dy` or `--max-steps` flag is refused. In `.wants`, put flags before a
conventional `--` terminator when the container, target, or `until` pattern
itself starts with a dash: `scroll_until list --dy 1 -- -row`.

If the container's bounds and subtree do not change for two consecutive scrolls,
the step stops early with `not_found, container did not move`. Not-found
failures use error code `scroll_until_not_found` and `delivered_unverified`:
every scroll request was answered, but the composite verification goal was not
met. At the cap the error says how many scroll steps ran and the last snapshot's
revision. A transport or host failure after scrolling started keeps that count
and is `delivery_uncertain`. Success after one or more real scrolls carries
`delivered_verified` and `result.node`, the matched stable id. A later step that
depends on the scroll step may use `$<step>.node` as a target, text value, or
`until` pattern; it is filled just before that later step runs. The reference
implies a dependency on the named step, so `.wants` can use it even though
`.wants` cannot spell `needs`. The named step must exist and be a
`scroll_until` step. References are recognized only in the recipe as written,
before params are bound: a `--set` value that happens to contain `$<step>.node`
stays literal, and `$$<step>.node` is the escaped literal spelling.

### Scheduling

- If **no** step has `needs`, the steps run in file order, one per wave.
- If **any** step has `needs`, the recipe is an explicit DAG. Steps
  whose dependencies are done form a wave; within a wave, steps are
  ordered by id. File order is not used.
- A wave of two or more steps that only read is sent pipelined (N
  requests written, then N replies read). If one fails, its siblings
  have already run; the next wave does not start.
- Every other wave (any write, any exit, or a run with screenshots) is
  sequential and fail-fast: the first failure stops the run, and later
  steps do not execute.
- `recipe plan --order-check` compiles the steps in listed and reversed
  order and reports whether the waves differ (`order_dependent`).

### `invoke` and app schemas

Protocol ops are always allowed. `invoke` is allowed only for names
registered in an app schema — and there are two schema sources:

1. **The live host's invoke table.** A host that declares its invokes in
   a table (see [INTEGRATING.md](INTEGRATING.md#the-invoke-table)) serves
   them over the read-only `invokes` op. Whenever a recipe command has a
   client — `recipe run` always, `recipe validate` / `plan` / `resolve`
   when you name a target with `--addr`, `--connect` or `--session` on
   the command line, and every MCP recipe tool — the table is read
   and merged before anything is validated or compiled. Only the command
   line counts: the matching environment variables are ambient, often
   set for a whole shell or CI job, sometimes stale — an offline
   validation must not dial out, or fail on a dangling
   `GPUI_AGENT_SESSION`, because one is set. Without a target the
   read-only commands stay offline exactly as before: no dial-out,
   files only.
2. **Schema files**, loaded with `--schema PATH` (repeatable) or
   `GPUI_AGENT_SCHEMA` (OS path list). MCP recipe tools also take a
   `schema` argument. Sample: `examples/schemas/todo.json`. Files are
   the offline source, and the fallback for a host without a table: a
   host built before the op existed, or one that declares no table,
   reads exactly as an empty merge and validation is the files', byte
   for byte.

When both sources name the same invoke **the live host wins**: the file
was always a hand-written copy of what the app answers, and the app is
the authority. The live row replaces the file row whole — including
dropping file-only extras the table does not carry (`keywords`,
`result` hints) — so a stale file can never quietly override the app.
And the authority is the whole table, not just the rows it names: the
host's pre-dispatch gate refuses every invoke its table does not
declare, so a file-only invoke row describes a call the connected host
would reject — validating it would approve a recipe that cannot run.
**File rows of kind `invoke` the table does not name are pruned** when a
non-empty table merges. Pruning rather than hard-failing is deliberate:
a broad multi-app schema file must not become an error just because the
connected host is one of the apps it describes. The cost is the mirror
image — a merged registry is bound to the one host whose table it read,
so a recipe aimed at a *different* app no longer validates against it;
validate those offline, or one host at a time. Rows that are not
invokes are never the table's business and survive untouched: stable-id
schemas (`todo-input`) and the protocol ops. Two shapes keep the files
authoritative exactly as before: an **empty** table — a host built
before the op existed, one that declares nothing, or a foreign host's
successful `{"invokes": []}`, a permitted empty-table representation —
merges nothing and prunes nothing; and offline validation never merges
at all. Collisions and malformed rows are errors
instead (`recipe_invalid_schema`): the table repeating a name; a row
naming any protocol `op` tag — `click`, `press`, `scroll`, `keybinding.list`,
registered in the schema registry or not, because invoke and protocol
names share one namespace in every consumer; a row naming a registered
schema that is not an invoke at all (an invoke called `todo-input`
collides with the stable id); or a row repeating an argument name (the
host dispatches first-match while a schema converts last-wins — one
name cannot mean two arguments). All of them are host naming bugs;
invokes belong in an app-prefixed namespace.

The merge failing is a hard error, never a silent file fallback: an
unreachable host, an auth refusal, or a malformed reply is
`recipe_live_schema`. The token rules do not change — validate/plan/
resolve never require a token of their own, but a host that requires
one refuses the read and its refusal is what surfaces. `recipe run` is
unchanged: it required the token before, and the read rides the same
authenticated session.

`validate` checks each `invoke` step against its schema:

- the name is registered with `"kind": "invoke"`
  (else `recipe_unknown_invoke`);
- every arg in `required`, or marked `"required": true`, is present;
- if the schema has `args`, no arg is passed that is named neither there
  nor in `required`. `"args": {}` therefore means the invoke takes none.
  A schema that leaves `args` out does not list its args, and their
  names are not checked. `"args": null` is neither and is refused;
- each arg has its declared type. The closed vocabulary is `string`,
  `number`, `integer`, `bool`, `boolean`, `object`, `array`, and `any`
  (the explicit no-constraint spelling written by invoke-table
  conversion). Unknown spellings are schema errors, not silent pass-throughs;
- when an arg carries optional `"schema": …`, the value also validates
  against that standard JSON Schema. The schema is compiled when the
  schema row is validated/loaded — offline and with bounded regex
  backtracking, so an external `http`/`file` `$ref` is
  `recipe_invalid_schema` rather than a network or file read, and a
  hostile `pattern` errors instead of backtracking unbounded. Boolean
  schemas are valid; `"schema": null` is not a schema and is refused —
  leave the key out instead. Value violations are `recipe_invalid_args`.
  A value containing a `$param` anywhere nested skips deep validation
  until binding and is validated after it; nested substitutions remain
  strings because there is no speculative deep coercion. A value
  containing a `$<step>.node` reference, in either spelling, skips deep
  validation entirely: the reference is bound only when the referenced
  step has run, after every validation pass. An optional absent
  placeholder is still omitted at any object depth before validation.

Argument-spec objects are closed: keys other than `type`, `required`,
and `schema` fail schema load. In particular `items` and `properties`
are not sibling keys of the arg spec; put them inside `schema`:

```json
"rows": {
  "type": "array",
  "required": true,
  "schema": {
    "type": "array",
    "items": {"type": "object", "required": ["id"]}
  }
}
```

Violations are `recipe_invalid_args`. The host's shared dispatch runs
only the shallower names-and-top-level-types check again before dispatch
(`check_invoke_args` against the published table, centrally, for every
host that declares one — handler bodies stay in the app's own
`dispatch`). Deep/runtime validation is deliberately split: embedded
schemas run recipe-side before send, and shapes depending on live app
state remain the handler's job. The host gate never compiles or applies
embedded schemas, so the table the app serves is the table it is held to
without making live dispatch depend on a JSON Schema validator. This is
what keeps names like `nav.go` honest: the demo host declares it once in
its table, and validation, the wire listing, and the pre-dispatch
argument check all read that one row.

### A schema per app: `recipe schema`

`schemas/recipe.v1.schema.json` leaves `invoke.args` untyped, because
what an invoke takes is defined by the app, not by the recipe format.
`gpui-agent recipe schema` prints that same schema specialized for one
app: the generic `invoke` step branch is replaced by one branch per
invoke the registry knows, so an editor — or any JSON Schema validator —
can check an invoke step's `args` before `recipe validate` runs.

```bash
gpui-agent recipe schema --schema examples/schemas/todo.json > todo.recipe.schema.json
gpui-agent --session todo recipe schema > todo.recipe.schema.json   # from the live table
```

The invoke metadata is exactly the registry validation uses: schema
files offline, the live host's table merged in when a target is named on
the command line — never from the ambient target environment variables
alone. Each branch:

- pins `name` as a `const` — a name no branch carries matches none,
  exactly as `recipe_unknown_invoke` fails closed;
- builds `args` from the invoke's argument specs: one property per
  argument, `required` the union of the schema's `required` and the
  specs marked required, an embedded per-argument `"schema": …`
  reflected and composed with the top-level type, closed
  `additionalProperties` when the invoke lists its args (including
  `"args": {}`) and open when it does not. A required name with no
  argument spec is declared untyped, so the closed object does not
  reject what validation accepts;
- admits a string holding a `$param` placeholder for every typed
  argument, because `"id": "$id"` is valid before binding;
- requires the `args` key itself when the invoke has required arguments
  and accepts `null` when it has none — both mirror validation reading
  missing or null `args` as `{}`. An invoke that neither lists its args
  nor requires any accepts any `args` value at all, exactly as
  validation does.

The generated schema is compiled offline before it is printed; embedded
argument schemas that use internal `$ref` / `$dynamicRef` pointers keep
their meaning through a preserved or generated deterministic `$id`. When
an embedded object or array argument holds a placeholder-shaped string at
any depth, a recursive generated probe relaxes the embedded schema for
that value, mirroring validation's unbound-value rule. It stays an editor
aid, not the validator. Unknown `needs`, cycles, undeclared or unused
params, and the exact `$$` escaping and `$<step>.node` runtime-reference
rules are all things a JSON Schema cannot state exactly, so
`recipe validate` remains the authority. The one-directional contract,
pinned by `crates/gpui-agent-recipe/tests/schema_parity.rs` against the
generated todo schema: what `recipe validate` accepts, the generated
schema accepts.

### Confirmation

- A plan containing `shutdown`, or a quit keybinding, has
  `requires_yes: true`. `recipe run` refuses it without `--yes` (MCP:
  `yes: true`) with `recipe_unconfirmed`, before contacting the host.
- A quit keybinding step must also carry `"confirm": true`.

## `.wants`

A line-based alias for a recipe with no `needs` (file order). It
compiles to the same structure; step ids are `s1`, `s2`, …, the name is
the file stem, and `params` is collected from the placeholders used.

```
# bind $title with --set title="Buy milk"
wait
invoke todo.add title=$title
assert todo-item-1 name=$title checked=false
invoke todo.toggle id=1
assert todo-item-1 checked=true
```

- One op per line. `#` starts a comment; blank lines are skipped.
- `"` or `'` keeps spaces in one token: `title="Buy milk"`. `\"` escapes
  inside quotes. An unterminated quote is an error.
- `click` / `type` / `key` accept `--delivery semantic|virtual`.
- `click` / `type` / `set-value` / `key` accept `--fp <n>` (JSON:
  `expect_fingerprint`): the step is refused with `stale_target` unless
  the target's fingerprint is still `n`.
- `press <target>` and `long_press <target> [--duration-ms <n>]` accept
  `--within <x>,<y>` (JSON: `within: {"x": x, "y": y}`): aim that many
  logical points from the target's top-left instead of its centre. `x` and
  `y` are finite, non-negative numbers. This is a field capability, not a
  new wire op: before the first wave the client reads `hello.features` once
  and refuses the whole run if any step needs a missing non-legacy feature.
  It sends `within` only to a host listing `press_within`; against any other
  host it refuses before sending, because a 0.4.1 host would ignore the
  field and press the centre. `AgentClient::as_written()` deliberately skips
  all local refusals, including this preflight, and would send `within` to
  an older host exactly as written; use it only when that wire behaviour is
  intended. The target-independent `x` / `y` point fields remain ignored
  when `target` is set and are not reused
  for this aim.
- `press` accepts `--button primary|secondary` (JSON: `button`) and
  `press` / `click` / `key` accept `--mod <ctrl|shift|alt|cmd>`
  (JSON: `modifiers`), repeatable for a chord. Both are the additive
  field capabilities of [PROTOCOL.md](PROTOCOL.md): absent/primary/empty
  is exactly the pre-feature input and gates nothing; a secondary button
  or a non-empty chord is sent only to a host listing `secondary_press`
  or `modifiers`, and the preflight refuses the run before the first
  wave otherwise. A repeated `--mod` and a repeated `--button` are
  refused, as on the wire. `long_press` takes neither — a held secondary
  press has no portable meaning — and `click` takes no `--button`: the
  secondary-press intent on a semantic host is `press --button secondary`.
- `type` accepts `--key-delay-ms <n>` (JSON: `key_delay_ms`): the text
  is [paced](#paced-typing), `n` milliseconds between two keys.
- `scroll <target> --dy <n> [--dx <n>]` is the JSON `scroll` op;
  `scroll_until <container> <pattern> --dy <n> [--max-steps <k>]` is the
  bounded loop in [Scrolling](#scrolling-and-bounded-scroll_until).
- `keybinding --id … --scope focused|global`, with `--confirm` for quit
  and `--activate` for focused only. `keybindings` lists the catalog.
- `assert <target>` takes `name=` / `value=` / `view=` / `role=` / `checked=` /
  `state="exact state"` / `states="one,two"` / `--absent` / `--visible` /
  `--in-viewport`. `state` and every `states` entry must exactly match an
  entry in the node's `states` list. `states` is comma-separated, must not be
  empty or contain empty entries, and each of `state=` / `states=` may appear
  at most once in one assert.
- `wait_until --timeout-ms N` takes the same fields as `assert`.
- `--screenshot` on a line marks the step.
- An unknown op, a missing argument, or a bad assert field is
  `recipe_parse`, with the line number in the message.

## Commands

| Command | Host | Token | Does |
| --- | --- | --- | --- |
| `recipe validate <path>` | Only with `--addr` / `--connect` / `--session` | No | Parse and check every rule above |
| `recipe plan <path> [--set k=v]… [--order-check]` | Only with `--addr` / `--connect` / `--session` | No | Validate, bind params, print the [plan](#plan) |
| `recipe run <path> [--set k=v]… [--yes] [--receipt-out FILE] [--screenshot-dir DIR [--screenshot-flagged]]` | Yes | Yes | Plan, run, print the [receipt](#receipt) |
| `recipe schema` | Only with `--addr` / `--connect` / `--session` | No | Print the recipe JSON Schema [specialized for the app's invokes](#a-schema-per-app-recipe-schema), for editors |
| `recipe resolve '<intent>'` | Only with `--addr` / `--connect` / `--session` | No | Experimental. Map prose to a schema-backed op, or fail |

All take `--schema PATH`. `recipe run` requires a non-empty
`GPUI_AGENT_TOKEN` or `--token`, the same value as the host. Whenever a
command has a host — `run` always, the others when a target is named —
the host's live invoke table is the authoritative schema source (see
[`invoke` and app schemas](#invoke-and-app-schemas)); a host without a
table leaves the files exactly as they were.

```bash
export GPUI_AGENT_TOKEN=dev-secret

gpui-agent recipe validate examples/recipes/todo-crud.json \
  --schema examples/schemas/todo.json
gpui-agent recipe plan examples/recipes/todo-crud.json \
  --schema examples/schemas/todo.json --set title="Buy milk"
gpui-agent recipe run examples/recipes/todo-crud.json \
  --schema examples/schemas/todo.json --set title="Buy milk"
```

Output contract:

| Outcome | Exit | stdout | stderr |
| --- | --- | --- | --- |
| `validate` ok | 0 | `{"ok": true, "name", "steps", "params" (names), "input_schema", "explicit_needs"}` | |
| `plan` ok | 0 | Plan JSON (or order-check JSON) | |
| `schema` ok | 0 | The generated recipe JSON Schema | |
| `run` ok | 0 | Receipt JSON, `ok: true` | |
| Rejected before running | 1 | Error envelope | `error: <text>` |
| `run`, a step failed | 1 | Partial receipt JSON, `ok: false` | `error: <text>` |

`--receipt-out FILE` writes the same receipt JSON to a file, on success
and on step failure.

MCP tools `recipe_validate`, `recipe_plan`, and `recipe_run` take
`recipe` (a JSON object, or recipe text), `set` (object of param name to
value), and `schema`; `recipe_run` also takes `yes`, `screenshot_dir`,
and `screenshot_flagged`. Results are the same JSON as the CLI's stdout.
Every failure is a tool result with `isError: true` whose text is the
error envelope, or for a failed step the partial receipt with top-level
`error` and `error_code` added.

### Screenshots

With `--screenshot-dir DIR`, the run asks the host for an app-surface
PNG after each step (with `--screenshot-flagged`, only steps marked
`screenshot`). Files are `001-<id>.png`, `002-<id>.png`, … and are
listed in the receipt. A host that lists the `screenshot_inline` feature
sends the PNG over the wire and the file is written in `DIR` on the
client. An older host writes the file itself, under its own screenshot
directory, and the receipt records the path that host reports. A host that cannot capture (headless, the daemon,
Linux and Windows desktop) reports `screenshot_unavailable` in the
receipt and writes no file; the run still succeeds. See
[RECORDING.md](RECORDING.md).

## Plan

Printed by `recipe plan`; `Plan` in Rust.

| Field | Meaning |
| --- | --- |
| `v` | Plan format version, `1` |
| `name`, `app` | From the recipe |
| `steps[]` | In execution order: `id`, bound `op`, `needs`, `effects` (`read` / `write` / `exit`), `schema`, `idempotent`, `screenshot`, `key_delay_ms` (when set) |
| `waves[]` | Step ids per wave |
| `requires_yes` | The plan has an exit effect |
| `fingerprint` | Identity of the bound plan |

`needs` in a plan includes the implicit previous-step edge of a recipe
without `needs`.

The fingerprint is `fnv1a64:` followed by 16 lowercase hex digits:
FNV-1a 64 over the canonical JSON of `{name, steps: [{id, op, needs}]}`
in execution order, where canonical means compact with object keys sorted
(unset optional op fields are absent; an explicit `null` is kept). It is the same on every platform and
toolchain, and changes when the name, a step, a bound value, or the
order changes. It is a correlation id for receipts and caches, not a
security digest.

## Receipt

Printed by `recipe run`; `Receipt` in Rust.

| Field | Meaning |
| --- | --- |
| `v` | Receipt format version, `1` |
| `ok` | Every step succeeded |
| `recipe` | Recipe name |
| `fingerprint` | The plan's fingerprint |
| `session_reused` | The client still held its TCP session after the last step |
| `steps[]` | Steps that ran: `id`, `ok`, `elapsed_ms`, `result`; on failure `error` and `error_code`; for ops that act, `delivery_status`; optional `screenshot` |
| `screenshots[]` | `path`, `ok`, `error` for each requested capture |
| `elapsed_ms` | Wall time of the run |

When a step fails the receipt is partial: steps that ran are listed, the
failed step is last (or among its read-only wave), and later steps are
absent.

## Errors

A recipe rejected before anything runs produces this envelope:

```json
{ "ok": false, "error_code": "recipe_unknown_field", "error": "recipe json: step `b` has unknown field `need` for op `snapshot`", "step": "b" }
```

`step` is present when the error is about one step. In Rust this is
`RecipeError { code, message, step }`, and `lint_recipe` returns every
violation rather than the first.

| `error_code` | Raised by | Meaning |
| --- | --- | --- |
| `recipe_io` | all | A recipe or schema file could not be read |
| `recipe_parse` | all | Not valid JSON / `.wants`, a JSON key written twice in one object (in a recipe file, recipe text, or an MCP recipe tool's request), or a field has the wrong type |
| `recipe_unknown_field` | all | A key the recipe format or the step's op does not have |
| `recipe_unsupported_version` | validate | `v` is not `1` |
| `recipe_invalid` | validate | Empty name, no steps, or more than 256 steps |
| `recipe_invalid_step` | validate | Step id empty, duplicated, or containing a `$param` |
| `recipe_invalid_needs` | validate | `needs` entry unknown, duplicated, self, or containing a `$param` |
| `recipe_cycle` | validate | `needs` form a cycle |
| `recipe_invalid_param` | validate, `--set` | Param name invalid, duplicated, unused, or undeclared; bad typed-param declaration; `--set` malformed or repeated |
| `recipe_unknown_invoke` | validate | `invoke` name is not a registered invoke schema |
| `recipe_invalid_args` | validate, plan | `invoke` args missing, unknown, or of the wrong type |
| `recipe_unconfirmed` | validate, run | Quit keybinding without `confirm`, or an exit plan without `--yes` |
| `recipe_missing_param` | plan, run | A required param has no value |
| `recipe_unknown_param` | plan, run | A value for a param the recipe does not declare |
| `recipe_invalid_param_value` | plan, run | A value fails its param's `type`, `enum`, or `pattern`, or does not convert to the arg's schema type |
| `recipe_invalid_schema` | all | A `--schema` file is invalid or redefines a name — including an unknown argument-spec key/type or an embedded JSON Schema that does not compile — or a live invoke table repeats a name / collides with a protocol op or stable id |
| `recipe_live_schema` | all | The target host's live invoke table could not be read (connect, auth, or a malformed reply) — no silent file fallback |
| `recipe_unresolved` | resolve | The intent did not map to exactly one op |

`plan` and `run` validate first, so they can raise every `validate`
code. A step that fails **during** a run carries the protocol's own
codes (`assert_failed`, `not_found`, `timeout`, `connect_failed`, …) in
the receipt, not a `recipe_*` code.

## Rust API

```rust
use std::collections::BTreeMap;
use gpui_agent_recipe::{RunOptions, compile_plan, parse_recipe, run_plan};

let recipe = parse_recipe("examples/recipes/todo-crud.json".as_ref())?;
let set = BTreeMap::from([("title".to_string(), "Buy milk".to_string())]);
let plan = compile_plan(&recipe, &set, &registry)?;   // validates first
let receipt = run_plan(&mut client, &plan, &RunOptions::new())?;
```

- Parse with `parse_recipe`, `parse_recipe_source`, `Recipe::from_json`,
  or `Recipe::from_value`. Plain `serde_json::from_str::<Recipe>` does
  not reject unknown step fields.
- `validate_recipe` returns the first violation; `lint_recipe` all of
  them.
- `run_plan` returns `RunError::Step { id, error, error_code, receipt }`
  with the partial receipt, or `RunError::NeedsYes`.

Migrating from 0.3:

| 0.3 | 0.4 |
| --- | --- |
| `Result<_, String>` | `Result<_, RecipeError>`; use `.code`, or `.to_string()` for the old text |
| `run_plan(client, plan, yes)` | `run_plan(client, plan, &RunOptions::new().with_yes(yes))` |
| `run_plan_with_screenshots(…, Some(&capture))` | `RunOptions::new().with_screenshots(Some(capture))` |
| Exhaustive `match` on `RunError`, `SchemaKind`, `Effect` | Add a `_` arm |
| Fingerprint: 16 hex digits, toolchain-dependent | `fnv1a64:<16 hex>`; stored 0.3 fingerprints do not match |
| Unused / undeclared `--set`, unknown fields, unused params accepted | Rejected; fix the recipe |

## Security

Recipes add no privilege: they make it cheaper to do what the CLI can
already do with the same token. Treat `recipe run` and MCP `recipe_run`
as equivalent to holding the token.

| Gate | Still true |
| --- | --- |
| Opt-in | Host needs `GPUI_AGENT=1` (release: `GPUI_AGENT_ALLOW_RELEASE=1`) |
| Bind | Loopback by default; remote needs `--allow-remote` and a token |
| Token | `recipe run` and `mcp` refuse to start without a client token. Every step is a normal request and is authorized on its own |
| Caps | Line, connection, idle, and mailbox caps are unchanged. The 256-step cap is extra |
| No OS input | `delivery` defaults to `semantic`; `virtual` is in-process. Screenshots are observe-only and never the desktop |
| No shell | Validate, plan, run, and resolve never spawn a process. `invoke` is an in-process host callback, and only for names in the schema |
| Live reads | The only network read validation adds is the read-only `invokes` op, and only when a target host was already named (`--addr` / `--connect` / `--session`, or `recipe run` / `mcp` which are host-connected by definition). Offline validation dials nothing |
| Exit | Plans with an exit effect require `--yes` |

Full threat model: [SECURITY.md](SECURITY.md#recipes).

## Tests and CI

```bash
cargo test -p gpui-agent-recipe -p gpui-agent-cli
GPUI_AGENT=1 GPUI_AGENT_TOKEN=ci-p4-token ./scripts/ci-recipe.sh
```

`ci-recipe.sh` runs `examples/recipes/todo-crud.json` against
`todo-headless` and fails unless the receipt has `ok: true` and
`session_reused: true`. It runs in `.github/workflows/ci.yml`. Benches:
`cargo bench -p gpui-agent-recipe --bench recipe_plan -- --quick`
([PERF.md](PERF.md)).

Both samples assume a fresh, empty todo list (`todo-item-1`, `id=1`);
restart the host before a second run.

## Non-goals

- A wire `batch` op, or parallel execution on several connections.
- An LLM planner, goal solver, or world-model compiler.
- Resume from a partial receipt, idempotency keys, or retries.
- Shell or filesystem steps.
