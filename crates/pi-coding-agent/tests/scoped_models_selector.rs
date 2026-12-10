use pi_ai::types::{Modality, Model, ModelCost};
use pi_coding_agent::{
    core::keybindings::KeybindingsManager,
    modes::interactive::{
        components::scoped_models_selector::{
            EnabledIds, ModelsCallbacks, ModelsConfig, ScopedModelsSelectorComponent,
        },
        theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme, set_theme_instance},
    },
    utils::uncaught::{catch_panics, format_uncaught},
};
use pi_js_compat::js_json::JsString;
use pi_tui::Component;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

static NATIVE_TEST_LOCK: Mutex<()> = Mutex::new(());

fn units(value: &Value) -> JsString {
    JsString::from_utf16(
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_u64().unwrap() as u16)
            .collect(),
    )
}
fn initialize(request: &Value) {
    let colors: Vec<_> = REQUIRED_COLORS
        .iter()
        .map(|name| ((*name).into(), ColorValue::Index(0.0)))
        .collect();
    set_theme_instance(Arc::new(
        Theme::new(&colors, &colors, ColorMode::Color256, None, None).unwrap(),
    ));
    let bindings = request["bindings"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(action, values)| {
            (
                action.as_str().into(),
                values
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|value| value.as_str().unwrap().into())
                    .collect(),
            )
        })
        .collect();
    KeybindingsManager::new(bindings, None).install();
}
fn model(value: &Value) -> Model {
    Model {
        properties: Default::default(),
        id: value["id"].as_str().unwrap().into(),
        name: value["name"].as_str().unwrap().into(),
        provider: value["provider"].as_str().unwrap().into(),
        api: "openai-completions".into(),
        base_url: JsString::default(),
        reasoning: false,
        thinking_level_map: None,
        input: vec![Modality::Text],
        cost: ModelCost::default(),
        context_window: 128000.0,
        auto_compaction_threshold: None,
        max_tokens: 4096.0,
        headers: None,
        compat: None,
    }
}
fn emit(events: &RefCell<Vec<Value>>, kind: &str, mut ids: EnabledIds, mutate: bool, fail: bool) {
    events.borrow_mut().push(
        json!({"kind":kind,"ids":ids.as_ref().map(|ids| ids.iter().map(|id| id.units().to_vec()).collect::<Vec<_>>())}),
    );
    if mutate && let Some(ids) = &mut ids {
        ids.push("callback/mutation".into());
    }
    if fail {
        pi_coding_agent::utils::uncaught::throw_uncaught("Error", pi_js_compat::js_format!("callback {}", kind));
    }
}
#[derive(Default)]
struct InvalidatingChild {
    invalidations: usize,
}
impl Component for InvalidatingChild {
    fn render(&mut self, _: usize) -> Vec<JsString> {
        vec![pi_js_compat::js_format!(
            "extra{}{}",
            self.invalidations,
            JsString::from_utf16(vec![0xd800])
        )]
    }
    fn invalidate(&mut self) {
        self.invalidations += 1;
    }
}
fn native(request: &Value, uncaught: bool) -> Value {
    let _lock = NATIVE_TEST_LOCK.lock().unwrap();
    initialize(request);
    let events = Rc::new(RefCell::new(Vec::<Value>::new()));
    let mut selector = ScopedModelsSelectorComponent::new(
        ModelsConfig {
            all_models: request["models"].as_array().unwrap().iter().map(model).collect(),
            enabled_model_ids: request["enabled"].as_array().map(|ids| ids.iter().map(units).collect()),
        },
        scoped_models_callbacks(&events, request, uncaught),
    );
    let width = request["width"].as_u64().unwrap() as usize;
    let children = request["children"].as_bool().unwrap_or(false);
    let snapshot = |selector: &mut ScopedModelsSelectorComponent, error: Option<JsString>| {
        selector_snapshot(selector, width, children, &events.borrow(), error)
    };
    let mut snapshots = vec![snapshot(&mut selector, None)];
    let extra = pi_tui::tui::component(InvalidatingChild::default());
    for step in request["steps"].as_array().unwrap() {
        let mut apply = || apply_selector_step(&mut selector, step, &extra);
        let result = if uncaught {
            apply();
            Ok(())
        } else {
            catch_panics(apply)
        };
        snapshots.push(snapshot(
            &mut selector,
            result.err().map(|error| format_uncaught(error.as_ref())),
        ));
    }
    json!(snapshots)
}

fn scoped_models_callbacks(events: &Rc<RefCell<Vec<Value>>>, request: &Value, uncaught: bool) -> ModelsCallbacks {
    let change = events.clone();
    let persist = events.clone();
    let cancel = events.clone();
    let mutate = request["mutateCallbacks"].as_bool().unwrap_or(false);
    let fail_change = request["callbackError"] == "change";
    let fail_persist = request["callbackError"] == "persist";
    let fail_cancel = request["callbackError"] == "cancel";
    ModelsCallbacks {
        on_change: Rc::new(move |ids| {
            if uncaught {
                println!("change");
            }
            emit(&change, "change", ids, mutate, fail_change);
        }),
        on_persist: Rc::new(move |ids| {
            if uncaught {
                println!("persist");
            }
            emit(&persist, "persist", ids, mutate, fail_persist);
        }),
        on_cancel: Rc::new(move || {
            cancel.borrow_mut().push(json!({"kind":"cancel"}));
            if fail_cancel {
                pi_coding_agent::utils::uncaught::throw_uncaught("Error", "callback cancel");
            }
        }),
    }
}

fn selector_snapshot(
    selector: &mut ScopedModelsSelectorComponent,
    width: usize,
    children: bool,
    events: &[Value],
    error: Option<JsString>,
) -> Value {
    let lines: Vec<_> = selector
        .render(width)
        .iter()
        .map(|line| line.units().to_vec())
        .collect();
    let search = selector.get_search_input();
    let (search_value, focused) = {
        let input = search.borrow();
        (input.get_value().units().to_vec(), pi_tui::Focusable::focused(&*input))
    };
    let mut snapshot = json!({"lines":lines,"search":search_value,"focused":focused,"events":events.to_vec()});
    if children {
        snapshot["children"] = json!(render_children(selector, width));
    }
    if let Some(error) = error {
        snapshot["error"] = json!(error.to_utf8().unwrap());
    }
    snapshot
}

fn render_children(selector: &mut ScopedModelsSelectorComponent, width: usize) -> Vec<Vec<u16>> {
    selector.as_container().map_or_else(Vec::new, |container| {
        container
            .children()
            .iter()
            .flat_map(|child| child.borrow_mut().render(width))
            .map(|line| line.units().to_vec())
            .collect()
    })
}

fn apply_selector_step(selector: &mut ScopedModelsSelectorComponent, step: &Value, extra: &pi_tui::tui::ComponentRef) {
    match step["op"].as_str().unwrap() {
        "key" => selector.handle_input(&units(&step["units"])),
        "search" => {
            selector
                .get_search_input()
                .borrow_mut()
                .set_value(units(&step["units"]));
        }
        "focus" => selector
            .as_focusable_mut()
            .unwrap()
            .set_focused(step["value"].as_bool().unwrap()),
        "invalidate" => selector.invalidate(),
        "add" => selector.add_child(extra.clone()),
        "remove" => selector.remove_child(extra),
        "clear" => selector.clear(),
        value => panic!("unknown step {value}"),
    }
}
fn key(data: &str) -> Value {
    json!({"op":"key","units":data.encode_utf16().collect::<Vec<_>>()})
}
fn search(data: &str) -> Value {
    json!({"op":"search","units":data.encode_utf16().collect::<Vec<_>>()})
}
fn fixture(id: &str, name: &str) -> Value {
    json!({"id":id,"name":name,"provider":"provider"})
}
fn request(models: Vec<Value>, enabled: Option<Vec<&str>>, steps: Vec<Value>) -> Value {
    json!({"models":models,"enabled":enabled.map(|ids| ids.into_iter().map(|id| id.encode_utf16().collect::<Vec<_>>()).collect::<Vec<_>>()),"width":80,"steps":steps,"bindings":{},"mutateCallbacks":true})
}
#[test]
fn unavailable_scoped_models_are_pruned_before_reorder_and_persist() {
    let request = request(
        vec![fixture("a", "Alpha"), fixture("b", "Beta"), fixture("c", "Gamma")],
        Some(vec!["provider/a", "provider/logged-out", "provider/b"]),
        vec![key("\u{1b}[1;3B"), key("\u{1b}[27;5;13~")],
    );
    let snapshots = native(&request, false);
    let frame = JsString::join(snapshots[0]["lines"].as_array().unwrap().iter().map(units), "\n")
        .to_utf8()
        .unwrap();
    assert!(frame.contains("2/3 enabled"), "{frame:?}");

    let persisted_ids = snapshots.as_array().unwrap().last().unwrap()["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "persist")
        .unwrap()["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(units)
        .collect::<Vec<_>>();
    assert_eq!(
        persisted_ids,
        vec![JsString::from("provider/b"), JsString::from("provider/a")]
    );
}

#[test]
fn configured_clear_and_cancel_bindings_control_search_and_exit() {
    let mut request = request(
        vec![fixture("a", "Alpha"), fixture("b", "Beta")],
        None,
        vec![
            search("Beta"),
            key("\u{11}"),
            key("\u{3}"),
            key("\u{1b}"),
            key("\u{1b}[21~"),
        ],
    );
    request["bindings"] = json!({"app.clear":["ctrl+q"],"tui.select.cancel":["f10"]});

    let snapshots = native(&request, false);
    assert_eq!(units(&snapshots[1]["search"]).to_utf8().unwrap(), "Beta");
    assert!(units(&snapshots[2]["search"]).is_empty(), "{snapshots:?}");
    assert_eq!(snapshots[3]["events"], json!([]));
    assert_eq!(snapshots[4]["events"], json!([]));
    assert_eq!(snapshots[5]["events"], json!([{"kind":"cancel"}]));
}
