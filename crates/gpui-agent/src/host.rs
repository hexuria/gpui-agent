use crate::DispatchResult;
use crate::keybinding::KeybindingInfo;
use crate::protocol::{HelloInfo, Op};
use crate::tree::UiTree;

/// A host is the platform-specific half of the control plane.
///
/// Desktop GPUI Kit apps, the headless test binary, and (later) a WASM or
/// mobile shell all implement this trait and speak the same protocol.
pub trait AgentHost: Send {
    /// The `hello` metadata (`app`, `os`, `features`, …).
    fn hello(&self) -> HelloInfo;
    /// The current semantic tree.
    fn snapshot(&self) -> UiTree;
    /// Run one op against the app.
    ///
    /// # Errors
    ///
    /// The host's refusal (`not_found`, `stale_target`, an unavailable
    /// feature, …) as a stable-prefixed string.
    fn dispatch(&mut self, op: &Op) -> Result<DispatchResult, String>;

    /// Observe-only PNG of the **app surface** (not the desktop).
    ///
    /// Write `spec.path` on this machine. Headless hosts must return
    /// [`crate::screenshot_unavailable`] instead of inventing pixels —
    /// including `mode=scrolled`. Desktop GPUI should intercept
    /// `Op::Screenshot` on the UI thread (real `Window`) and call
    /// [`crate::capture_window_via_screencapture`] on macOS (viewport)
    /// or the semantic scroll API (scrolled: set offset → wait paint →
    /// tile → stitch → restore). Linux / Windows desktop stays
    /// unavailable: `Window::render_to_image` is `test-support` only
    /// on this gpui-kit pin. Offscreen render is out of MVP.
    ///
    /// # Errors
    ///
    /// [`crate::screenshot_unavailable`] when the host has no pixel
    /// surface; the default implementation always returns it.
    fn screenshot(
        &self,
        spec: crate::scroll_capture::ScreenshotSpec<'_>,
    ) -> Result<DispatchResult, String> {
        let _ = spec;
        Err(crate::screenshot_unavailable(
            "this host has no pixel surface",
        ))
    }

    /// Action-id keymap rows this host will fire. Empty means no `keybinding`
    /// fire will succeed (`unknown binding`).
    fn keybindings(&self) -> Vec<KeybindingInfo> {
        Vec::new()
    }

    /// The invoke table this host publishes ([`crate::invoke::InvokeSpec`]
    /// rows), in declaration order.
    ///
    /// Empty — the default — means the read-only `invokes` op is refused
    /// with `unsupported_op` and `hello.features` omits the capability:
    /// the host is indistinguishable from one built before the op
    /// existed, and clients fall back to schema files. `invoke` calls
    /// pass to [`Self::dispatch`] unchecked, exactly as they always
    /// have — a tableless host may answer names the SDK knows nothing
    /// about (the 0.1 nsh adapter's `press`/`scroll`/…).
    ///
    /// A non-empty table is *enforced*, not just listed: the shared
    /// dispatch answers the `invokes` op with it (`dispatch` never sees
    /// that op) and refuses any `invoke` call the table does not admit —
    /// an unknown name, a missing required argument, an undeclared
    /// argument, a mistyped top-level value — before `dispatch` runs.
    /// The table the host serves is therefore the table it is held to.
    /// What runs after the gate stays app-owned: handler bodies live in
    /// [`Self::dispatch`], reading and validating values themselves.
    /// Embedded argument JSON Schemas are published for recipe-side
    /// validation and schema-file export; this live gate deliberately
    /// remains names and top-level types only, never deep validation.
    /// The table is metadata plus that gate, never a dispatch mechanism.
    fn invokes(&self) -> Vec<crate::invoke::InvokeSpec> {
        Vec::new()
    }

    /// Whether this app currently has OS / window focus.
    ///
    /// Used for `scope=focused`. Default fail-closed (`false`). Desktop
    /// mailbox intercepts should pass `Window::is_window_active` instead of
    /// this when they dispatch GPUI Actions themselves.
    fn is_app_focused(&self) -> bool {
        false
    }

    /// Monotonic snapshot revision, if the host tracks one.
    ///
    /// Bump on **every** mutation that can alter the snapshot (items,
    /// drafts, page, sidebar, settings, bounds that feed the tree).
    /// Return `None` when any snapshot-affecting change could bypass the
    /// counter — the server then rebuilds the tree on every request,
    /// exactly as before revisions existed. Never lie: a stale `Some`
    /// revision makes `snapshot since` diffs wrong.
    fn revision(&self) -> Option<u64> {
        None
    }

    /// The host's bounded event stream (M9), if it emits one.
    ///
    /// Hosts that bridge `log`/`tracing` or push lifecycle notices hold
    /// an [`crate::event::EventRing`] and return `Some(&ring)`. `hello`
    /// advertises `"events"` and the `events` op answers only when this
    /// is `Some`; the default `None` makes the op fail closed with
    /// "events unsupported on this host".
    fn event_ring(&self) -> Option<&crate::event::EventRing> {
        None
    }
}
