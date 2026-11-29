use serde::{Deserialize, Serialize};

/// Well-known role strings for semantic trees.
///
/// Wire format stays a string so apps can add their own. These constants
/// (and the `UiNode` constructors below) cut boilerplate for the common set.
pub mod role {
    /// The `window` role.
    pub const WINDOW: &str = "window";
    /// The `page` role.
    pub const PAGE: &str = "page";
    /// The `navigation` role.
    pub const NAVIGATION: &str = "navigation";
    /// The `button` role.
    pub const BUTTON: &str = "button";
    /// The `textbox` role.
    pub const TEXTBOX: &str = "textbox";
    /// The `list` role.
    pub const LIST: &str = "list";
    /// The `listitem` role.
    pub const LIST_ITEM: &str = "listitem";
    /// The `scroll` role.
    pub const SCROLL: &str = "scroll";
    /// The `checkbox` role.
    pub const CHECKBOX: &str = "checkbox";
    /// The `note` role.
    pub const NOTE: &str = "note";
    /// The `status` role.
    pub const STATUS: &str = "status";
    /// The `dialog` role.
    pub const DIALOG: &str = "dialog";
}

/// Roles and states that mark a node whose value is a secret (a password
/// field, an API key). Such a value never leaves the host: snapshots,
/// diffs, fingerprints and `assert` errors see it [masked](UiNode::redacted_value).
pub const SECRET_MARKERS: &[&str] = &["password", "secret"];

/// The character a secret value is masked with, one per character of the
/// value: the length is what the field shows on screen, and a masked
/// value still changes when text is typed into it.
pub const SECRET_MASK: char = '•';

/// A character-offset selection range in an editable value. `start == end`
/// means no selected text; the caret is the offset in `caret`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionRange {
    /// First selected character offset.
    pub start: usize,
    /// End selected character offset (exclusive).
    pub end: usize,
}

impl SelectionRange {
    /// A selection range.
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// `true` when no characters are selected.
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// Axis-aligned bounds in logical pixels. Hosts that cannot measure
/// layout (headless, or before the first frame) send zeros.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    /// Left edge, in logical pixels.
    pub x: f32,
    /// Top edge, in logical pixels.
    pub y: f32,
    /// Width, in logical pixels.
    pub w: f32,
    /// Height, in logical pixels.
    pub h: f32,
}

/// Stable error prefix for geometry-based `in_viewport` asserts.
///
/// Headless hosts and zero bounds must use this instead of inventing a clip.
pub const IN_VIEWPORT_UNAVAILABLE: &str = "in_viewport_unavailable";

/// The `in_viewport_unavailable: <detail>` error for geometry asserts a
/// host cannot answer.
pub fn in_viewport_unavailable(detail: impl Into<String>) -> String {
    format!("{IN_VIEWPORT_UNAVAILABLE}: {}", detail.into())
}

/// `true` when `error` is an [`IN_VIEWPORT_UNAVAILABLE`] refusal.
pub fn is_in_viewport_unavailable(error: &str) -> bool {
    error == IN_VIEWPORT_UNAVAILABLE
        || error.starts_with(IN_VIEWPORT_UNAVAILABLE)
            && error.as_bytes().get(IN_VIEWPORT_UNAVAILABLE.len()) == Some(&b':')
}

impl Bounds {
    /// `true` when both dimensions are positive — zero bounds mean "not measured".
    pub fn has_area(self) -> bool {
        self.w > 0.0 && self.h > 0.0
    }

    /// The center point, `(x + w/2, y + h/2)`.
    pub fn center(self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// Non-empty overlap of two axis-aligned rects. Zero-area rects never
    /// intersect (callers should treat that as unavailable, not `false`).
    pub fn intersects(self, other: Self) -> bool {
        if !self.has_area() || !other.has_area() {
            return false;
        }
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

/// Caret and selection state for one editable node. Boxed on `UiNode` so
/// ordinary nodes do not pay for text-editing metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEditState {
    /// Editable value in marker notation (`^` caret, `[`/`]` selection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// Caret as a character offset in the editable value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caret: Option<usize>,
    /// Selected character range, or null when the editable node has no selection.
    #[serde(default)]
    pub selection: Option<SelectionRange>,
}

impl TextEditState {
    /// Editable state from its parts.
    pub fn new(
        view: Option<String>,
        caret: Option<usize>,
        selection: Option<SelectionRange>,
    ) -> Self {
        Self {
            view,
            caret,
            selection,
        }
    }
}

/// One node of the semantic tree: stable id plus the attributes agents
/// assert and act on.
/// One node of the semantic tree: stable id plus the attributes agents
/// assert and act on.
#[derive(Debug, Clone)]
pub struct UiNode {
    /// Stable identifier this app assigned the node (unique per tree).
    pub id: String,
    /// The node's role string (see [`role`]).
    pub role: String,
    /// Accessible name / visible text.
    pub name: String,
    /// Current value (text in an input, a slider position, …).
    pub value: Option<String>,
    /// Caret/selection metadata for editable nodes, flattened on the wire
    /// as `view`, `caret` and `selection`; absent on other nodes.
    pub edit: Option<Box<TextEditState>>,
    /// Checked state for checkable nodes.
    pub checked: Option<bool>,
    /// Whether the node is enabled.
    pub enabled: bool,
    /// Whether the node has focus.
    pub focused: bool,
    /// Host-declared visibility. Omitted on the wire deserializes as
    /// `true` so old snapshots stay valid (`serde` default). Serializers
    /// omit `true` to keep trees compact.
    pub visible: bool,
    /// Layout bounds; zeros when the host cannot measure.
    pub bounds: Bounds,
    /// Extra state strings (`checked`, `disabled`, `password`, …).
    pub states: Vec<String>,
    /// Child nodes.
    pub children: Vec<UiNode>,
}

fn default_visible() -> bool {
    true
}

impl Serialize for UiNode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        let mut len = 6; // id, role, name, enabled, focused, bounds
        len += usize::from(self.value.is_some());
        len += usize::from(self.checked.is_some());
        len += usize::from(!self.visible);
        len += usize::from(!self.states.is_empty());
        len += usize::from(!self.children.is_empty());
        if let Some(edit) = &self.edit {
            len += usize::from(edit.view.is_some());
            len += usize::from(edit.caret.is_some());
            len += 1; // selection is explicit whenever edit state is reported
        }
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("role", &self.role)?;
        map.serialize_entry("name", &self.name)?;
        if let Some(value) = &self.value {
            map.serialize_entry("value", value)?;
        }
        if let Some(edit) = &self.edit {
            if let Some(view) = &edit.view {
                map.serialize_entry("view", view)?;
            }
            if let Some(caret) = edit.caret {
                map.serialize_entry("caret", &caret)?;
            }
            map.serialize_entry("selection", &edit.selection)?;
        }
        if let Some(checked) = self.checked {
            map.serialize_entry("checked", &checked)?;
        }
        map.serialize_entry("enabled", &self.enabled)?;
        map.serialize_entry("focused", &self.focused)?;
        if !self.visible {
            map.serialize_entry("visible", &self.visible)?;
        }
        map.serialize_entry("bounds", &self.bounds)?;
        if !self.states.is_empty() {
            map.serialize_entry("states", &self.states)?;
        }
        if !self.children.is_empty() {
            map.serialize_entry("children", &self.children)?;
        }
        map.end()
    }
}

#[derive(Deserialize)]
struct UiNodeWire {
    id: String,
    role: String,
    name: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    caret: Option<usize>,
    #[serde(default)]
    selection: Option<SelectionRange>,
    #[serde(default)]
    checked: Option<bool>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    focused: bool,
    #[serde(default = "default_visible")]
    visible: bool,
    #[serde(default)]
    bounds: Bounds,
    #[serde(default)]
    states: Vec<String>,
    #[serde(default)]
    children: Vec<UiNode>,
}

impl<'de> Deserialize<'de> for UiNode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = UiNodeWire::deserialize(deserializer)?;
        let edit = if wire.view.is_some() || wire.caret.is_some() || wire.selection.is_some() {
            Some(Box::new(TextEditState::new(
                wire.view,
                wire.caret,
                wire.selection,
            )))
        } else {
            None
        };
        Ok(Self {
            id: wire.id,
            role: wire.role,
            name: wire.name,
            value: wire.value,
            edit,
            checked: wire.checked,
            enabled: wire.enabled,
            focused: wire.focused,
            visible: wire.visible,
            bounds: wire.bounds,
            states: wire.states,
            children: wire.children,
        })
    }
}

impl UiNode {
    /// A node with the given `id`, `role` and `name` (enabled, visible,
    /// no children or states).
    pub fn new(id: impl Into<String>, role: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role: role.into(),
            name: name.into(),
            value: None,
            edit: None,
            checked: None,
            enabled: true,
            focused: false,
            visible: true,
            bounds: Bounds::default(),
            states: Vec::new(),
            children: Vec::new(),
        }
    }

    /// `new` with role [`role::WINDOW`].
    pub fn window(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::WINDOW, name)
    }

    /// `new` with role [`role::PAGE`].
    pub fn page(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::PAGE, name)
    }

    /// `new` with role [`role::NAVIGATION`].
    pub fn navigation(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::NAVIGATION, name)
    }

    /// `new` with role [`role::BUTTON`].
    pub fn button(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::BUTTON, name)
    }

    /// `new` with role [`role::TEXTBOX`].
    pub fn textbox(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::TEXTBOX, name)
    }

    /// `new` with role [`role::LIST`].
    pub fn list(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::LIST, name)
    }

    /// `new` with role [`role::LIST_ITEM`].
    pub fn listitem(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::LIST_ITEM, name)
    }

    /// `new` with role [`role::SCROLL`].
    pub fn scroll(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::SCROLL, name)
    }

    /// `new` with role [`role::CHECKBOX`].
    pub fn checkbox(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::CHECKBOX, name)
    }

    /// `new` with role [`role::NOTE`].
    pub fn note(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::NOTE, name)
    }

    /// `new` with role [`role::STATUS`].
    pub fn status(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::STATUS, name)
    }

    /// `new` with role [`role::DIALOG`].
    pub fn dialog(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(id, role::DIALOG, name)
    }

    /// Set the node's `value`.
    #[must_use]
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    /// Set the node's `focused` flag.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a builder for a bool field"
    )]
    pub fn with_focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Set the node's `enabled` flag.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a builder for a bool field"
    )]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Set the node's `visible` flag.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a builder for a bool field"
    )]
    pub fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Set `visible` on this node and, when hiding, on every descendant.
    ///
    /// Prefer keeping a closed sidebar/modal in the tree with
    /// `visible=false` so agents can assert “known but not showing”.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a builder for a bool field"
    )]
    pub fn with_visible_deep(mut self, visible: bool) -> Self {
        self.visible = visible;
        if !visible {
            self.children = self
                .children
                .into_iter()
                .map(|child| child.with_visible_deep(false))
                .collect();
        }
        self
    }

    /// Set the node's `bounds`.
    #[must_use]
    pub fn with_bounds(mut self, bounds: Bounds) -> Self {
        self.bounds = bounds;
        self
    }

    /// Set `checked` and add the matching `checked`/`unchecked` state string.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a builder for a bool field"
    )]
    pub fn with_checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self.states.push(if checked {
            "checked".into()
        } else {
            "unchecked".into()
        });
        self
    }

    /// Append `child`.
    #[must_use]
    pub fn with_child(mut self, child: UiNode) -> Self {
        self.children.push(child);
        self
    }

    /// Replace the node's children.
    #[must_use]
    pub fn with_children(mut self, children: Vec<UiNode>) -> Self {
        self.children = children;
        self
    }

    /// The first node (DFS) whose `id` matches, or `None`.
    pub fn find(&self, id: &str) -> Option<&UiNode> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }

    /// `(node, parent_id)` for `id`, or `None`.
    pub fn find_with_parent<'a>(
        &'a self,
        id: &str,
        parent_id: Option<&'a str>,
    ) -> Option<(&'a UiNode, Option<&'a str>)> {
        if self.id == id {
            return Some((self, parent_id));
        }
        self.children
            .iter()
            .find_map(|child| child.find_with_parent(id, Some(self.id.as_str())))
    }

    /// True when the node's role or one of its states is in
    /// [`SECRET_MARKERS`] (`password`, `secret`).
    pub fn is_secret(&self) -> bool {
        SECRET_MARKERS.contains(&self.role.as_str())
            || self
                .states
                .iter()
                .any(|state| SECRET_MARKERS.contains(&state.as_str()))
    }

    /// The value as it may leave the host: unchanged on an ordinary node,
    /// one [`SECRET_MASK`] per character on a [secret](Self::is_secret)
    /// node. Masking a masked value gives the same value, so a client that
    /// works on a redacted tree computes the host's fingerprints.
    pub fn redacted_value(&self) -> Option<std::borrow::Cow<'_, str>> {
        let value = self.value.as_deref()?;
        Some(if self.is_secret() {
            std::borrow::Cow::Owned(
                std::iter::repeat_n(SECRET_MASK, value.chars().count()).collect(),
            )
        } else {
            std::borrow::Cow::Borrowed(value)
        })
    }

    /// Mask the value of this node and of every secret descendant
    /// ([`redacted_value`](Self::redacted_value)).
    pub fn redact_secrets(&mut self) {
        if self.is_secret() {
            if let Some(masked) = self.redacted_value().map(std::borrow::Cow::into_owned) {
                if let Some(edit) = self.edit.as_mut()
                    && edit.view.is_some()
                {
                    edit.view = Some(crate::text_editing::marker_view(
                        &masked,
                        edit.caret.unwrap_or(masked.chars().count()),
                        edit.selection,
                    ));
                }
                self.value = Some(masked);
            }
        }
        for child in &mut self.children {
            child.redact_secrets();
        }
    }

    /// Content fingerprint for the M5 `expect_fingerprint` staleness
    /// gate: FNV-1a/64 over
    /// `id, role, name, enabled, visible, checked, value-hash, states
    /// (in order), parent_id`.
    ///
    /// `bounds` are excluded: semantic delivery addresses nodes by id,
    /// and a paint/resize that moves a node does not make the action
    /// unsafe. Focus is excluded for the same reason — a focus shift
    /// alone does not change what a click on `id` would do.
    ///
    /// The value hashed is the [redacted](Self::redacted_value) one: a
    /// fingerprint is sent to the client, and a hash of a short password
    /// can be reversed by trying candidates.
    ///
    /// Not serialized by default; `snapshot` exposes fingerprints only
    /// with `fingerprints: true`.
    pub fn fingerprint(&self, parent_id: Option<&str>) -> u64 {
        const OFF: u64 = 0xcbf2_9ce4_8422_2325;
        fn feed(mut h: u64, bytes: &[u8]) -> u64 {
            for b in bytes {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            h
        }
        let mut h = OFF;
        for field in [&self.id, &self.role, &self.name] {
            h = feed(h, field.as_bytes());
            h = feed(h, &[0xff]);
        }
        h = feed(h, &[u8::from(self.enabled), u8::from(self.visible)]);
        h = feed(
            h,
            &[match self.checked {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            }],
        );
        let value_hash = self
            .redacted_value()
            .map_or(0u64, |v| feed(OFF, v.as_bytes()));
        h = feed(h, &value_hash.to_le_bytes());
        for state in &self.states {
            h = feed(h, state.as_bytes());
            h = feed(h, &[0xff]);
        }
        if let Some(parent) = parent_id {
            h = feed(h, parent.as_bytes());
        }
        feed(h, &[u8::from(parent_id.is_some())])
    }

    /// Every node whose `id` matches, in DFS order.
    pub fn find_all<'a>(&'a self, id: &str) -> Vec<&'a UiNode> {
        let mut out = Vec::new();
        self.collect_id(id, &mut out);
        out
    }

    fn collect_id<'a>(&'a self, id: &str, out: &mut Vec<&'a UiNode>) {
        if self.id == id {
            out.push(self);
        }
        for child in &self.children {
            child.collect_id(id, out);
        }
    }

    /// Visit this node and descendants without allocating intermediate vecs.
    pub fn visit<'a, F: FnMut(&'a UiNode)>(&'a self, f: &mut F) {
        f(self);
        for child in &self.children {
            child.visit(f);
        }
    }

    /// This node plus its descendants.
    pub fn node_count(&self) -> usize {
        1 + self.children.iter().map(UiNode::node_count).sum::<usize>()
    }

    /// This node and its descendants in DFS order.
    pub fn flatten(&self) -> Vec<&UiNode> {
        let mut out = Vec::new();
        self.flatten_into(&mut out);
        out
    }

    /// Clear `out` and fill it with this node and descendants, reusing capacity.
    ///
    /// Does **not** pre-walk `node_count`: that extra pass was slower than
    /// letting `Vec` grow (see `tree_flatten_no_precount` in benches).
    pub fn flatten_into<'a>(&'a self, out: &mut Vec<&'a UiNode>) {
        out.clear();
        self.visit(&mut |node| out.push(node));
    }

    /// Overwrite bounds from an `id → Bounds` map (the `in_viewport` pass).
    pub fn apply_bounds_map(&mut self, map: &std::collections::HashMap<String, Bounds>) {
        if let Some(bounds) = map.get(&self.id) {
            self.bounds = *bounds;
        }
        for child in &mut self.children {
            child.apply_bounds_map(map);
        }
    }
}

/// A whole `snapshot` reply: the app's root nodes plus metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiTree {
    /// The application name, echoed from `hello`.
    pub app: String,
    /// The runtime kind, echoed from `hello`.
    pub platform: crate::protocol::PlatformKind,
    /// Whether the app was ready when the snapshot was taken.
    pub ready: bool,
    /// The root nodes.
    pub nodes: Vec<UiNode>,
    /// Host snapshot revision (M3). `None` means the host does not track
    /// one — callers must rebuild rather than cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}

impl UiTree {
    /// The first node (DFS across roots) whose `id` matches, or `None`.
    pub fn find(&self, id: &str) -> Option<&UiNode> {
        self.nodes.iter().find_map(|node| node.find(id))
    }

    /// Every node whose `id` matches, in DFS order.
    pub fn find_all<'a>(&'a self, id: &str) -> Vec<&'a UiNode> {
        let mut out = Vec::new();
        for node in &self.nodes {
            node.collect_id(id, &mut out);
        }
        out
    }

    /// Every `id` present on more than one node.
    pub fn duplicate_ids(&self) -> Vec<String> {
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        self.visit(&mut |node| {
            *counts.entry(node.id.clone()).or_insert(0) += 1;
        });
        counts
            .into_iter()
            .filter(|(_, n)| *n > 1)
            .map(|(id, _)| id)
            .collect()
    }

    /// `true` when no `id` appears twice.
    pub fn ids_are_unique(&self) -> bool {
        self.duplicate_ids().is_empty()
    }

    /// The one node with `id`.
    ///
    /// # Errors
    ///
    /// `"node <id> not found"` when absent, `"duplicate id"` when it is
    /// not unique.
    pub fn require_id(&self, id: &str) -> Result<&UiNode, String> {
        let found = self.find_all(id);
        match found.len() {
            0 => Err(format!("node `{id}` not found")),
            1 => Ok(found[0]),
            n => Err(format!("duplicate id `{id}` ({n} nodes)")),
        }
    }

    /// Visit every node, roots first, DFS.
    pub fn visit<'a, F: FnMut(&'a UiNode)>(&'a self, f: &mut F) {
        for node in &self.nodes {
            node.visit(f);
        }
    }

    /// Total nodes across all roots.
    pub fn node_count(&self) -> usize {
        self.nodes.iter().map(UiNode::node_count).sum()
    }

    /// All nodes in DFS order.
    pub fn flatten(&self) -> Vec<&UiNode> {
        let mut out = Vec::new();
        self.flatten_into(&mut out);
        out
    }

    /// Flatten into `out`, clearing it first so callers can reuse the buffer.
    ///
    /// Skips a `node_count` pre-pass; reuse still wins because `clear` keeps
    /// capacity after the first call.
    pub fn flatten_into<'a>(&'a self, out: &mut Vec<&'a UiNode>) {
        out.clear();
        self.visit(&mut |node| out.push(node));
    }

    /// Overwrite bounds from an `id → Bounds` map.
    pub fn apply_bounds_map(&mut self, map: &std::collections::HashMap<String, Bounds>) {
        for node in &mut self.nodes {
            node.apply_bounds_map(map);
        }
    }

    /// Mask every secret value in the tree ([`UiNode::redact_secrets`]).
    pub fn redact_secrets(&mut self) {
        for node in &mut self.nodes {
            node.redact_secrets();
        }
    }

    /// Content fingerprint of `id` including its parent chain
    /// contribution ([`UiNode::fingerprint`]), or `None` when the id is
    /// absent — the host's `target_gone` signal for
    /// `expect_fingerprint`.
    pub fn fingerprint_of(&self, id: &str) -> Option<u64> {
        self.nodes
            .iter()
            .find_map(|node| node.find_with_parent(id, None))
            .map(|(node, parent)| node.fingerprint(parent))
    }

    /// `id → fingerprint` for every node — the `snapshot
    /// fingerprints:true` payload (M5).
    pub fn fingerprint_map(&self) -> std::collections::BTreeMap<String, u64> {
        fn walk(
            node: &UiNode,
            parent: Option<&str>,
            out: &mut std::collections::BTreeMap<String, u64>,
        ) {
            out.insert(node.id.clone(), node.fingerprint(parent));
            for child in &node.children {
                walk(child, Some(node.id.as_str()), out);
            }
        }
        let mut map = std::collections::BTreeMap::new();
        for node in &self.nodes {
            walk(node, None, &mut map);
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_matches_visit_and_reuses_capacity() {
        let tree = UiTree {
            app: "t".into(),
            platform: crate::protocol::PlatformKind::Headless,
            ready: true,
            nodes: vec![
                UiNode::new("a", "window", "A")
                    .with_child(UiNode::new("b", "button", "B"))
                    .with_child(
                        UiNode::new("c", "button", "C").with_child(UiNode::new("d", "note", "D")),
                    ),
            ],
            rev: None,
        };
        assert_eq!(tree.node_count(), 4);
        let flat: Vec<&str> = tree.flatten().iter().map(|n| n.id.as_str()).collect();
        assert_eq!(flat, ["a", "b", "c", "d"]);
        let mut visited = Vec::new();
        tree.visit(&mut |n| visited.push(n.id.as_str()));
        assert_eq!(visited, flat);

        let mut reuse = Vec::with_capacity(8);
        tree.flatten_into(&mut reuse);
        let reused: Vec<&str> = reuse.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(reused, flat);
        let cap = reuse.capacity();
        tree.flatten_into(&mut reuse);
        assert!(reuse.capacity() >= cap);
        assert_eq!(reuse.len(), 4);
    }

    #[test]
    fn typed_role_constructors_match_constants() {
        assert_eq!(UiNode::window("w", "W").role, role::WINDOW);
        assert_eq!(UiNode::page("p", "P").role, role::PAGE);
        assert_eq!(UiNode::navigation("n", "N").role, role::NAVIGATION);
        assert_eq!(UiNode::button("b", "B").role, role::BUTTON);
        assert_eq!(UiNode::textbox("t", "T").role, role::TEXTBOX);
        assert!(UiNode::checkbox("c", "C").with_focused(true).focused);
        assert_eq!(UiNode::scroll("s", "S").role, role::SCROLL);
        assert!(!UiNode::note("n", "N").with_enabled(false).enabled);
        assert_eq!(UiNode::dialog("d", "About").role, role::DIALOG);
        assert!(UiNode::button("b", "B").visible);
        assert!(!UiNode::button("b", "B").with_visible(false).visible);
    }

    #[test]
    fn uinode_layout_stays_compact() {
        // AoS + String fields: 176 bytes on 64-bit with current field order.
        // Editable caret state is boxed so non-editable nodes pay only one pointer.
        // `visible` sits in the existing bool padding before Bounds.
        assert_eq!(std::mem::size_of::<UiNode>(), 176);
        assert_eq!(std::mem::size_of::<Bounds>(), 16);
    }

    fn dup_tree() -> UiTree {
        UiTree {
            app: "t".into(),
            platform: crate::protocol::PlatformKind::Headless,
            ready: true,
            nodes: vec![
                UiNode::window("root", "Root")
                    .with_child(UiNode::button("dup", "First"))
                    .with_child(
                        UiNode::list("list", "List").with_child(UiNode::button("dup", "Second")),
                    ),
            ],
            rev: None,
        }
    }

    #[test]
    fn find_all_returns_every_duplicate_in_dfs_order() {
        let tree = dup_tree();
        let names: Vec<&str> = tree
            .find_all("dup")
            .iter()
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(names, ["First", "Second"]);
        assert_eq!(tree.duplicate_ids(), vec!["dup".to_string()]);
        assert!(!tree.ids_are_unique());
    }

    #[test]
    fn require_id_zero_is_not_found() {
        let tree = dup_tree();
        let err = tree.require_id("missing").unwrap_err();
        assert!(err.contains("not found"), "{err}");
        assert!(err.contains("missing"), "{err}");
    }

    #[test]
    fn require_id_many_is_duplicate_error() {
        let tree = dup_tree();
        let err = tree.require_id("dup").unwrap_err();
        assert!(err.contains("duplicate id"), "{err}");
        assert!(err.contains('2') || err.contains("2 nodes"), "{err}");
        assert_eq!(tree.require_id("root").unwrap().name, "Root");
    }

    #[test]
    fn omitted_visible_deserializes_as_true() {
        let json = serde_json::json!({
            "id": "legacy",
            "role": "button",
            "name": "Old"
        });
        let node: UiNode = serde_json::from_value(json).unwrap();
        assert!(node.visible);
        let hidden = UiNode::button("h", "Hidden").with_visible(false);
        let value = serde_json::to_value(&hidden).unwrap();
        assert_eq!(value["visible"], false);
        let shown = UiNode::button("s", "Shown");
        let shown_json = serde_json::to_value(&shown).unwrap();
        assert!(
            shown_json.get("visible").is_none(),
            "visible=true must omit on the wire: {shown_json}"
        );
    }

    #[test]
    fn with_visible_deep_hides_descendants() {
        let node = UiNode::navigation("nav", "Nav")
            .with_child(UiNode::button("nav-a", "A"))
            .with_visible_deep(false);
        assert!(!node.visible);
        assert!(!node.children[0].visible);
    }

    #[test]
    fn bounds_intersect_requires_area() {
        let a = Bounds {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        };
        let b = Bounds {
            x: 5.0,
            y: 5.0,
            w: 10.0,
            h: 10.0,
        };
        let c = Bounds {
            x: 20.0,
            y: 20.0,
            w: 10.0,
            h: 10.0,
        };
        assert!(a.intersects(b));
        assert!(!a.intersects(c));
        assert!(!Bounds::default().intersects(a));
        assert!(!a.intersects(Bounds::default()));
    }
}
