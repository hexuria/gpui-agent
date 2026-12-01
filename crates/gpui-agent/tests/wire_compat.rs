//! Wire-compat goldens (PRD M1.6): the bytes an existing client sends and
//! parses must not drift. Every op present at `bench-baseline` has a pinned
//! serialized request line here; response shapes are pinned the same way.
//! If a change legitimately alters the wire format, update these strings in
//! the same commit with an explanation — never silently.

use gpui_agent::protocol::{AssertSpec, KeybindingScope, Op, PROTOCOL_VERSION, Request, Response};

fn line(op: Op) -> String {
    serde_json::to_string(&Request::new("1", op)).expect("serialize")
}

#[test]
fn protocol_version_is_two() {
    assert_eq!(PROTOCOL_VERSION, 2, "I2: protocol stays additive at v2");
}

/// `invokes` is additive: a bare unit variant with no fields of its own,
/// so the request line is exactly the op tag — the same shape `events`,
/// `revision` and `keybindings` already use.
#[test]
fn invokes_request_bytes_are_pinned() {
    assert_eq!(line(Op::Invokes), r#"{"v":2,"id":"1","op":"invokes"}"#);
    let back: Request = serde_json::from_str(r#"{"v":2,"id":"1","op":"invokes"}"#).unwrap();
    assert!(matches!(back.op, Op::Invokes));
}

/// The `invokes` reply rides the additive `result` payload like
/// `keybindings` does: `{"invokes":[…]}` with self-describing rows. A
/// successful reply without the field is malformed — a host with an
/// empty table refuses the op instead — never an empty table.
#[test]
fn invokes_response_shape_is_pinned() {
    use gpui_agent::invoke::{InvokeArg, InvokeArgType, InvokeEffect, InvokeSpec};

    let table = vec![
        InvokeSpec::new("todo.add", "Create a todo item from a title.")
            .with_effects(vec![InvokeEffect::Write])
            .with_arg(InvokeArg::required("title", InvokeArgType::String)),
        InvokeSpec::new("todo.list", "List todo items.")
            .with_effects(vec![InvokeEffect::Read])
            .idempotent(),
    ];
    let mut resp = Response::ok("1");
    resp.result = Some(gpui_agent::invoke_table_json(&table));
    // Inside the `result` payload the keys are sorted: the envelope is a
    // struct (declaration order) but the payload is a `serde_json::Value`
    // map, exactly like the `keybindings` rows.
    assert_eq!(
        serde_json::to_string(&resp).unwrap(),
        r#"{"v":2,"id":"1","ok":true,"result":{"invokes":[{"args":[{"name":"title","required":true,"type":"string"}],"description":"Create a todo item from a title.","effects":["write"],"idempotent":false,"name":"todo.add"},{"args":[],"description":"List todo items.","effects":["read"],"idempotent":true,"name":"todo.list"}]}}"#
    );
    let parsed = InvokeSpec::table_from(resp.result.as_ref()).unwrap();
    assert_eq!(parsed, table);
    // A host that predates the op answers unsupported_op (the client maps
    // that refusal to the empty table); a successful reply missing the
    // field is malformed instead.
    assert!(InvokeSpec::table_from(None).is_err());
}

/// An argument `schema` is additive inside its row: rows without it keep
/// the pinned bytes above, rows with it round-trip the JSON verbatim.
#[test]
fn invokes_response_embedded_schema_is_additive_and_lossless() {
    use gpui_agent::invoke::{InvokeArg, InvokeArgType, InvokeSpec};

    let schema = serde_json::json!({
        "type": "object",
        "properties": {"owner": {"type": "string"}},
        "required": ["owner"],
        "additionalProperties": false,
    });
    let table =
        vec![InvokeSpec::new("x.save", "Save metadata.").with_arg(
            InvokeArg::required("meta", InvokeArgType::Object).with_schema(schema.clone()),
        )];
    let wire = gpui_agent::invoke_table_json(&table);
    assert_eq!(wire["invokes"][0]["args"][0]["schema"], schema);
    let parsed = InvokeSpec::table_from(Some(&wire)).expect("schema rows parse");
    assert_eq!(parsed, table);
}

/// `"schema": null` is not the absent spelling and not a JSON Schema:
/// the wire refuses it rather than reading it as `None`. A row that
/// leaves the key out keeps parsing to `None`.
#[test]
fn invokes_response_explicit_null_schema_is_refused() {
    use gpui_agent::invoke::InvokeSpec;

    let err = InvokeSpec::table_from(Some(&serde_json::json!({
        "invokes": [{
            "name": "x.save",
            "description": "Save rows.",
            "effects": [],
            "idempotent": false,
            "args": [{"name": "rows", "type": "array", "required": true, "schema": null}],
        }],
    })))
    .unwrap_err();
    assert!(err.contains("bad invokes response"), "{err}");

    let parsed = InvokeSpec::table_from(Some(&serde_json::json!({
        "invokes": [{
            "name": "x.save",
            "description": "Save rows.",
            "effects": [],
            "idempotent": false,
            "args": [{"name": "rows", "type": "array", "required": true}],
        }],
    })))
    .expect("absent schema parses");
    assert_eq!(parsed[0].args[0].schema, None);
}

#[test]
fn request_bytes_are_pinned() {
    let cases: [(Op, &str); 20] = [
        (Op::Hello, r#"{"v":2,"id":"1","op":"hello"}"#),
        (Op::snapshot(), r#"{"v":2,"id":"1","op":"snapshot"}"#),
        (Op::Revision, r#"{"v":2,"id":"1","op":"revision"}"#),
        (
            Op::click("todo-add"),
            r#"{"v":2,"id":"1","op":"click","target":"todo-add"}"#,
        ),
        (
            Op::click_virtual("todo-add"),
            r#"{"v":2,"id":"1","op":"click","target":"todo-add","delivery":"virtual"}"#,
        ),
        (
            Op::type_text("todo-input", "hi"),
            r#"{"v":2,"id":"1","op":"type","target":"todo-input","text":"hi"}"#,
        ),
        (
            Op::SetValue {
                target: "todo-input".into(),
                value: "milk".into(),
                expect_fingerprint: None,
            },
            r#"{"v":2,"id":"1","op":"set_value","target":"todo-input","value":"milk"}"#,
        ),
        (
            Op::key("todo-input", "enter"),
            r#"{"v":2,"id":"1","op":"key","target":"todo-input","key":"enter"}"#,
        ),
        (Op::Keybindings, r#"{"v":2,"id":"1","op":"keybindings"}"#),
        (
            Op::Invoke {
                name: "todo.add".into(),
                args: serde_json::json!({"title": "x"}),
            },
            r#"{"v":2,"id":"1","op":"invoke","name":"todo.add","args":{"title":"x"}}"#,
        ),
        (
            Op::Wait { timeout_ms: None },
            r#"{"v":2,"id":"1","op":"wait","timeout_ms":null}"#,
        ),
        (
            Op::Wait {
                timeout_ms: Some(500),
            },
            r#"{"v":2,"id":"1","op":"wait","timeout_ms":500}"#,
        ),
        (Op::Shutdown, r#"{"v":2,"id":"1","op":"shutdown"}"#),
        (
            Op::screenshot("out.png"),
            r#"{"v":2,"id":"1","op":"screenshot","path":"out.png"}"#,
        ),
        (
            Op::screenshot_scrolled("tall.png", "todo-list-scroll", Some(4096)),
            r#"{"v":2,"id":"1","op":"screenshot","path":"tall.png","mode":"scrolled","target":"todo-list-scroll","max_height_px":4096}"#,
        ),
        (
            Op::keybinding("quit", KeybindingScope::Focused),
            r#"{"v":2,"id":"1","op":"keybinding","binding":"quit","scope":"focused"}"#,
        ),
        (
            Op::wait_until(
                AssertSpec {
                    target: "todo-add".into(),
                    ..AssertSpec::default()
                },
                1000,
            ),
            r#"{"v":2,"id":"1","op":"wait_until","timeout_ms":1000,"target":"todo-add"}"#,
        ),
        (
            Op::Assert {
                spec: AssertSpec {
                    target: "todo-nav".into(),
                    visible: Some(true),
                    ..AssertSpec::default()
                },
            },
            r#"{"v":2,"id":"1","op":"assert","target":"todo-nav","visible":true}"#,
        ),
        (
            Op::type_text_virtual("todo-input", "x"),
            r#"{"v":2,"id":"1","op":"type","target":"todo-input","text":"x","delivery":"virtual"}"#,
        ),
        (
            Op::key_virtual("todo-input", "enter"),
            r#"{"v":2,"id":"1","op":"key","target":"todo-input","key":"enter","delivery":"virtual"}"#,
        ),
    ];
    for (op, want) in cases {
        assert_eq!(line(op), want, "request wire bytes changed");
    }
}

#[test]
fn keybinding_with_all_fields_is_pinned() {
    let req = Request::new(
        "7",
        Op::Keybinding {
            binding: "quit".into(),
            chord: Some("cmd-q".into()),
            scope: KeybindingScope::Global,
            confirm: true,
            activate: true,
        },
    );
    assert_eq!(
        serde_json::to_string(&req).unwrap(),
        r#"{"v":2,"id":"7","op":"keybinding","binding":"quit","chord":"cmd-q","scope":"global","confirm":true,"activate":true}"#
    );
}

#[test]
fn token_and_auth_fields_stay_in_position() {
    let req = Request::new("1", Op::Hello).with_token("t").with_auth("a");
    assert_eq!(
        serde_json::to_string(&req).unwrap(),
        r#"{"v":2,"id":"1","token":"t","auth":"a","op":"hello"}"#
    );
}

#[test]
fn response_bytes_are_pinned() {
    assert_eq!(
        serde_json::to_string(&Response::ok("1")).unwrap(),
        r#"{"v":2,"id":"1","ok":true}"#
    );
    assert_eq!(
        serde_json::to_string(&Response::err("1", "nope")).unwrap(),
        r#"{"v":2,"id":"1","ok":false,"error":"nope"}"#
    );
}

/// `error_code`, `hint`, `delivery_status` and `after` are additive: a
/// reply without them parses, and a coded reply adds only the two fields.
#[test]
fn error_code_fields_are_additive() {
    let old: Response =
        serde_json::from_str(r#"{"v":2,"id":"1","ok":false,"error":"node `a` not found"}"#)
            .unwrap();
    assert!(old.error_code.is_none() && old.hint.is_none());
    assert_eq!(old.code(), Some("not_found"));
    assert_eq!(
        serde_json::to_string(&Response::err_coded("1", "stale_target: `a` changed")).unwrap(),
        r#"{"v":2,"id":"1","ok":false,"error":"stale_target: `a` changed","error_code":"stale_target","hint":"take a new snapshot and retry"}"#
    );
}

#[test]
fn legacy_clients_still_parse() {
    // v1 click: no delivery field, no `v` version bump required on read.
    let req: Request =
        serde_json::from_str(r#"{"v":1,"id":"1","op":"click","target":"todo-add"}"#).unwrap();
    assert!(req.op.delivery().is_semantic());
    // keybinding.list alias stays accepted on the wire.
    let req: Request = serde_json::from_str(r#"{"v":2,"id":"1","op":"keybinding.list"}"#).unwrap();
    assert!(matches!(req.op, Op::Keybindings));
}

#[test]
fn added_ops_keep_their_wire_names_and_omit_unset_fields() {
    use gpui_agent::{Op, Request, SwipeDirection, SystemAction};
    let line = |op: Op| serde_json::to_string(&Request::new("1", op)).unwrap();
    assert_eq!(
        line(Op::Press {
            target: Some("save".into()),
            x: None,
            y: None,
            within: None,
            button: gpui_agent::protocol::PressButton::Primary,
            modifiers: Vec::new(),
            expect_fingerprint: None,
        }),
        r#"{"v":2,"id":"1","op":"press","target":"save"}"#
    );
    assert_eq!(
        line(Op::Swipe {
            target: None,
            direction: SwipeDirection::Up,
            distance: None,
        }),
        r#"{"v":2,"id":"1","op":"swipe","direction":"up"}"#
    );
    assert_eq!(
        line(Op::System {
            action: SystemAction::KeyboardHide,
            value: None,
        }),
        r#"{"v":2,"id":"1","op":"system","action":"keyboard_hide"}"#
    );
    // A screenshot without `inline` is byte-identical to the 0.1 request.
    assert_eq!(
        line(Op::screenshot("a.png")),
        r#"{"v":2,"id":"1","op":"screenshot","path":"a.png"}"#
    );
}

#[test]
fn hello_from_a_0_1_host_still_parses_and_new_fields_are_omitted_when_unset() {
    let old = r#"{"protocol":2,"app":"x","platform":"mobile","os":"android","ready":true,"auth":"required"}"#;
    let hello: gpui_agent::HelloInfo = serde_json::from_str(old).unwrap();
    assert!(hello.framework.is_none() && hello.device.is_none() && hello.features.is_empty());
    let again = serde_json::to_string(&hello).unwrap();
    assert!(!again.contains("framework") && !again.contains("device"));
}

#[test]
fn gesture_ops_fall_back_to_the_invoke_names_0_1_hosts_knew() {
    use gpui_agent::Op;
    let legacy = Op::Scroll {
        target: Some("list".into()),
        x: None,
        y: None,
        dx: 0.0,
        dy: 120.0,
    }
    .legacy_invoke()
    .unwrap();
    assert_eq!(
        serde_json::to_value(&legacy).unwrap(),
        serde_json::json!({"op":"invoke","name":"scroll","args":{"target":"list","dx":0.0,"dy":120.0}})
    );
    // Ops no 0.1 host had are never rewritten.
    assert!(
        Op::Paste {
            target: "a".into(),
            text: "b".into()
        }
        .legacy_invoke()
        .is_none()
    );
}

#[test]
fn float_fields_parse_from_integers_floats_and_null() {
    use gpui_agent::{Op, Request};
    let req: Request = serde_json::from_str(
        r#"{"v":2,"id":"1","op":"scroll","target":"list","dx":0,"dy":-120.5,"x":null}"#,
    )
    .unwrap();
    match req.op {
        Op::Scroll { dx, dy, x, y, .. } => {
            assert_eq!((dx, dy, x, y), (0.0, -120.5, None, None));
        }
        other => panic!("{other:?}"),
    }
    assert!(
        serde_json::from_str::<Request>(r#"{"v":2,"id":"1","op":"pinch","scale":"big"}"#).is_err()
    );
}

#[test]
fn button_and_modifiers_are_absent_on_the_wire_when_unset_and_present_when_set() {
    use gpui_agent::protocol::{KeyModifier, PressButton};
    use gpui_agent::{Op, Request};

    let line = |op: Op| serde_json::to_string(&Request::new("1", op)).unwrap();
    // Unset: byte-identical to the pre-feature request, so a pre-feature
    // host reads exactly the input it already knew.
    assert_eq!(
        line(Op::Key {
            target: "input".into(),
            key: "Enter".into(),
            delivery: gpui_agent::DeliveryMode::Semantic,
            modifiers: Vec::new(),
            expect_fingerprint: None,
        }),
        r#"{"v":2,"id":"1","op":"key","target":"input","key":"Enter"}"#
    );
    // A primary button is the default and never appears on the wire.
    assert_eq!(
        line(Op::Press {
            target: Some("save".into()),
            x: None,
            y: None,
            within: None,
            button: PressButton::Primary,
            modifiers: Vec::new(),
            expect_fingerprint: None,
        }),
        r#"{"v":2,"id":"1","op":"press","target":"save"}"#
    );
    // Set: both fields appear with their snake_case spellings.
    assert_eq!(
        line(Op::Press {
            target: Some("save".into()),
            x: None,
            y: None,
            within: None,
            button: PressButton::Secondary,
            modifiers: vec![KeyModifier::Ctrl],
            expect_fingerprint: None,
        }),
        r#"{"v":2,"id":"1","op":"press","target":"save","button":"secondary","modifiers":["ctrl"]}"#
    );
    // Roundtrip: a secondary, modified press reads back exactly.
    let req: Request = serde_json::from_str(
        r#"{"v":2,"id":"1","op":"press","target":"save","button":"secondary","modifiers":["ctrl","shift"]}"#,
    )
    .unwrap();
    let Op::Press {
        button, modifiers, ..
    } = req.op
    else {
        panic!("press op");
    };
    assert_eq!(button, PressButton::Secondary);
    assert_eq!(modifiers, vec![KeyModifier::Ctrl, KeyModifier::Shift]);
}

#[test]
fn wire_rejects_bad_button_and_modifier_spellings_repeats_and_null() {
    use gpui_agent::Request;

    for bad in [
        // Unknown button spelling.
        r#"{"v":2,"id":"1","op":"press","target":"save","button":"middle"}"#,
        // Unknown modifier spelling.
        r#"{"v":2,"id":"1","op":"key","target":"i","key":"a","modifiers":["super"]}"#,
        // A repeat is a writing mistake, not input.
        r#"{"v":2,"id":"1","op":"key","target":"i","key":"a","modifiers":["ctrl","ctrl"]}"#,
        r#"{"v":2,"id":"1","op":"click","target":"i","modifiers":["shift","ctrl","shift"]}"#,
        // Explicit null is refused, as it is for `assert.states`.
        r#"{"v":2,"id":"1","op":"key","target":"i","key":"a","modifiers":null}"#,
        r#"{"v":2,"id":"1","op":"press","target":"save","button":null}"#,
        // Modifiers are strings, not the chord spelling of one string.
        r#"{"v":2,"id":"1","op":"key","target":"i","key":"a","modifiers":"ctrl"}"#,
    ] {
        assert!(
            serde_json::from_str::<Request>(bad).is_err(),
            "{bad} must not parse"
        );
    }
    // Absent and [] both mean no modifiers, on all three ops.
    for good in [
        r#"{"v":2,"id":"1","op":"key","target":"i","key":"a"}"#,
        r#"{"v":2,"id":"1","op":"key","target":"i","key":"a","modifiers":[]}"#,
        r#"{"v":2,"id":"1","op":"click","target":"i","modifiers":[]}"#,
        r#"{"v":2,"id":"1","op":"press","target":"save","button":"primary"}"#,
    ] {
        serde_json::from_str::<Request>(good).unwrap_or_else(|err| panic!("{good}: {err}"));
    }
}
