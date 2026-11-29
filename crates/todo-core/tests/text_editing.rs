//! Failing-first coverage for gpui-agent#136 text placement and caret read-back.

use gpui_agent::AgentHost;
use gpui_agent::dispatch::handle_request;
use gpui_agent::protocol::{Op, PlatformKind, Request};
use todo_core::{TodoStore, ids};

fn store_with(value: &str) -> TodoStore {
    let mut store = TodoStore::new(PlatformKind::Headless);
    store
        .dispatch(&Op::SetValue {
            target: ids::INPUT.into(),
            value: value.into(),
            expect_fingerprint: None,
        })
        .expect("seed value");
    store
}

fn raw_op(store: &mut TodoStore, wire: &str) -> gpui_agent::Response {
    let op: Op = serde_json::from_str(wire).expect("op parses");
    handle_request(store, Request::new("t", op), None, None)
}

fn input_value(store: &TodoStore) -> String {
    store
        .tree()
        .find(ids::INPUT)
        .expect("input node")
        .value
        .clone()
        .expect("input node")
}

#[test]
fn type_at_marker_inserts_at_the_caret() {
    let mut store = store_with("this is text");
    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"X","at":"this is ^text"}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "this is Xtext");
}

#[test]
fn type_before_after_and_nth_choose_the_occurrence() {
    let mut store = store_with("banana");
    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"X","after":"a","nth":2}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "banaXna");

    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"Y","before":"n","nth":2}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "banaXYna");
}

#[test]
fn type_start_end_and_replace_all_choose_whole_value_placement() {
    let mut store = store_with("middle");
    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"pre-","start":true}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "pre-middle");

    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"-post","end":true}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "pre-middle-post");

    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"all","replace_all":true}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "all");
}

#[test]
fn replace_selects_the_occurrence_then_types_over_it() {
    let mut store = store_with("this is text");
    let response = raw_op(
        &mut store,
        r#"{"op":"replace","target":"todo-input","old":"is","new":"was","nth":2}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "this was text");
}

#[test]
fn missing_and_ambiguous_placements_type_nothing() {
    let mut store = store_with("banana");
    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"X","after":"z"}"#,
    );
    assert!(!response.ok);
    assert!(response.error.expect("input node").contains("0 times"));
    assert_eq!(input_value(&store), "banana");

    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"X","after":"a"}"#,
    );
    assert!(!response.ok);
    assert!(response.error.expect("input node").contains("3 times"));
    assert_eq!(input_value(&store), "banana");
}

#[test]
fn editable_nodes_report_view_caret_and_selection() {
    let mut store = store_with("this is text");
    let response = raw_op(
        &mut store,
        r#"{"op":"replace","target":"todo-input","old":"is","new":"was","nth":2}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    let node = store.tree().find(ids::INPUT).expect("input node").clone();
    let edit = node.edit.as_ref().expect("edit state");
    assert_eq!(edit.caret, Some(8));
    assert_eq!(edit.selection, None);
    assert_eq!(edit.view.as_deref(), Some("this was^ text"));
}

#[test]
fn arrows_home_and_end_move_the_caret() {
    let mut store = store_with("abcd");
    for key in ["Home", "Right", "Right", "Left", "End"] {
        let wire = format!(r#"{{"op":"key","target":"todo-input","key":"{key}"}}"#);
        let response = raw_op(&mut store, &wire);
        assert!(response.ok, "{key}: {}", response.error.unwrap_or_default());
    }
    let tree = store.tree();
    let node = tree.find(ids::INPUT).expect("input node");
    assert_eq!(node.edit.as_ref().and_then(|edit| edit.caret), Some(4));
}

#[test]
fn type_replies_and_assert_view_read_back_caret_and_selection() {
    let mut store = store_with("this is text");
    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"X","at":"this is ^text"}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    let result = response.result.expect("type read-back");
    assert_eq!(result["caret"], 9);
    assert_eq!(result["view"], "this is X^text");

    let response = raw_op(
        &mut store,
        r#"{"op":"assert","target":"todo-input","view":"this is X^text"}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());

    let response = raw_op(
        &mut store,
        r#"{"op":"wait_until","timeout_ms":1,"target":"todo-input","view":"this is X^text"}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
}

#[test]
fn marker_selection_replaces_text_and_escaped_marker_characters_round_trip() {
    let mut store = store_with("this is text");
    let response = raw_op(
        &mut store,
        r#"{"op":"type","target":"todo-input","text":"X","at":"this [is] text"}"#,
    );
    assert!(response.ok, "{}", response.error.unwrap_or_default());
    assert_eq!(input_value(&store), "this X text");

    let mut store = store_with("^a[b]");
    store.set_draft_edit_state(5, None);
    let node = store.tree().find(ids::INPUT).expect("input node").clone();
    let edit = node.edit.as_ref().expect("edit state");
    assert_eq!(edit.view.as_deref(), Some("^^a[[b]]^"));
}

#[test]
fn editable_node_wire_fields_are_flattened_and_type_fields_stay_compatible() {
    let store = store_with("abc");
    let tree = store.tree();
    let node = tree.find(ids::INPUT).expect("input node");
    let wire = serde_json::to_value(node).expect("node serializes");
    assert_eq!(wire["caret"], 3);
    assert_eq!(wire["view"], "abc^");
    assert!(wire["selection"].is_null());
    assert!(wire.get("edit").is_none());
    let roundtrip: gpui_agent::UiNode = serde_json::from_value(wire).expect("node deserializes");
    assert_eq!(roundtrip.edit.as_ref().and_then(|edit| edit.caret), Some(3));

    let plain: gpui_agent::UiNode = serde_json::from_value(serde_json::json!({
        "id": "plain",
        "role": "button",
        "name": "Plain"
    }))
    .expect("plain node deserializes");
    assert!(plain.edit.is_none());
    let plain_wire = serde_json::to_value(&plain).expect("plain node serializes");
    assert!(plain_wire.get("view").is_none());
    assert!(plain_wire.get("caret").is_none());
    assert!(plain_wire.get("selection").is_none());

    let type_wire =
        serde_json::to_value(Op::type_text("todo-input", "x")).expect("type serializes");
    assert_eq!(type_wire["op"], "type");
    assert_eq!(type_wire["target"], "todo-input");
    assert!(type_wire.get("at").is_none());
    assert!(type_wire.get("replace_all").is_none());
}

#[test]
fn type_read_back_has_explicit_null_selection_only_when_caret_is_reported() {
    let supported = gpui_agent::ReadBack {
        exists: true,
        value: Some("abc".into()),
        view: Some("ab^c".into()),
        caret: Some(2),
        selection: None,
        checked: None,
        focused: Some(true),
        enabled: Some(true),
        changed: true,
    };
    let wire = serde_json::to_value(&supported).expect("read-back serializes");
    assert!(wire["selection"].is_null());

    let unsupported = gpui_agent::ReadBack {
        view: None,
        caret: None,
        ..supported
    };
    let wire = serde_json::to_value(&unsupported).expect("read-back serializes");
    assert!(wire.get("selection").is_none());
}
