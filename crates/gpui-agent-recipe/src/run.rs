use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_agent::client::AgentClient;
use gpui_agent::protocol::{DeliveryMode, Op, Response};
use gpui_agent::tree::UiNode;
use gpui_agent::{CallFailure, DeliveryStatus, error_code_of};
use thiserror::Error;

use crate::plan::{Plan, PlannedStep};
use crate::receipt::{RECEIPT_FORMAT_VERSION, Receipt, ScreenshotReceipt, StepReceipt};
use crate::recipe::STEP_NODE_REF_MARKER;
use crate::schema::Effect;

/// Why a plan run stopped before completing.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RunError {
    /// The recipe declares shutdown/exit effects and `yes` was not set.
    #[error("recipe has shutdown/exit effects; pass --yes to run it")]
    NeedsYes,
    /// A capability every copy of the run needs is absent. Nothing after
    /// `hello` reached the host.
    #[error("unsupported_op: recipe steps before the first wave: {0}")]
    Unsupported(String),
    /// `hello.features` could not be read; nothing after the failed hello
    /// attempt reached the host.
    #[error("{0}")]
    PreflightHello(String),
    /// A step's request failed; carries the receipt so far.
    #[error("step `{id}` failed: {error}")]
    Step {
        /// The failing step's id.
        id: String,
        /// Host-returned or transport error text.
        error: String,
        /// Stable code of the failure ([`gpui_agent::error_code`]).
        error_code: String,
        /// Receipt so far; a failed pipelined read wave keeps every
        /// reply of that wave, including steps after the failing one.
        receipt: Box<Receipt>,
    },
}

/// After selected recipe steps, ask the host to write an app-surface PNG.
///
/// Default (dir set): every step. `flagged_only`: only steps with
/// `screenshot: true` in JSON / `--screenshot` in wants.
///
/// Build with [`ScreenshotCapture::new`]; new options arrive as new setters.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ScreenshotCapture {
    /// Directory the step PNGs are written into.
    pub dir: PathBuf,
    /// True: only steps flagged `screenshot: true` are captured.
    pub flagged_only: bool,
}

impl ScreenshotCapture {
    /// Capture after every step, into `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            flagged_only: false,
        }
    }

    /// Capture only after steps flagged `screenshot: true` (or after every
    /// step again).
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "the flag mirrors the CLI's --screenshot-flagged"
    )]
    pub fn with_flagged_only(mut self, flagged_only: bool) -> Self {
        self.flagged_only = flagged_only;
        self
    }

    /// Filename `{index:03}-{sanitized step id}.png` under `dir`.
    pub fn step_path(&self, index: u32, step_id: &str) -> PathBuf {
        self.dir
            .join(format!("{index:03}-{}.png", sanitize_step_id(step_id)))
    }

    fn wants(&self, step: &PlannedStep) -> bool {
        !self.flagged_only || step.screenshot
    }
}

/// How [`run_plan`] executes a plan. Build with [`RunOptions::new`] and
/// the `with_*` setters; new options arrive as new setters.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct RunOptions {
    /// Allow plans with exit effects (`shutdown`, a quit keybinding).
    pub yes: bool,
    /// Per-step app-surface PNG capture.
    pub screenshots: Option<ScreenshotCapture>,
}

impl RunOptions {
    /// Defaults: exit effects refused, no screenshots.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allow (or refuse) plans with exit effects.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "the flag mirrors the CLI's --yes"
    )]
    pub fn with_yes(mut self, yes: bool) -> Self {
        self.yes = yes;
        self
    }

    /// Capture an app-surface PNG after steps.
    #[must_use]
    pub fn with_screenshots(mut self, screenshots: Option<ScreenshotCapture>) -> Self {
        self.screenshots = screenshots;
        self
    }
}

/// Execute a compiled plan on one reused TCP session.
///
/// Each step is still a normal protocol request (token, version, caps).
/// All-Read waves (no `Write`/`Exit`, no `--screenshot-dir`) use
/// [`AgentClient::rpc_pipeline`](gpui_agent::client::AgentClient::rpc_pipeline)
/// to hide localhost RTT. Write, Exit, mixed, and screenshot-dir waves stay
/// sequential fail-fast (no later sibling). A failed wave does not start the
/// next one. The recipe layer never talks to a shell and never skips
/// `authorize_request`.
///
/// # Errors
/// [`RunError::NeedsYes`] on shutdown/exit effects without `yes`;
/// [`RunError::Step`] on the first failing request.
///
/// # Panics
/// On a wave/id mismatch between the plan and its schedule (a bug,
/// not reachable via host failures).
///
/// The client best-effort creates `screenshots.dir`. A host that lists
/// `screenshot_inline` sends the PNG over the wire and the client writes
/// it there. Any other host is sent only a filename and writes under its
/// own screenshot directory; the receipt then records the path the host
/// reports.
#[expect(
    clippy::too_many_lines,
    reason = "one sequential wave loop; splitting pipeline/sequential paths would duplicate the step accounting"
)]
/// Screenshot unavailability is recorded on the receipt and does **not**
/// fail the recipe. No fake PNG is written.
pub fn run_plan(
    client: &mut AgentClient,
    plan: &Plan,
    options: &RunOptions,
) -> Result<Receipt, RunError> {
    let screenshots = options.screenshots.as_ref();
    if plan.requires_yes && !options.yes {
        return Err(RunError::NeedsYes);
    }

    let needs_preflight = plan.steps.iter().any(|step| !step.op.features().is_empty());
    if needs_preflight && !client.is_as_written() {
        let features = client.features().map_err(RunError::PreflightHello)?;
        let mut missing = Vec::new();
        for step in &plan.steps {
            for feature in step.op.features() {
                if features.iter().any(|listed| listed == feature) {
                    continue;
                }
                // Capability-less 0.1 hosts receive the legacy invoke spelling
                // where one exists. A host using this dispatcher advertises
                // `screenshot_inline`; there a missing feature is a refusal, not
                // a legacy rewrite. Field capabilities such as `press_within`,
                // `secondary_press` and `modifiers` deliberately have no safe
                // fallback.
                if step.op.legacy_invoke().is_some()
                    && !features.iter().any(|listed| listed == "screenshot_inline")
                {
                    continue;
                }
                let entry = format!("step `{}` needs `{feature}`", step.id);
                if !missing.contains(&entry) {
                    missing.push(entry);
                }
            }
        }
        if !missing.is_empty() {
            return Err(RunError::Unsupported(missing.join("; ")));
        }
    }

    let mut shot_transport = ShotTransport::HostFile;
    if let Some(capture) = screenshots {
        let _ = std::fs::create_dir_all(&capture.dir);
        if client
            .features()
            .is_ok_and(|features| features.iter().any(|f| f == "screenshot_inline"))
        {
            shot_transport = ShotTransport::Inline;
        }
    }

    let started = Instant::now();
    let mut receipt = Receipt {
        v: RECEIPT_FORMAT_VERSION,
        ok: true,
        recipe: plan.name.clone(),
        fingerprint: plan.fingerprint.clone(),
        session_reused: false,
        steps: Vec::with_capacity(plan.steps.len()),
        screenshots: Vec::new(),
        elapsed_ms: 0,
    };

    let mut shot_index = 0u32;
    let mut result_nodes = BTreeMap::new();
    for wave in &plan.waves {
        let wave_steps: Vec<&PlannedStep> = wave
            .iter()
            .map(|id| {
                plan.steps
                    .iter()
                    .find(|step| step.id == *id)
                    .expect("wave id is a planned step")
            })
            .collect();
        if wave_can_pipeline(&wave_steps, screenshots) {
            let mut effective_ops = Vec::with_capacity(wave_steps.len());
            for step in &wave_steps {
                match substitute_step_nodes(&step.op, &result_nodes, &step.node_refs) {
                    Ok(op) => effective_ops.push(op),
                    Err(failure) => {
                        receipt.ok = false;
                        receipt.elapsed_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        return Err(RunError::Step {
                            id: step.id.clone(),
                            error: failure.error,
                            error_code: failure.error_code,
                            receipt: Box::new(receipt),
                        });
                    }
                }
            }
            let ops: Vec<&Op> = effective_ops.iter().collect();
            let step_started = Instant::now();
            match client.rpc_pipeline(&ops) {
                Ok(resps) => {
                    receipt.session_reused = client.has_session();
                    let elapsed =
                        u64::try_from(step_started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let mut failed: Option<(String, String, String)> = None;
                    for (step, resp) in wave_steps.iter().zip(resps) {
                        let ok = resp.ok;
                        let error = resp.error.clone();
                        let error_code = resp.code().map(str::to_string);
                        if !ok && failed.is_none() {
                            failed = Some((
                                step.id.clone(),
                                error.clone().unwrap_or_else(|| "request failed".into()),
                                error_code
                                    .clone()
                                    .unwrap_or_else(|| gpui_agent::error_code::HOST_ERROR.into()),
                            ));
                        }
                        receipt.steps.push(StepReceipt {
                            id: step.id.clone(),
                            ok,
                            error,
                            error_code,
                            // Pipelined waves are read-only: nothing to deliver.
                            delivery_status: None,
                            elapsed_ms: elapsed,
                            result: resp.result,
                            screenshot: None,
                        });
                    }
                    if let Some((id, error, error_code)) = failed {
                        receipt.ok = false;
                        receipt.elapsed_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        return Err(RunError::Step {
                            id,
                            error,
                            error_code,
                            receipt: Box::new(receipt),
                        });
                    }
                }
                Err(error) => {
                    receipt.ok = false;
                    receipt.session_reused = client.has_session();
                    let first = wave_steps[0];
                    receipt.steps.push(StepReceipt {
                        id: first.id.clone(),
                        ok: false,
                        error_code: Some(error_code_of(&error).to_string()),
                        delivery_status: None,
                        error: Some(error.clone()),
                        elapsed_ms: u64::try_from(step_started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                        result: None,
                        screenshot: None,
                    });
                    receipt.elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    return Err(RunError::Step {
                        id: first.id.clone(),
                        error_code: error_code_of(&error).to_string(),
                        error,
                        receipt: Box::new(receipt),
                    });
                }
            }
            continue;
        }

        for step in wave_steps {
            let step_started = Instant::now();
            shot_index += 1;
            let mut effective_step = step.clone();
            effective_step.op =
                match substitute_step_nodes(&step.op, &result_nodes, &step.node_refs) {
                    Ok(op) => op,
                    Err(failure) => {
                        receipt.ok = false;
                        receipt.elapsed_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        return Err(RunError::Step {
                            id: step.id.clone(),
                            error: failure.error,
                            error_code: failure.error_code,
                            receipt: Box::new(receipt),
                        });
                    }
                };
            if let Some(until) = &mut effective_step.until {
                *until = substitute_step_nodes_in_until(until, &result_nodes, &step.node_refs);
            }
            match send_step(client, &effective_step) {
                Ok(resp) => {
                    receipt.session_reused = client.has_session();
                    let ok = resp.ok;
                    let error = resp.error.clone();
                    let error_code = resp.code().map(str::to_string);
                    let result_node = resp
                        .result
                        .as_ref()
                        .and_then(|result| result.get("node"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    let screenshot =
                        capture_screenshot(client, screenshots, shot_transport, shot_index, step);
                    if let Some(shot) = screenshot.clone() {
                        receipt.screenshots.push(shot);
                    }
                    if ok && let Some(node) = result_node {
                        result_nodes.insert(step.id.clone(), node);
                    }
                    receipt.steps.push(StepReceipt {
                        id: step.id.clone(),
                        ok,
                        error: error.clone(),
                        error_code: error_code.clone(),
                        delivery_status: resp.delivery_status,
                        elapsed_ms: u64::try_from(step_started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                        result: resp.result,
                        screenshot,
                    });
                    if !ok {
                        receipt.ok = false;
                        receipt.elapsed_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        return Err(RunError::Step {
                            id: step.id.clone(),
                            error: error.unwrap_or_else(|| "request failed".into()),
                            error_code: error_code
                                .unwrap_or_else(|| gpui_agent::error_code::HOST_ERROR.into()),
                            receipt: Box::new(receipt),
                        });
                    }
                }
                Err(failure) => {
                    let error = failure.error;
                    let error_code = failure.error_code;
                    receipt.ok = false;
                    receipt.session_reused = client.has_session();
                    let screenshot =
                        capture_screenshot(client, screenshots, shot_transport, shot_index, step);
                    if let Some(shot) = screenshot.clone() {
                        receipt.screenshots.push(shot);
                    }
                    receipt.steps.push(StepReceipt {
                        id: step.id.clone(),
                        ok: false,
                        error: Some(error.clone()),
                        error_code: Some(error_code.clone()),
                        delivery_status: failure.delivery_status,
                        elapsed_ms: u64::try_from(step_started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                        result: None,
                        screenshot,
                    });
                    receipt.elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    return Err(RunError::Step {
                        id: step.id.clone(),
                        error,
                        error_code,
                        receipt: Box::new(receipt),
                    });
                }
            }
        }
    }

    receipt.elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    receipt.session_reused = client.has_session();
    Ok(receipt)
}

/// The longest a paced `type` may take, its pauses together
/// (`key_delay_ms` times the keys after the first): two minutes.
/// [`crate::compile_plan`] refuses a longer one before anything is sent.
pub const MAX_PACED_TYPE_MS: u64 = 120_000;

/// The pauses of a paced `type` of `text` at `delay` ms, together.
pub(crate) fn paced_type_ms(text: &str, delay: u64) -> u64 {
    let pauses = u64::try_from(paced_keys(text).len().saturating_sub(1)).unwrap_or(u64::MAX);
    pauses.saturating_mul(delay)
}

/// Sends one sequential step: its op as one request, or a paced `type`
/// ([`PlannedStep::key_delay_ms`]) as one `type` request per character,
/// `key_delay_ms` apart, as a person types.
///
/// - **All or nothing before the first key:** a virtual step whose text
///   has a character with no keystroke (`text_keystrokes`) fails before
///   any key is sent, as one virtual `type` does.
/// - **The focus is the target's once:** the first key goes to the step's
///   target, which the host focuses. A later key goes to the box the key
///   before went to, or to the next text box after it that the focus moved
///   on to (the next cell of a code box), read from a snapshot before the
///   key: a host that focuses only an unfocused `type` target never presses
///   the box again, so the caret stays after the typed text
///   ([`next_key_target`]). Focus that goes anywhere else stops the step as
///   a partial delivery.
/// - Between that snapshot and the key the focus could still move (an
///   app's own timer): the key is not gated on a fingerprint, since the
///   value a controlled input echoes back may change in that window.
/// - **A key the host refuses stops the step.** After the first key that
///   is a partial delivery: the error says how many keys reached the app
///   and the status is `delivery_uncertain`, so a caller does not retry
///   the whole text on top of what was typed.
/// - Only the first key carries the step's fingerprint gate: each key
///   changes the node's value, and so its fingerprint.
struct UntilScan {
    node: Option<String>,
    rev: Option<u64>,
    signature: u64,
}

fn collect_container_matches<'a>(node: &'a UiNode, target: &str, matches: &mut Vec<&'a UiNode>) {
    if !node.visible {
        return;
    }
    if node.id == target || node.name == target {
        matches.push(node);
    }
    for child in &node.children {
        collect_container_matches(child, target, matches);
    }
}

/// Find the visible container named by `target`. Stable ids outrank visible
/// names, and repeated matches are ambiguous instead of first-depth-first luck.
fn find_container<'a>(roots: &'a [UiNode], target: &str) -> Result<Option<&'a UiNode>, String> {
    let mut matches = Vec::new();
    for root in roots {
        collect_container_matches(root, target, &mut matches);
    }
    let ids: Vec<&UiNode> = matches
        .iter()
        .copied()
        .filter(|node| node.id == target)
        .collect();
    let (kind, candidates) = if ids.is_empty() {
        ("name", matches)
    } else {
        ("id", ids)
    };
    match candidates.as_slice() {
        [] => Ok(None),
        [node] => Ok(Some(*node)),
        many => Err(format!(
            "scroll_until container `{target}` is ambiguous: {} visible {kind} matches",
            many.len()
        )),
    }
}

fn bounds_inside_container(node: &UiNode, container: &UiNode) -> bool {
    if !container.bounds.has_area() {
        // Hosts that cannot measure geometry send zero container bounds;
        // visibility is the only honest signal there.
        return true;
    }
    if !node.bounds.has_area() {
        return false;
    }
    node.bounds.intersects(container.bounds)
}

fn matching_descendant(
    node: &UiNode,
    container: &UiNode,
    pattern: &regex_lite::Regex,
) -> Option<String> {
    for child in &node.children {
        if !child.visible {
            continue;
        }
        if (pattern.is_match(&child.id) || pattern.is_match(&child.name))
            && bounds_inside_container(child, container)
        {
            return Some(child.id.clone());
        }
        if let found @ Some(_) = matching_descendant(child, container, pattern) {
            return found;
        }
    }
    None
}

fn hash_part(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

#[expect(
    clippy::items_after_statements,
    reason = "the tree walk is local to the hash"
)]
fn movement_signature(node: &UiNode) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    fn walk(node: &UiNode, hash: &mut u64) {
        hash_part(hash, node.id.as_bytes());
        hash_part(hash, node.name.as_bytes());
        hash_part(hash, node.role.as_bytes());
        hash_part(hash, &[u8::from(node.visible)]);
        for part in [node.bounds.x, node.bounds.y, node.bounds.w, node.bounds.h] {
            hash_part(hash, &part.to_bits().to_le_bytes());
        }
        if let Some(value) = &node.value {
            hash_part(hash, value.as_bytes());
        }
        for child in &node.children {
            walk(child, hash);
        }
    }
    walk(node, &mut hash);
    hash
}

fn snapshot_scan(
    client: &mut AgentClient,
    target: &str,
    pattern: &regex_lite::Regex,
) -> Result<UntilScan, CallFailure> {
    let response = client.call(&Op::snapshot())?;
    let tree = response
        .tree
        .as_ref()
        .ok_or_else(|| CallFailure::from_message("scroll_until snapshot carried no tree"))?;
    let container = match find_container(&tree.nodes, target) {
        Ok(Some(container)) => container,
        Ok(None) => {
            return Err(CallFailure::with_code(
                format!("scroll_until container `{target}` is not visible in the snapshot"),
                gpui_agent::error_code::TARGET_GONE,
                Some(DeliveryStatus::NotDelivered),
            ));
        }
        Err(message) => {
            return Err(CallFailure::with_code(
                message,
                gpui_agent::error_code::BAD_REQUEST,
                Some(DeliveryStatus::NotDelivered),
            ));
        }
    };
    let node = matching_descendant(container, container, pattern);
    Ok(UntilScan {
        node,
        rev: response.rev.or(tree.rev),
        signature: movement_signature(container),
    })
}

/// Settle time formerly used between a scroll request and its snapshot.
#[deprecated(note = "scroll_until now polls for a visible subtree change")]
pub const SCROLL_UNTIL_SETTLE_MS: u64 = 50;
/// Longest quiet window spent waiting for one scroll's visible effect before
/// deciding the scroll did not move the container.
pub const SCROLL_UNTIL_EFFECT_TIMEOUT_MS: u64 = 250;
/// Interval between effect polls after one scroll.
pub const SCROLL_UNTIL_EFFECT_POLL_MS: u64 = 10;
/// Overall client-side budget for one bounded scroll loop.
pub const MAX_SCROLL_UNTIL_ELAPSED_MS: u64 = 60_000;

/// Run a recipe-only bounded scroll loop. The host receives only ordinary
/// `scroll` and `snapshot` requests; `scroll_until` itself is never wire-visible.
fn scroll_failure(mut failure: CallFailure, until: &str, scrolls_done: u64) -> CallFailure {
    failure.error = format!(
        "scroll_until `{until}` failed after {scrolls_done} scroll steps: {}",
        failure.error
    );
    if scrolls_done > 0 {
        failure.delivery_status = Some(DeliveryStatus::DeliveryUncertain);
    }
    failure
}

fn scroll_until_timeout(
    until: &str,
    scrolls_done: u64,
    last_rev: Option<u64>,
    budget_ms: u64,
) -> CallFailure {
    CallFailure::with_code(
        format!(
            "scroll_until `{until}` timed out after {budget_ms} ms and {scrolls_done} scroll steps; last snapshot revision {}",
            last_rev.map_or_else(|| "none".into(), |rev| rev.to_string())
        ),
        gpui_agent::error_code::TIMEOUT,
        Some(if scrolls_done == 0 {
            DeliveryStatus::NotDelivered
        } else {
            DeliveryStatus::DeliveryUncertain
        }),
    )
}

fn check_scroll_until_budget(
    started: Instant,
    until: &str,
    scrolls_done: u64,
    last_rev: Option<u64>,
    budget_ms: u64,
) -> Result<(), CallFailure> {
    if started.elapsed() >= Duration::from_millis(budget_ms) {
        return Err(scroll_until_timeout(
            until,
            scrolls_done,
            last_rev,
            budget_ms,
        ));
    }
    Ok(())
}

fn scroll_until_step(
    client: &mut AgentClient,
    step: &PlannedStep,
    until: &str,
) -> Result<Response, CallFailure> {
    scroll_until_step_with_budget(client, step, until, MAX_SCROLL_UNTIL_ELAPSED_MS)
}

#[expect(clippy::too_many_lines, reason = "one bounded scrolling state machine")]
fn scroll_until_step_with_budget(
    client: &mut AgentClient,
    step: &PlannedStep,
    until: &str,
    budget_ms: u64,
) -> Result<Response, CallFailure> {
    let Op::Scroll {
        target,
        x,
        y,
        dx,
        dy,
    } = &step.op
    else {
        return Err(CallFailure::from_message(
            "scroll_until requires a scroll op",
        ));
    };
    let max_steps = step
        .max_steps
        .unwrap_or(crate::recipe::DEFAULT_SCROLL_UNTIL_STEPS);
    if *dx == 0.0 && *dy == 0.0 {
        return Err(CallFailure::with_code(
            "scroll_until requires a non-zero dx or dy",
            gpui_agent::error_code::BAD_REQUEST,
            Some(DeliveryStatus::NotDelivered),
        ));
    }
    let container_target = target.as_deref().ok_or_else(|| {
        CallFailure::with_code(
            "scroll_until requires a container target",
            gpui_agent::error_code::BAD_REQUEST,
            Some(DeliveryStatus::NotDelivered),
        )
    })?;
    let anchored = format!("^(?:{until})$");
    let pattern = regex_lite::Regex::new(&anchored).map_err(|error| {
        CallFailure::with_code(
            format!("scroll_until pattern `{until}` does not compile: {error}"),
            gpui_agent::error_code::BAD_REQUEST,
            Some(DeliveryStatus::NotDelivered),
        )
    })?;
    let started = Instant::now();
    let first = snapshot_scan(client, container_target, &pattern)
        .map_err(|failure| scroll_failure(failure, until, 0))?;
    check_scroll_until_budget(started, until, 0, first.rev, budget_ms)?;
    let success = |node: String, steps: u64, revision: Option<u64>| {
        let mut response = Response::ok("scroll_until");
        response.delivery_status = (steps > 0).then_some(DeliveryStatus::DeliveredVerified);
        response.result = Some(serde_json::json!({
            "found": true,
            "node": node,
            "steps": steps,
            "revision": revision,
        }));
        response
    };
    if let Some(node) = first.node {
        return Ok(success(node, 0, first.rev));
    }

    let scroll = Op::Scroll {
        target: target.clone(),
        x: *x,
        y: *y,
        dx: *dx,
        dy: *dy,
    };
    let mut last_rev = first.rev;
    let mut last_signature = first.signature;
    let mut still_steps = 0_u64;
    let mut scrolls_done = 0_u64;
    for step_index in 1..=max_steps {
        check_scroll_until_budget(started, until, scrolls_done, last_rev, budget_ms)?;
        client
            .call(&scroll)
            .map_err(|failure| scroll_failure(failure, until, scrolls_done))?;
        scrolls_done = step_index;
        check_scroll_until_budget(started, until, scrolls_done, last_rev, budget_ms)?;

        let effect_deadline =
            Instant::now() + Duration::from_millis(SCROLL_UNTIL_EFFECT_TIMEOUT_MS);
        let scan = loop {
            let scan = snapshot_scan(client, container_target, &pattern)
                .map_err(|failure| scroll_failure(failure, until, scrolls_done))?;
            check_scroll_until_budget(started, until, scrolls_done, last_rev, budget_ms)?;
            let effect_arrived = scan.signature != last_signature || scan.node.is_some();
            if effect_arrived || Instant::now() >= effect_deadline {
                break scan;
            }
            check_scroll_until_budget(started, until, scrolls_done, last_rev, budget_ms)?;
            let remaining = effect_deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(remaining.min(Duration::from_millis(SCROLL_UNTIL_EFFECT_POLL_MS)));
            check_scroll_until_budget(started, until, scrolls_done, last_rev, budget_ms)?;
        };
        last_rev = scan.rev;
        if let Some(node) = scan.node {
            return Ok(success(node, step_index, last_rev));
        }
        if scan.signature == last_signature {
            still_steps += 1;
        } else {
            still_steps = 0;
            last_signature = scan.signature;
        }
        if still_steps >= 2 {
            return Err(CallFailure::with_code(
                format!(
                    "scroll_until `{until}` not_found, container did not move after {step_index} scroll steps; last snapshot revision {}",
                    last_rev.map_or_else(|| "none".into(), |rev| rev.to_string())
                ),
                gpui_agent::error_code::SCROLL_UNTIL_NOT_FOUND,
                Some(DeliveryStatus::DeliveredUnverified),
            ));
        }
    }
    Err(CallFailure::with_code(
        format!(
            "scroll_until `{until}` not found after {max_steps} scroll steps; last snapshot revision {}",
            last_rev.map_or_else(|| "none".into(), |rev| rev.to_string())
        ),
        gpui_agent::error_code::SCROLL_UNTIL_NOT_FOUND,
        Some(DeliveryStatus::DeliveredUnverified),
    ))
}

fn substitute_step_nodes(
    op: &Op,
    nodes: &BTreeMap<String, String>,
    allowed: &BTreeSet<String>,
) -> Result<Op, CallFailure> {
    fn walk(
        value: &mut serde_json::Value,
        nodes: &BTreeMap<String, String>,
        allowed: &BTreeSet<String>,
    ) {
        match value {
            serde_json::Value::String(text) => {
                *text = substitute_step_node_refs_in_text(
                    text,
                    nodes,
                    allowed,
                    StepNodeReplacement::Plain,
                );
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, nodes, allowed);
                }
            }
            serde_json::Value::Object(map) => {
                for item in map.values_mut() {
                    walk(item, nodes, allowed);
                }
            }
            _ => {}
        }
    }
    let mut value = serde_json::to_value(op).map_err(|error| {
        CallFailure::from_message(format!("step op does not serialize: {error}"))
    })?;
    walk(&mut value, nodes, allowed);
    serde_json::from_value(value).map_err(|error| {
        CallFailure::from_message(format!("step result reference broke the op: {error}"))
    })
}

fn regex_escape_literal(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn substitute_step_nodes_in_until(
    input: &str,
    nodes: &BTreeMap<String, String>,
    allowed: &BTreeSet<String>,
) -> String {
    substitute_step_node_refs_in_text(input, nodes, allowed, StepNodeReplacement::RegexEscaped)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepNodeReplacement {
    Plain,
    RegexEscaped,
}

fn substitute_step_node_refs_in_text(
    input: &str,
    nodes: &BTreeMap<String, String>,
    allowed: &BTreeSet<String>,
    replacement: StepNodeReplacement,
) -> String {
    if !input.as_bytes().contains(&b'$') {
        return input.to_string();
    }
    let replacements: Vec<_> = nodes
        .iter()
        .filter(|(step, _)| allowed.contains(*step))
        .map(|(step, node)| {
            (
                format!("${step}.node"),
                format!("${{{step}}}.node"),
                match replacement {
                    StepNodeReplacement::Plain => node.clone(),
                    StepNodeReplacement::RegexEscaped => regex_escape_literal(node),
                },
            )
        })
        .collect();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if input[i..].starts_with(STEP_NODE_REF_MARKER) {
            let reference = i + STEP_NODE_REF_MARKER.len_utf8();
            let mut substituted = false;
            for (plain, braced, replacement) in &replacements {
                for form in [plain, braced] {
                    let end = reference + form.len();
                    if input[reference..].starts_with(form.as_str()) {
                        out.push_str(replacement);
                        i = end;
                        substituted = true;
                        break;
                    }
                }
                if substituted {
                    break;
                }
            }
            if substituted {
                continue;
            }
            // The marker is provenance, not data. Drop it and copy the
            // literal dollar without letting this scan treat it as a reference.
            out.push('$');
            i = reference + 1;
            continue;
        }
        let ch = input[i..]
            .chars()
            .next()
            .expect("byte index is a char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn send_step(client: &mut AgentClient, step: &PlannedStep) -> Result<Response, CallFailure> {
    if let (Op::Scroll { .. }, Some(until)) = (&step.op, &step.until) {
        return scroll_until_step(client, step, until);
    }
    let (
        Some(delay),
        Op::Type {
            target,
            text,
            delivery,
            expect_fingerprint,
            placement,
        },
    ) = (step.key_delay_ms, &step.op)
    else {
        return client.call_response(&step.op);
    };
    let keys = paced_keys(text);
    if keys.len() < 2 {
        return client.call_response(&step.op);
    }
    if *delivery == DeliveryMode::Virtual
        && let Err(error) = gpui_agent::text_keystrokes(text)
    {
        let code = error_code_of(&error);
        return Err(CallFailure::with_code(
            error,
            code,
            Some(DeliveryStatus::NotDelivered),
        ));
    }
    let total = keys.len();
    // Who had the focus before the first key: a host whose `type` does not
    // move the focus leaves it there, and the keys still go to the target.
    let before = focus_before(client)?;
    let mut aim = Aim {
        target,
        before: before.as_deref(),
        to: target.clone(),
        focus: Focus::NotYet,
    };
    let mut after = After::Text;
    let mut last = None;
    let mut due = Instant::now();
    for (index, key) in keys.into_iter().enumerate() {
        if index > 0 {
            follow(client, &mut aim, after, index, total)?;
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
        }
        due = Instant::now() + Duration::from_millis(delay);
        after = After::key(&key);
        let op = Op::Type {
            target: aim.to.clone(),
            text: key,
            delivery: *delivery,
            expect_fingerprint: if index == 0 {
                *expect_fingerprint
            } else {
                None
            },
            placement: placement.clone(),
        };
        match client.call_response(&op) {
            Ok(resp) if resp.ok => last = Some(resp),
            Ok(mut resp) => {
                if index > 0 {
                    let error = resp.error.take().unwrap_or_else(|| "request failed".into());
                    resp.error = Some(partial(index, total, &error));
                    resp.delivery_status = Some(DeliveryStatus::DeliveryUncertain);
                }
                return Ok(resp);
            }
            Err(mut failure) => {
                if index > 0 {
                    failure.error = partial(index, total, &failure.error);
                    failure.delivery_status = Some(DeliveryStatus::DeliveryUncertain);
                }
                return Err(failure);
            }
        }
    }
    Ok(last.expect("a paced step sends at least two keys"))
}

/// The error of a paced `type` that stopped at key `index` of `total`.
fn partial(index: usize, total: usize, error: &str) -> String {
    format!(
        "paced type stopped at key {} of {total}: the first {index} reached the app \
         (snapshot before retrying): {error}",
        index + 1
    )
}

/// Whether the keys of a paced `type` have been on the target's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// The focus has not been on the target or the box after it yet.
    NotYet,
    /// It has: a key now follows it.
    Followed,
}

/// Where the keys of a paced `type` aimed at `target` go.
#[derive(Debug)]
struct Aim<'a> {
    target: &'a str,
    /// Who had the focus before the first key.
    before: Option<&'a str>,
    /// The node the key before went to.
    to: String,
    focus: Focus,
}

/// The key before, as far as the focus goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    /// A character: the focus may move on to the next cell of a code box.
    Text,
    /// A line break, which may submit a form: the focus must stay.
    LineBreak,
    /// A tab, which moves to the next field: the focus must stay.
    Tab,
}

impl After {
    fn key(key: &str) -> Self {
        match key {
            "\n" | "\r" | "\r\n" => Self::LineBreak,
            "\t" => Self::Tab,
            _ => Self::Text,
        }
    }
}

/// Who has the focus before a paced `type`'s first key.
fn focus_before(client: &mut AgentClient) -> Result<Option<String>, CallFailure> {
    match client.snapshot() {
        Ok(resp) => Ok(resp.tree.as_ref().and_then(|tree| focused_in(&tree.nodes))),
        Err(error) => {
            let code = error_code_of(&error);
            Err(CallFailure::with_code(
                format!("paced type: no snapshot before the first key: {error}"),
                code,
                Some(DeliveryStatus::NotDelivered),
            ))
        }
    }
}

/// Aims key `index` of `total` ([`next_key_target`]), from a snapshot; a
/// partial delivery when there is none or the focus left.
fn follow(
    client: &mut AgentClient,
    aim: &mut Aim<'_>,
    after: After,
    index: usize,
    total: usize,
) -> Result<(), CallFailure> {
    let tree = match client.snapshot() {
        Ok(resp) => resp.tree.unwrap_or_else(empty_tree),
        Err(error) => {
            let code = error_code_of(&error);
            return Err(CallFailure::with_code(
                partial(
                    index,
                    total,
                    &format!("no snapshot to follow the focus: {error}"),
                ),
                code,
                Some(DeliveryStatus::DeliveryUncertain),
            ));
        }
    };
    match next_key_target(&tree.nodes, aim, after) {
        Ok((next, now)) => {
            aim.to = next;
            if now == Focus::Followed {
                aim.focus = Focus::Followed;
            }
            Ok(())
        }
        Err(why) => Err(CallFailure::with_code(
            partial(index, total, &why),
            gpui_agent::error_code::HOST_ERROR,
            Some(DeliveryStatus::DeliveryUncertain),
        )),
    }
}

/// Where the next key of a paced `type` goes, from the tree after the key
/// before it (`after`): `(id, Followed when it follows the focus)`.
///
/// - The node the key before went to (`aim.to`) has the focus: that node.
/// - The focus moved on to the next cell after `aim.to` ([`next_cell`]),
///   after a key that was not a line break or a tab: that cell (the next
///   cell of a code box).
/// - The focus has not moved since before the first key, and never went
///   to the target or the cell after it (a host whose `type` does not move
///   the focus): the target.
/// - No node has the focus and it never was on the target or the cell
///   after it (a host that reports no focus): the target.
/// - Anything else (an autocomplete or a dialog took the focus, a full box
///   moved it to the next field of a screen, a line break or a tab moved
///   it, it went back or past the next cell): `Err`, naming where the
///   focus went.
fn next_key_target(
    nodes: &[gpui_agent::UiNode],
    aim: &Aim<'_>,
    after: After,
) -> Result<(String, Focus), String> {
    let focused = focused_in(nodes);
    let not_yet = aim.focus == Focus::NotYet;
    let target = aim.target;
    match focused {
        Some(id) if id == aim.to => Ok((id, Focus::Followed)),
        Some(id) if not_yet && aim.before == Some(id.as_str()) => {
            Ok((aim.to.clone(), Focus::NotYet))
        }
        Some(id)
            if after == After::Text && next_cell(nodes, &aim.to).is_some_and(|next| next == id) =>
        {
            Ok((id, Focus::Followed))
        }
        None if not_yet => Ok((aim.to.clone(), Focus::NotYet)),
        Some(id) => Err(format!(
            "the focus left `{target}` for `{id}`{}",
            match after {
                After::Text => "",
                After::LineBreak => " after a line break",
                After::Tab => " after a tab",
            }
        )),
        None => Err(format!("the focus left `{target}` and no node has it")),
    }
}

/// The next cell after `to`: the first enabled text box after it among its
/// parent's children, in document order. None when `to` is at the root of
/// the tree or directly in a window, a page or a dialog: a screen whose
/// fields sit side by side is not a code box.
fn next_cell(nodes: &[gpui_agent::UiNode], to: &str) -> Option<String> {
    fn parent_of<'a>(nodes: &'a [gpui_agent::UiNode], to: &str) -> Option<&'a gpui_agent::UiNode> {
        nodes.iter().find_map(|node| {
            if node.children.iter().any(|child| child.id == to) {
                Some(node)
            } else {
                parent_of(&node.children, to)
            }
        })
    }
    use gpui_agent::tree::role;
    let parent = parent_of(nodes, to)?;
    if matches!(
        parent.role.as_str(),
        role::WINDOW | role::PAGE | role::DIALOG | "screen" | "root"
    ) {
        return None;
    }
    parent
        .children
        .iter()
        .skip_while(|child| child.id != to)
        .skip(1)
        .find(|child| child.enabled && matches!(child.role.as_str(), role::TEXTBOX | "textfield"))
        .map(|child| child.id.clone())
}

/// A tree with no nodes (a snapshot reply without one).
fn empty_tree() -> gpui_agent::UiTree {
    gpui_agent::UiTree {
        app: String::new(),
        platform: gpui_agent::PlatformKind::Headless,
        ready: false,
        nodes: Vec::new(),
        rev: None,
    }
}

/// The innermost focused node of `nodes`, depth first.
fn focused_in(nodes: &[gpui_agent::UiNode]) -> Option<String> {
    nodes.iter().find_map(|node| {
        focused_in(&node.children).or_else(|| node.focused.then(|| node.id.clone()))
    })
}

/// The keys a paced `type` of `text` sends: one per character (Unicode
/// scalar value, not grapheme: a combining mark or a joined emoji goes as
/// its parts). A line break written `\r\n` stays one key.
pub(crate) fn paced_keys(text: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for ch in text.chars() {
        match keys.last_mut() {
            Some(last) if last == "\r" && ch == '\n' => last.push(ch),
            _ => keys.push(ch.to_string()),
        }
    }
    keys
}

/// How a step PNG reaches `--screenshot-dir`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShotTransport {
    /// The host sends the bytes; the client writes the file.
    Inline,
    /// The host writes the file under its own screenshot directory.
    HostFile,
}

fn capture_screenshot(
    client: &mut AgentClient,
    capture: Option<&ScreenshotCapture>,
    transport: ShotTransport,
    index: u32,
    step: &PlannedStep,
) -> Option<ScreenshotReceipt> {
    let capture = capture?;
    if !capture.wants(step) {
        return None;
    }
    let path = capture.step_path(index, &step.id);
    let path_str = path.to_string_lossy().into_owned();
    if transport == ShotTransport::Inline {
        let written = client
            .screenshot_bytes(gpui_agent::ScreenshotMode::Viewport, None, None)
            // Through a temp file and a rename: a write that fails leaves an
            // earlier capture at this path as it was.
            .and_then(|png| {
                gpui_agent::atomic_write_png(&path, &png)
                    .map_err(|err| format!("write {path_str}: {err}"))
            });
        return Some(ScreenshotReceipt {
            path: path_str,
            ok: written.is_ok(),
            error: written.err(),
        });
    }
    let wire_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("step.png")
        .to_string();
    match client.rpc(Op::Screenshot {
        path: Some(wire_name),
        mode: gpui_agent::ScreenshotMode::Viewport,
        target: None,
        max_height_px: None,
        inline: false,
    }) {
        Ok(resp) if resp.ok => Some(ScreenshotReceipt {
            // The host wrote the file, so report where it says it is.
            path: resp
                .result
                .as_ref()
                .and_then(|result| result.get("path"))
                .and_then(serde_json::Value::as_str)
                .map_or(path_str, str::to_string),
            ok: true,
            error: None,
        }),
        Ok(resp) => Some(ScreenshotReceipt {
            path: path_str,
            ok: false,
            error: resp.error.or_else(|| Some("screenshot failed".into())),
        }),
        Err(error) => Some(ScreenshotReceipt {
            path: path_str,
            ok: false,
            error: Some(error),
        }),
    }
}

/// Pipeline only wide, all-Read waves when no per-step PNG capture is on.
/// Empty or unknown effects are treated as Write (fail closed).
fn wave_can_pipeline(steps: &[&PlannedStep], screenshots: Option<&ScreenshotCapture>) -> bool {
    screenshots.is_none() && steps.len() > 1 && steps.iter().all(|step| step_is_read_only(step))
}

fn step_is_read_only(step: &PlannedStep) -> bool {
    step.until.is_none()
        && !step.effects.is_empty()
        && step
            .effects
            .iter()
            .all(|effect| matches!(effect, Effect::Read))
}

fn sanitize_step_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() { "step".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_safe_ids() {
        assert_eq!(sanitize_step_id("wait"), "wait");
        assert_eq!(sanitize_step_id("add-1"), "add-1");
        assert_eq!(sanitize_step_id("weird/id"), "weird_id");
        assert_eq!(sanitize_step_id(""), "step");
    }

    fn read_step(id: &str) -> PlannedStep {
        PlannedStep {
            id: id.into(),
            op: Op::Hello,
            needs: Vec::new(),
            screenshot: false,
            key_delay_ms: None,
            until: None,
            max_steps: None,
            effects: vec![Effect::Read],
            schema: Some("hello".into()),
            idempotent: true,
            node_refs: BTreeSet::new(),
        }
    }

    struct BudgetHost {
        scrolls: std::sync::atomic::AtomicUsize,
        snapshots: std::sync::atomic::AtomicUsize,
        scroll_sleep_ms: u64,
    }

    impl gpui_agent::host::AgentHost for BudgetHost {
        fn hello(&self) -> gpui_agent::protocol::HelloInfo {
            gpui_agent::protocol::HelloInfo {
                protocol: gpui_agent::protocol::PROTOCOL_VERSION,
                app: "budget".into(),
                platform: gpui_agent::protocol::PlatformKind::Headless,
                os: gpui_agent::protocol::host_os(),
                ready: true,
                deliveries: vec![DeliveryMode::Semantic],
                auth: gpui_agent::protocol::HelloAuth::None,
                bundle_id: None,
                executable: None,
                features: vec!["scroll".into()],
                framework: None,
                device: None,
            }
        }

        fn snapshot(&self) -> gpui_agent::UiTree {
            self.snapshots
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            gpui_agent::UiTree {
                app: "budget".into(),
                platform: gpui_agent::protocol::PlatformKind::Headless,
                ready: true,
                nodes: vec![gpui_agent::UiNode::new("list", "scroll", "List")],
                rev: Some(0),
            }
        }

        fn dispatch(&mut self, op: &Op) -> Result<gpui_agent::dispatch::DispatchResult, String> {
            if let Op::Scroll { .. } = op {
                self.scrolls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(self.scroll_sleep_ms));
            }
            Ok(gpui_agent::dispatch::DispatchResult::empty())
        }
    }

    fn budget_step() -> PlannedStep {
        let mut step = write_step("find");
        step.op = Op::Scroll {
            target: Some("list".into()),
            x: None,
            y: None,
            dx: 0.0,
            dy: 1.0,
        };
        step.until = Some("row-target".into());
        step.max_steps = Some(2);
        step
    }

    #[test]
    fn scroll_until_budget_is_checked_after_scroll_and_effect_waits() {
        let host = gpui_agent::testing::TestHost::spawn(
            BudgetHost {
                scrolls: std::sync::atomic::AtomicUsize::new(0),
                snapshots: std::sync::atomic::AtomicUsize::new(0),
                scroll_sleep_ms: 30,
            },
            None,
        )
        .unwrap();
        let mut client = host.client();
        let error = scroll_until_step_with_budget(&mut client, &budget_step(), "row-target", 20)
            .unwrap_err();
        assert_eq!(error.error_code, gpui_agent::error_code::TIMEOUT);
        let state_handle = host.host();
        let state = state_handle.lock().unwrap();
        assert_eq!(state.scrolls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            state.snapshots.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the post-scroll check runs before another snapshot"
        );

        drop(state);
        let host = gpui_agent::testing::TestHost::spawn(
            BudgetHost {
                scrolls: std::sync::atomic::AtomicUsize::new(0),
                snapshots: std::sync::atomic::AtomicUsize::new(0),
                scroll_sleep_ms: 0,
            },
            None,
        )
        .unwrap();
        let mut client = host.client();
        let started = Instant::now();
        let error = scroll_until_step_with_budget(&mut client, &budget_step(), "row-target", 25)
            .unwrap_err();
        assert_eq!(error.error_code, gpui_agent::error_code::TIMEOUT);
        assert!(
            started.elapsed() < Duration::from_millis(SCROLL_UNTIL_EFFECT_TIMEOUT_MS),
            "effect polling must stop at the overall budget: {:?}",
            started.elapsed()
        );
        assert_eq!(
            host.host()
                .lock()
                .unwrap()
                .scrolls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[test]
    fn scroll_until_is_never_pipelined_even_when_its_schema_reads() {
        let mut first = read_step("find-1");
        first.op = Op::Scroll {
            target: Some("list".into()),
            x: None,
            y: None,
            dx: 0.0,
            dy: 1.0,
        };
        first.until = Some("row".into());
        let mut second = read_step("find-2");
        second.op = Op::Scroll {
            target: Some("list".into()),
            x: None,
            y: None,
            dx: 0.0,
            dy: 1.0,
        };
        second.until = Some("row".into());
        let steps = [&first, &second];
        assert!(!wave_can_pipeline(&steps, None));
    }

    fn write_step(id: &str) -> PlannedStep {
        PlannedStep {
            id: id.into(),
            op: Op::click("todo-add"),
            needs: Vec::new(),
            screenshot: false,
            key_delay_ms: None,
            until: None,
            max_steps: None,
            effects: vec![Effect::Write],
            schema: Some("click".into()),
            idempotent: false,
            node_refs: BTreeSet::new(),
        }
    }

    fn boxes(focused: Option<&str>) -> Vec<gpui_agent::UiNode> {
        let input = |id: &str| {
            let mut node = gpui_agent::UiNode::textbox(id, id);
            node.focused = focused == Some(id);
            node
        };
        let mut code = gpui_agent::UiNode::new("code", "group", "Code");
        code.children = vec![input("cell-0"), input("cell-1"), input("cell-2")];
        let mut form = gpui_agent::UiNode::new("form", "group", "Form");
        form.children = vec![input("amount"), code];
        // A screen of fields side by side, directly in its window.
        let mut window = gpui_agent::UiNode::window("window", "Window");
        window.children = vec![input("name"), input("tin")];
        vec![form, input("elsewhere"), window]
    }

    /// Where the next key goes: `focused` in [`boxes`], after keys aimed
    /// at `target` whose last went to `to`.
    fn next(
        focused: Option<&str>,
        (target, to): (&str, &str),
        before: Option<&str>,
        focus: Focus,
        after: After,
    ) -> Result<(String, bool), String> {
        let aim = Aim {
            target,
            before,
            to: to.into(),
            focus,
        };
        next_key_target(&boxes(focused), &aim, after).map(|(id, now)| (id, now == Focus::Followed))
    }

    #[test]
    fn the_next_key_follows_the_focus_only_inside_the_targets_group() {
        use After::Text;
        use Focus::{Followed, NotYet};
        assert_eq!(
            next(Some("cell-1"), ("cell-0", "cell-0"), None, NotYet, Text),
            Ok(("cell-1".into(), true))
        );
        assert_eq!(
            next(Some("cell-2"), ("cell-0", "cell-1"), None, Followed, Text),
            Ok(("cell-2".into(), true)),
            "on from the cell the key before went to"
        );
        assert_eq!(
            next(Some("amount"), ("amount", "amount"), None, NotYet, Text),
            Ok(("amount".into(), true))
        );
        // A host whose type does not move the focus: the keys stay on the target.
        assert_eq!(
            next(
                Some("elsewhere"),
                ("amount", "amount"),
                Some("elsewhere"),
                NotYet,
                Text
            ),
            Ok(("amount".into(), false))
        );
        assert_eq!(
            next(None, ("amount", "amount"), None, NotYet, Text),
            Ok(("amount".into(), false))
        );
        // Anywhere else, or gone after the focus was on the target.
        assert!(
            next(Some("elsewhere"), ("amount", "amount"), None, NotYet, Text)
                .unwrap_err()
                .contains("`elsewhere`")
        );
        assert!(
            next(Some("cell-0"), ("amount", "amount"), None, Followed, Text).is_err(),
            "not the cell after amount"
        );
        assert!(
            next(None, ("cell-0", "cell-0"), None, Followed, Text)
                .unwrap_err()
                .contains("no node has it")
        );
    }

    #[test]
    fn the_focus_is_followed_only_to_the_next_cell_after_the_last_key() {
        use After::{LineBreak, Tab, Text};
        use Focus::{Followed, NotYet};
        // Past the next cell, or back to one already typed into.
        assert!(next(Some("cell-2"), ("cell-0", "cell-0"), None, Followed, Text).is_err());
        assert!(next(Some("cell-0"), ("cell-0", "cell-1"), None, Followed, Text).is_err());
        // G2: a host whose type does not move the focus, which sat on a
        // sibling: the keys do not follow that sibling's own move.
        assert!(
            next(
                Some("cell-2"),
                ("cell-0", "cell-0"),
                Some("cell-1"),
                NotYet,
                Text
            )
            .unwrap_err()
            .contains("for `cell-2`")
        );
        // Fields side by side directly in a window are not a code box.
        assert!(
            next(Some("tin"), ("name", "name"), None, Followed, Text)
                .unwrap_err()
                .contains("the focus left `name` for `tin`")
        );
        // A line break or a tab that moved the focus stops the keys, even
        // to the next cell; one that left it in the box does not.
        assert!(
            next(
                Some("cell-1"),
                ("cell-0", "cell-0"),
                None,
                Followed,
                LineBreak
            )
            .unwrap_err()
            .contains("after a line break")
        );
        assert!(
            next(Some("cell-1"), ("cell-0", "cell-0"), None, Followed, Tab)
                .unwrap_err()
                .contains("after a tab")
        );
        assert_eq!(
            next(
                Some("amount"),
                ("amount", "amount"),
                None,
                Followed,
                LineBreak
            ),
            Ok(("amount".into(), true))
        );
        assert_eq!(After::key("\r\n"), LineBreak);
        assert_eq!(After::key("\t"), Tab);
        assert_eq!(After::key("1"), Text);
    }

    #[test]
    fn paced_keys_are_one_per_character() {
        assert_eq!(
            paced_keys("1,234.56"),
            ["1", ",", "2", "3", "4", ".", "5", "6"]
        );
        assert_eq!(paced_keys("ñé"), ["ñ", "é"]);
        assert_eq!(paced_keys("a\r\nb"), ["a", "\r\n", "b"]);
        assert_eq!(paced_keys(""), Vec::<String>::new());
    }

    #[test]
    fn step_node_substitution_is_filtered_exact_and_escape_safe() {
        let nodes = BTreeMap::from([("find".to_string(), "row-42".to_string())]);
        let empty = BTreeSet::new();
        let op = Op::click("$find.node");
        let substituted = substitute_step_nodes(&op, &nodes, &empty).unwrap();
        let Op::Click { target, .. } = substituted else {
            panic!("click");
        };
        assert_eq!(
            target, "$find.node",
            "escaped or injected text stays literal"
        );

        let allowed = BTreeSet::from(["find".to_string()]);
        let op = Op::click(format!("{STEP_NODE_REF_MARKER}${{find}}.node"));
        let substituted = substitute_step_nodes(&op, &nodes, &allowed).unwrap();
        let Op::Click { target, .. } = substituted else {
            panic!("click");
        };
        assert_eq!(target, "row-42");

        let op = Op::click("$find.node2");
        let substituted = substitute_step_nodes(&op, &nodes, &allowed).unwrap();
        let Op::Click { target, .. } = substituted else {
            panic!("click");
        };
        assert_eq!(
            target, "$find.node2",
            "an identifier suffix is not a reference"
        );
        assert_eq!(
            substitute_step_nodes_in_until(
                &format!("{STEP_NODE_REF_MARKER}$find.node"),
                &nodes,
                &allowed
            ),
            "row-42"
        );

        // Param expansion can glue text directly onto a marked reference
        // (`$find.node$tail` with `tail=x`). The marker is proof that the
        // pre-expansion reference ended exactly after `.node`, so the
        // runtime consumes that form even though `x` is identifier text.
        let op = Op::click(format!("{STEP_NODE_REF_MARKER}$find.nodex"));
        let substituted = substitute_step_nodes(&op, &nodes, &allowed).unwrap();
        let Op::Click { target, .. } = substituted else {
            panic!("click");
        };
        assert_eq!(target, "row-42x");
    }

    #[test]
    fn param_text_glued_to_a_node_ref_still_substitutes_the_reference() {
        let recipe = crate::Recipe::from_json(
            r#"{"name":"x","params":["tail"],"steps":[
              {"id":"find","op":"scroll_until","target":"list","until":"row","dy":1},
              {"id":"write","op":"type","target":"$find.node$tail","text":"x"}
            ]}"#,
        )
        .unwrap();
        let plan = crate::compile_plan(
            &recipe,
            &BTreeMap::from([("tail".to_string(), "x".to_string())]),
            &crate::todo_registry(),
        )
        .unwrap();
        let step = plan.steps.iter().find(|step| step.id == "write").unwrap();
        let Op::Type { target, .. } = &step.op else {
            panic!("type")
        };
        assert_eq!(target, &format!("{STEP_NODE_REF_MARKER}$find.nodex"));

        let nodes = BTreeMap::from([("find".to_string(), "row-42".to_string())]);
        let allowed = BTreeSet::from(["find".to_string()]);
        let substituted = substitute_step_nodes(&step.op, &nodes, &allowed).unwrap();
        let Op::Type { target, .. } = substituted else {
            panic!("type")
        };
        assert_eq!(target, "row-42x");
    }

    #[test]
    fn escaped_node_text_stays_literal_when_a_real_reference_is_bound() {
        let recipe = crate::Recipe::from_json(
            r#"{"name":"x","steps":[
              {"id":"find","op":"scroll_until","target":"list","until":"row","dy":1},
              {"id":"write","op":"type","target":"$find.node","text":"$$find.node"}
            ]}"#,
        )
        .unwrap();
        let plan = crate::compile_plan(&recipe, &BTreeMap::new(), &crate::todo_registry()).unwrap();
        let step = plan.steps.iter().find(|step| step.id == "write").unwrap();
        let nodes = BTreeMap::from([("find".to_string(), "row-42".to_string())]);
        let allowed = BTreeSet::from(["find".to_string()]);
        let substituted = substitute_step_nodes(&step.op, &nodes, &allowed).unwrap();
        let Op::Type { target, text, .. } = substituted else {
            panic!("type")
        };
        assert_eq!(target, "row-42");
        assert_eq!(text, "$find.node");
    }

    #[test]
    fn pipeline_only_wide_read_waves_without_screenshots() {
        let a = read_step("a");
        let b = read_step("b");
        let click = write_step("click");
        let unknown = PlannedStep {
            id: "unk".into(),
            op: Op::Hello,
            needs: Vec::new(),
            screenshot: false,
            key_delay_ms: None,
            until: None,
            max_steps: None,
            effects: Vec::new(),
            schema: None,
            idempotent: false,
            node_refs: BTreeSet::new(),
        };
        let capture = ScreenshotCapture {
            dir: PathBuf::from("/tmp"),
            flagged_only: false,
        };
        assert!(wave_can_pipeline(&[&a, &b], None));
        assert!(!wave_can_pipeline(&[&a], None));
        assert!(!wave_can_pipeline(&[&a, &click], None));
        assert!(!wave_can_pipeline(&[&a, &unknown], None));
        assert!(!wave_can_pipeline(&[&a, &b], Some(&capture)));
    }
}
