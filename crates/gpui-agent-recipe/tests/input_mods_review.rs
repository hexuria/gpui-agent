//! Review coverage for the secondary-press and key-modifier input
//! capabilities: the recipe preflight, the feature algebra, and the
//! wire shape an issuing client produces.

use std::collections::BTreeMap;

use gpui_agent::dispatch::DispatchResult;
use gpui_agent::host::AgentHost;
use gpui_agent::protocol::{
    HelloAuth, HelloInfo, KeyModifier, Op, PROTOCOL_VERSION, PlatformKind, PressButton,
};
use gpui_agent::testing::TestHost;
use gpui_agent::tree::{UiNode, UiTree};
use gpui_agent_recipe::{
    Recipe, RunOptions, compile_plan, parse_wants, protocol_registry, run_plan, todo_registry,
};

/// A host that presses and lists exactly the features it is configured
/// with, recording what it is asked to deliver.
#[derive(Default)]
struct PressHost {
    pressed: Vec<(String, Option<String>, Vec<String>)>,
    features: Vec<&'static str>,
}

impl AgentHost for PressHost {
    fn hello(&self) -> HelloInfo {
        HelloInfo {
            protocol: PROTOCOL_VERSION,
            app: "press-host".into(),
            platform: PlatformKind::Headless,
            os: gpui_agent::protocol::host_os(),
            ready: true,
            deliveries: Vec::new(),
            auth: HelloAuth::None,
            bundle_id: None,
            executable: None,
            features: self.features.iter().map(|f| (*f).to_string()).collect(),
            framework: None,
            device: None,
        }
    }

    fn snapshot(&self) -> UiTree {
        UiTree {
            app: "press-host".into(),
            platform: PlatformKind::Headless,
            ready: true,
            nodes: vec![UiNode::new("button", "button", "Button")],
            rev: None,
        }
    }

    fn dispatch(&mut self, op: &Op) -> Result<DispatchResult, String> {
        if let Op::Press {
            target,
            button,
            modifiers,
            ..
        } = op
        {
            self.pressed.push((
                target.clone().unwrap_or_default(),
                button.is_secondary().then(|| "secondary".to_string()),
                modifiers.iter().map(|m| m.as_str().to_string()).collect(),
            ));
        }
        Ok(DispatchResult::empty())
    }
}

fn host_with(features: &[&'static str]) -> PressHost {
    PressHost {
        pressed: Vec::new(),
        features: features.to_vec(),
    }
}

#[test]
fn missing_secondary_press_is_preflighted_before_any_recipe_op() {
    let recipe = Recipe::from_json(
        r#"{"name":"ctx","steps":[
            {"id":"plain","op":"press","target":"button"},
            {"id":"menu","op":"press","target":"button","button":"secondary","needs":["plain"]}
        ]}"#,
    )
    .unwrap();
    let plan = compile_plan(&recipe, &BTreeMap::new(), &protocol_registry()).unwrap();
    let host = TestHost::spawn(host_with(&["press"]), None).unwrap();
    let state = host.host();
    let mut client = host.client();

    let error = run_plan(&mut client, &plan, &RunOptions::new()).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("before the first wave"), "{text}");
    assert!(text.contains("menu"), "{text}");
    assert!(text.contains("secondary_press"), "{text}");
    assert!(
        state.lock().unwrap().pressed.is_empty(),
        "no recipe op may reach the host"
    );
}

#[test]
fn missing_modifiers_is_preflighted_for_click_and_key_too() {
    for (step, feature) in [
        (
            r#"{"id":"m","op":"click","target":"button","modifiers":["ctrl"]}"#,
            "click",
        ),
        (
            r#"{"id":"m","op":"key","target":"button","key":"a","modifiers":["ctrl"]}"#,
            "key",
        ),
    ] {
        let recipe = Recipe::from_json(&format!(r#"{{"name":"m","steps":[{step}]}}"#)).unwrap();
        let plan = compile_plan(&recipe, &BTreeMap::new(), &protocol_registry()).unwrap();
        let host = TestHost::spawn(host_with(&["press"]), None).unwrap();
        let state = host.host();
        let mut client = host.client();
        let error = run_plan(&mut client, &plan, &RunOptions::new()).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("modifiers"), "{feature}: {text}");
        assert!(text.contains('m'), "{text}");
        assert_eq!(state.lock().unwrap().pressed.len(), 0);
    }
}

#[test]
fn a_press_needing_two_features_reports_each_missing_one_once() {
    // `secondary_press` and `modifiers` are independent capabilities: a
    // host listing neither is told both, a host listing one is told the
    // other — never a duplicate, never the one it has.
    let recipe = Recipe::from_json(
        r#"{"name":"ctx","steps":[
            {"id":"chord","op":"press","target":"button","button":"secondary","modifiers":["shift"]}
        ]}"#,
    )
    .unwrap();
    let plan = compile_plan(&recipe, &BTreeMap::new(), &protocol_registry()).unwrap();

    let host = TestHost::spawn(host_with(&["press"]), None).unwrap();
    let mut client = host.client();
    let error = run_plan(&mut client, &plan, &RunOptions::new()).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("secondary_press"), "{text}");
    assert!(text.contains("modifiers"), "{text}");

    for (features, missing, present) in [
        (
            vec!["press", "secondary_press"],
            "modifiers",
            "secondary_press",
        ),
        (vec!["press", "modifiers"], "secondary_press", "modifiers"),
    ] {
        let host = TestHost::spawn(host_with(&features), None).unwrap();
        let mut client = host.client();
        let error = run_plan(&mut client, &plan, &RunOptions::new()).unwrap_err();
        let text = error.to_string();
        assert!(text.contains(missing), "{features:?}: {text}");
        assert!(
            !text.contains(&format!("needs `{present}`")),
            "{features:?} must not be told the feature it has: {text}"
        );
    }
}

#[test]
fn capable_host_is_sent_the_secondary_modified_press_as_written() {
    let recipe = parse_wants("press button --button secondary --mod ctrl", "ctx").unwrap();
    let plan = compile_plan(&recipe, &BTreeMap::new(), &todo_registry()).unwrap();
    let host =
        TestHost::spawn(host_with(&["press", "secondary_press", "modifiers"]), None).unwrap();
    let state = host.host();
    let mut client = host.client();
    let receipt = run_plan(&mut client, &plan, &RunOptions::new()).unwrap();
    assert!(receipt.ok, "{receipt:?}");
    let pressed = &state.lock().unwrap().pressed;
    assert_eq!(
        pressed.as_slice(),
        &[(
            "button".to_string(),
            Some("secondary".to_string()),
            vec!["ctrl".to_string()]
        )]
    );
}

#[test]
fn plain_press_on_a_capable_host_needs_none_of_the_new_features() {
    // The additive shape: absent `button`/`modifiers` is the pre-feature
    // input, so the preflight has nothing new to check and the press that
    // arrives is primary and unmodified.
    let recipe = parse_wants("press button", "plain").unwrap();
    let plan = compile_plan(&recipe, &BTreeMap::new(), &todo_registry()).unwrap();
    let host = TestHost::spawn(host_with(&["press"]), None).unwrap();
    let state = host.host();
    let mut client = host.client();
    let receipt = run_plan(&mut client, &plan, &RunOptions::new()).unwrap();
    assert!(receipt.ok, "{receipt:?}");
    assert_eq!(
        state.lock().unwrap().pressed.as_slice(),
        &[("button".to_string(), None, Vec::new())]
    );
}

#[test]
fn wants_and_json_compile_to_the_same_plan_fingerprint() {
    // `.wants` is the line spelling of the JSON form: the two sources
    // below are the same recipe, so they plan to the same fingerprint.
    let wants = parse_wants(
        "press todo-item-1 --button secondary\nkey todo-input a --mod ctrl",
        "same",
    )
    .unwrap();
    let json = Recipe::from_json(
        r#"{"name":"same","steps":[
            {"id":"s1","op":"press","target":"todo-item-1","button":"secondary"},
            {"id":"s2","op":"key","target":"todo-input","key":"a","modifiers":["ctrl"],"needs":["s1"]}
        ]}"#,
    )
    .unwrap();
    // The `.wants` lines are sequential, so the json form declares the
    // same order with `needs`; both then compile the same op sequence.
    let wants_plan = compile_plan(&wants, &BTreeMap::new(), &todo_registry()).unwrap();
    let json_plan = compile_plan(&json, &BTreeMap::new(), &todo_registry()).unwrap();
    assert_eq!(
        serde_json::to_value(&wants_plan.steps[0].op).unwrap(),
        serde_json::to_value(&json_plan.steps[0].op).unwrap(),
    );
    assert_eq!(
        serde_json::to_value(&wants_plan.steps[1].op).unwrap(),
        serde_json::to_value(&json_plan.steps[1].op).unwrap(),
    );
}

#[test]
fn features_algebra_is_what_the_wire_docs_say() {
    // Pinned in one place: what each shape of the three input ops asks of
    // `hello.features`.
    let press = |button, modifiers: Vec<KeyModifier>| Op::Press {
        target: Some("b".into()),
        x: None,
        y: None,
        within: None,
        button,
        modifiers,
        expect_fingerprint: None,
    };
    assert_eq!(press(PressButton::Primary, vec![]).features(), ["press"]);
    assert_eq!(
        press(PressButton::Secondary, vec![]).features(),
        ["secondary_press"]
    );
    assert_eq!(
        press(PressButton::Primary, vec![KeyModifier::Ctrl]).features(),
        ["press", "modifiers"]
    );
    assert_eq!(
        press(PressButton::Secondary, vec![KeyModifier::Ctrl]).features(),
        ["secondary_press", "modifiers"]
    );
}

#[test]
fn wants_input_mods_run_end_to_end_on_the_todo_reference_host() {
    // The whole chain: `.wants` flags compile to the wire fields, the
    // todo host lists both capabilities so the preflight passes, and the
    // reference behavior lands — the chord selects the draft, the
    // secondary press answers the item's menu.
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use gpui_agent::server::spawn_host;
    use todo_core::TodoStore;

    let store = Arc::new(Mutex::new(TodoStore::default()));
    let (addr, shutdown) =
        spawn_host("127.0.0.1:0".parse().expect("valid addr"), None, store).expect("bind");
    let mut client = gpui_agent::AgentClient::connect(addr).with_timeout(Duration::from_secs(3));

    // The add runs first because adding clears the draft input — the
    // value the chord then selects is typed after it.
    let wants = "invoke todo.add title=live
set_value todo-input buy-milk
key todo-input a --mod ctrl
press todo-item-1 --button secondary
";
    let recipe = parse_wants(wants, "e2e").unwrap();
    let plan = compile_plan(&recipe, &BTreeMap::new(), &todo_registry()).unwrap();
    let receipt = run_plan(&mut client, &plan, &RunOptions::new()).expect("run");
    assert!(receipt.ok, "{receipt:?}");

    // The select-all step ran: its result carries the whole-draft selection.
    let select_step = receipt
        .steps
        .iter()
        .find(|step| step.id == "s3")
        .expect("key step receipt");
    let result = select_step.result.clone().expect("select-all result");
    assert_eq!(result["selection"]["start"], 0);
    assert_eq!(result["selection"]["end"], 8);

    // The secondary press answered the item menu rather than toggling.
    let menu_step = receipt
        .steps
        .iter()
        .find(|step| step.id == "s4")
        .expect("press step receipt");
    let result = menu_step.result.clone().expect("menu result");
    assert_eq!(result["menu"][0]["id"], "todo-toggle-1");
    shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
}
