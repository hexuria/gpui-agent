# Changelog

## 0.6.0

The wire is additive — a pre-feature client never sends the `invokes` op, a pre-feature host refuses
it with `unsupported_op`, and invoke calls to a host without a table pass to `dispatch` unchecked,
exactly as before. The Rust API is breaking because `Op` stays exhaustive (the documented convention)
while gaining `Op::Invokes`: a downstream `match` without a wildcard arm gains a variant to handle.
The same convention makes `Op::Press`, `Op::Click` and `Op::Key` gaining `button` / `modifiers` and `Op::Type` gaining `placement` / `replace` breaking for struct literals (`button: PressButton::Primary`, `modifiers: Vec::new()`, the placement markers, or `..`), exactly as 0.5.0's fields were. The release also adds public invoke types rather than changing existing ones: `gpui_agent::invoke`'s
`InvokeSpec`, `InvokeArg`, `InvokeArgType`, `InvokeEffect`, `check_invoke_args` and
`invoke_table_json`, the `AgentHost::invokes` trait method (defaulted — no implementor breakage),
`AgentClient::invoke_table`, `INVOKES_FEATURE`, and `gpui_agent_recipe`'s `merge_live_invokes`,
`Registry::merge_live_table`, `registry_from_invoke_table`, `op_schema_from_invoke` and
`schema_file_json_from_invoke_table`.

- **Secondary press and input modifiers (#143).** `Op::Press`/`Op::LongPress`/`Op::Click` gain an
  optional `button` (`primary` default, `secondary` for right-click / Control-click) and
  `Op::Press`/`Op::Click`/`Op::Key` gain optional `modifiers`; both are capability-gated
  (`secondary_press`, `modifiers` in `hello.features`), so a pre-feature host is never sent input it
  would misread, and an explicit chord a host cannot deliver is refused rather than degraded to bare
  keys. The todo reference host proves the shape honestly (Control-click maps to secondary press,
  select-all chords implemented, unsupported chords refused), and recipes, `.wants`, the CLI, MCP
  and the editor schema carry the same fields.
- **Type placement, replacement and caret read-back.** `type` chooses where text lands with
  marker-notation placements (`^` caret, `[`/`]` selection in `--view`-style notation), `replace`
  selects an occurrence of old text and types over it, editable snapshots carry caret/selection
  read-back with strict offsets, `assert --view` checks the marked-up editable value, and cursor
  movement keys round out editing. Semantic and virtual delivery are both covered in the todo host.
- **System UI in snapshot refs (#144).** `snapshot --refs` lists host system UI a platform surfaces
  (the text-editing menu's fixed items) under the same short refs as app nodes, bounded so system
  rows cannot crowd out the app's own refs; meaningful filtering is preserved for them.

- **Per-app recipe schemas: `gpui-agent recipe schema`.** Prints `schemas/recipe.v1.schema.json`
  specialized for an app's invokes, so an editor or any JSON Schema validator can check an invoke
  step's `args` before `recipe validate` runs. The generic `invoke` step branch is replaced by one
  branch per invoke the registry knows: `name` pinned as a `const`, `args` built from the argument
  specs (top-level types, `required` the union of the schema's list and the specs marked required,
  embedded per-argument JSON Schemas reflected and composed with the type, closed
  `additionalProperties` when the invoke lists its args — including `"args": {}` — and open when it
  does not), a string holding a `$param` placeholder admitted for every typed argument, the `args`
  key itself required when the invoke has required arguments, and `null` accepted when it has none —
  mirroring validation reading missing or null `args` as `{}`. The invoke metadata is the same
  registry validation uses: `--schema` files offline, the live host table merged in when a target is
  named on the command line — never from ambient `GPUI_AGENT_ADDR`/`GPUI_AGENT_SESSION` alone.
  `gpui-agent-recipe` gains the public `base_recipe_schema` and `recipe_schema_for_registry`; the
  base schema is embedded in the crate (a test keeps it byte-identical to the workspace file) so the
  published binary carries it. Generation compiles the schema offline before printing, and embedded
  argument schemas using internal `$ref`/`$dynamicRef` keep their resource semantics through a
  preserved or generated deterministic `urn:` `$id`. A recursive generated probe mirrors validation's
  nested-placeholder escape hatch for embedded object/array arguments. The generated schema stays an
  editor aid: exact `$$` escaping and `$<step>.node` reference rules, unknown `needs`, cycles and
  param usage remain `recipe validate`'s job, and the one-directional contract (what validation
  accepts, the schema accepts) is pinned by the document-level parity test against the generated todo
  schema.

- **Host-declared invoke tables.** A host declares each invoke once — name, description, effects,
  argument specs — in `AgentHost::invokes`, and everything reads the one table: the read-only
  `invokes` op serves it (`AgentClient::invoke_table` parses it), the shared dispatch runs
  `check_invoke_args` against it before `dispatch` sees a call (an unknown name, a missing required
  argument, an undeclared name, or a mistyped value is refused centrally), and
  `schema_file_json_from_invoke_table` exports the `{"schemas":[…]}` file `--schema` reads. A host
  with an empty table is indistinguishable from a pre-feature host: the op is refused with
  `unsupported_op` and invoke calls pass unchecked. A foreign host's successful `{"invokes": []}` is
  a permitted empty-table representation and merges as no rows. Table rows naming a protocol op or
  repeating an argument name are refused everywhere (merge, conversion, export), as are rows
  colliding with a registered non-invoke schema of the same name.
- **Live recipe validation.** `recipe validate` / `plan` / `resolve` with a target, `recipe run`
  always, and every MCP recipe tool read the host's table before validating. The merge is closed:
  live rows replace same-name file rows wholesale, and file-only invoke rows are pruned — validation
  can no longer approve invokes the connected host's gate would reject. Non-invoke rows (stable ids,
  protocol ops) are untouched, and a host without a table leaves validation exactly the files'. A
  table that cannot be read is `recipe_live_schema`, never a silent file fallback.
- **Embedded invoke-argument JSON Schemas.** `InvokeArg` and recipe `ArgSchema` gain optional
  additive `schema` metadata: a standard JSON Schema value (object or boolean) describing what is
  inside an object/array/other argument. It round-trips through `Op::Invokes`,
  `op_schema_from_invoke`, and `schema_file_json_from_invoke_table`. `gpui-agent-recipe` compiles it
  when schema rows validate/load and checks values in `check_invoke_args`; malformed embedded schemas
  are `recipe_invalid_schema`, and value violations are `recipe_invalid_args`. Compilation is
  explicitly offline — external `http`/`file` `$ref`s fail rather than reading the network or
  filesystem, however cargo feature unification resolves jsonschema's retrieval features — and bounds
  fancy-regex backtracking, so hostile `pattern`s error instead of stalling validation. Registered
  schemas cache the compiled validator instead of recompiling per step. Values containing nested
  `$param`s skip deep validation until binding, then validate as substituted — nested placeholders
  remain strings because no speculative deep coercion was added; values containing a `$<step>.node`
  reference skip deep validation entirely, since the reference binds only at runtime. `"schema":
  null` is rejected on the wire and in schema files — the key is either a JSON Schema or absent. The
  live host pre-dispatch gate intentionally remains names/top-level types only.
- **Schema validation now fails closed (compatibility tightening).** Unknown keys in an argument
  spec and unknown top-level type spellings are `recipe_invalid_schema` at load/validation rather
  than silent pass-throughs. The accepted spellings are `string`, `number`, `integer`, `bool`,
  `boolean`, `object`, `array`, and explicit `any`. Files that relied on misspelled types or ignored
  sibling keys such as `items`/`properties` must move that content under `schema`.
- **`integer` todo ids.** `todo.toggle` / `todo.delete` declare their `id` argument as `integer`
  (was `number`) in the demo table, the built-in todo registry, and `examples/schemas/todo.json`;
  fractional ids now fail validation and the pre-dispatch gate instead of the handler's `u64`
  narrowing.

## 0.5.0

The recipe wire is unchanged for recipes that use neither `within` nor the new input fields: they
validate and run as before, with the same plan fingerprint. The Rust API is breaking because
`Op::Press` and `Op::LongPress` have a new public field in the combined release and `Op::Press`,
`Op::Click` and `Op::Key` gain `button` / `modifiers`: struct literals need `within: None` /
`button: PressButton::Primary` / `modifiers: Vec::new()`, and exhaustive matches need `..`. `Op`'s
`feature()` helper is joined by `features()`, the multi-capability answer gating now reads.

- **Bounded scroll-until.** `.wants` gains `scroll <target> --dy <n> [--dx <n>]`, the JSON `scroll`
  op it already had. JSON and `.wants` gain `scroll_until` (`scroll_until <container> <pattern>
  --dy <n> [--dx <n>] [--max-steps <k>]`). The runner snapshots first, sends ordinary `scroll` and
  `snapshot` requests, and searches only the container's visible descendants. A match must be the
  whole stable id or whole visible text of the regex-lite pattern and, when geometry exists, intersect
  the container's bounds. `max_steps` is 1 to 50 (default 10); zero deltas, repeated `.wants` flags,
  a container that does not move after two scrolls, and a 60 second overall budget are refused or
  stopped clearly. Success carries the matched node id; a dependent step can use `$<step>.node`.
  There is no wire `scroll_until` op, so hosts need no new capability. `$<step>.node` references imply their dependency and may be used in a later `until`; they never pipeline. Not-found uses `scroll_until_not_found`.
- **Aim inside a press target.** `press` and `long_press` may carry optional `within: {"x", "y"}`
  (`.wants`: `--within <x>,<y>`), a finite, non-negative point in the target's own frame in logical
  points from its top-left. Absent means centre as before. The client gates the field on the new
  `press_within` `hello.features` capability. Before the first wave a recipe run reads the features
  once and refuses the whole run, listing every step whose missing feature has no safe legacy spelling;
  nothing after `hello` reaches the host. `AgentClient::as_written()` deliberately skips all local
  refusals, including that preflight, and would send `within` to an older host exactly as written.
- **Secondary press and key modifiers.** `press` gains optional `button` (`"primary"` default,
  `"secondary"` — right-click / Control-click, gated on the new `secondary_press` `hello.features`
  capability) and `press`, `click` and `key` gain optional `modifiers` (a list of the portable
  spellings `ctrl`, `shift`, `alt`, `cmd`, gated on the new `modifiers` capability; repeats and
  unknown spellings are wire errors, explicit `null` is refused). Both are additive field
  capabilities in the `within` pattern: absent/primary/empty is byte-identical to the pre-feature
  wire and gates nothing, because a pre-feature host ignoring the key still does exactly what was
  asked, while the non-default shape is *different input* and is refused unless the host lists the
  feature. One op can need several capabilities at once — `Op::features` (plural) is the answer
  gating, the recipe preflight and the shared dispatch now read — and `AgentClient`'s refusal names
  the missing capability and the protocol boundary, as `press_within`'s does. The legacy `invoke`
  rewrite refuses a secondary or modified press rather than delivering it bare. `click` stays
  button-less (a semantic activation, not a platform press) and `long_press` stays primary-only: a
  held secondary press has no portable meaning across the platforms the protocol spans. Virtual
  delivery carries no modifiers in this slice — a modified virtual input is refused rather than
  dropped (SECURITY I1 is unchanged: synthesizing arbitrary chords is a security decision of its
  own). `.wants` gains `press --button secondary` and repeatable `--mod <ctrl|shift|alt|cmd>` on
  `press` / `click` / `key` (repeated flags and misuse on other ops are refused), the CLI gains the
  same `--button` / `--mod` flags, the MCP `press` / `click` / `key` tools accept the fields, and
  both schema copies admit them (parity-pinned). The todo host is the reference implementation: it
  lists both capabilities, maps Control-click to the secondary press (the macOS mapping), answers a
  secondary press on a todo item with the menu its actions would fill plus an event-ring entry,
  implements the select-all chord (`ctrl+a` / `cmd+a`) on the draft input, and refuses every other
  chord instead of delivering the bare input.
- **Numeric params.** JSON numeric recipe fields `x`, `y`, `within.x`, `within.y`, `dx`, `dy`,
  `duration_ms`, `key_delay_ms`, and `max_steps` may be exactly `$param` (JSON only; `.wants` numeric flags remain literal numbers); the value is bound before
  the field's numeric validation and is still checked as finite, integral where required, and in range.
- **State assertions.** `assert` and `wait_until` are gated by the host `assert_states` capability when `state` or `states` is set and accept optional `state` (one exact state string) and
  `states` (a list whose entries must all be present), matched against `UiNode.states`; `.wants` accepts
  `state="exact state"` and `states="one,two"`. Omitting them leaves validation and fingerprints unchanged.
  This adds public `AssertSpec` fields, so direct struct literals without `..` need them.
- **Read-back pinning.** No behavior change: `Client::act` documents and tests that a target gone after
  a click or press is a verified change (`after.exists == false`), not a failure.


## 0.4.1

Recipes, additive: a 0.4.0 recipe validates and runs as before, with the same plan fingerprint.

- **Paced typing.** A `type` step may carry `key_delay_ms` (`.wants`: `--key-delay-ms <n>`). The client then
  types its text one character per ordinary `type` request, that many milliseconds apart, as a person types. No
  wire change: 0.4.0 hosts take it. See [docs/RECIPES.md](docs/RECIPES.md#paced-typing).
  - The target is focused once. Later keys go to the box the key before went to, or to the next text box after it
    in the same group when the focus moved on to it (a code box's next cell), so a filled box keeps its caret after
    the typed text and a code box gets one digit per cell. Focus that goes anywhere else stops the step
    (`delivery_uncertain`, "the focus left ... for ..."): to a field directly on a window, page or dialog, after a
    `\n` or `\t` key, or back or past the next box.
  - A virtual step checks every character has a keystroke before the first key.
  - A refusal after the first key is reported as `delivery_uncertain`, with how many keys reached the app.
  - `key_delay_ms` is 1 to 10000 (refused at parse otherwise, and on any op but `type`), and one step's pauses
    together at most 120000 ms (`MAX_PACED_TYPE_MS`, refused when planned).
  - `schemas/recipe.v1.schema.json` lists the field on `type` with the same bounds.
- **todo demo host:** a virtual `type` or `key` into the text input that already has the focus no longer clicks
  it again.

A 0.4.0 client refuses `key_delay_ms` (`recipe_unknown_field`): install gpui-agent-cli 0.4.1 to run paced recipes.

## 0.4.0

Recipes stable: see [docs/RECIPES.md](docs/RECIPES.md#stability).
