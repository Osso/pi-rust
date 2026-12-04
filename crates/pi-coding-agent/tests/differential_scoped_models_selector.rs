use crate::shared_oracle as oracle;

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
    let change = events.clone();
    let persist = events.clone();
    let cancel = events.clone();
    let mutate = request["mutateCallbacks"].as_bool().unwrap_or(false);
    let fail_change = request["callbackError"] == "change";
    let fail_persist = request["callbackError"] == "persist";
    let fail_cancel = request["callbackError"] == "cancel";
    let mut selector = ScopedModelsSelectorComponent::new(
        ModelsConfig {
            all_models: request["models"].as_array().unwrap().iter().map(model).collect(),
            enabled_model_ids: request["enabled"].as_array().map(|ids| ids.iter().map(units).collect()),
        },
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
        },
    );
    let width = request["width"].as_u64().unwrap() as usize;
    let snapshot = |selector: &mut ScopedModelsSelectorComponent, error: Option<JsString>| {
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
        let mut snapshot =
            json!({"lines":lines,"search":search_value,"focused":focused,"events":events.borrow().clone()});
        if request["children"].as_bool().unwrap_or(false) {
            let children: Vec<_> = selector.as_container().map_or_else(Vec::new, |container| {
                container
                    .children()
                    .iter()
                    .flat_map(|child| child.borrow_mut().render(width))
                    .map(|line| line.units().to_vec())
                    .collect()
            });
            snapshot["children"] = json!(children);
        }
        if let Some(error) = error {
            snapshot["error"] = json!(error.to_utf8().unwrap());
        }
        snapshot
    };
    let mut snapshots = vec![snapshot(&mut selector, None)];
    let extra = pi_tui::tui::component(InvalidatingChild::default());
    for step in request["steps"].as_array().unwrap() {
        let mut apply = || match step["op"].as_str().unwrap() {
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
            "remove" => selector.remove_child(&extra),
            "clear" => selector.clear(),
            value => panic!("unknown step {value}"),
        };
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

#[test]
fn scoped_model_public_state_and_failure_sequences_match_frozen() {
    let base = vec![fixture("a", "Alpha"), fixture("b", "Beta")];
    let mut custom_cancel = request(
        base.clone(),
        None,
        vec![
            search("Beta"),
            key("\u{11}"),
            key("\u{3}"),
            key("\u{1b}"),
            key("\u{1b}[21~"),
        ],
    );
    custom_cancel["bindings"] = json!({"app.clear":["ctrl+q"],"tui.select.cancel":["f10"]});
    let mut inherited = request(
        base.clone(),
        None,
        vec![
            json!({"op":"focus","value":true}),
            json!({"op":"add"}),
            json!({"op":"invalidate"}),
            json!({"op":"remove"}),
            json!({"op":"focus","value":false}),
            json!({"op":"clear"}),
            key("\u{1b}[B"),
        ],
    );
    inherited["children"] = json!(true);
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let mut cases = scoped_model_state_cases(base, custom_cancel, inherited);
    append_scoped_model_failure_and_edge_cases(&mut cases);
    let mut oracle = oracle::TsOracle::spawn("scoped-models-selector-oracle.ts", "packages/coding-agent/src");
    let mut mismatches = Vec::new();
    for (name, request) in cases {
        let expected = oracle.request(&request);
        assert_eq!(expected["ok"], true, "source {name}: {expected}");
        let actual = native(&request, false);
        let expected = &expected["output"];
        if actual != *expected {
            let index = actual
                .as_array()
                .unwrap()
                .iter()
                .zip(expected.as_array().unwrap())
                .position(|(actual, expected)| actual != expected)
                .unwrap();
            let fields: Vec<_> = ["lines", "children", "search", "events", "focused", "error"]
                .into_iter()
                .filter(|field| actual[index][field] != expected[index][field])
                .collect();
            eprintln!(
                "{name}: first differing step {index}; fields {fields:?}; source error {} / native error {}",
                expected[index]["error"], actual[index]["error"]
            );
            for field in ["lines", "children"] {
                if let (Some(actual_lines), Some(expected_lines)) =
                    (actual[index][field].as_array(), expected[index][field].as_array())
                {
                    for (line, (actual, expected)) in actual_lines.iter().zip(expected_lines).enumerate() {
                        if actual != expected {
                            eprintln!(
                                "first {field} line {line}: source {:?} / native {:?}",
                                units(expected),
                                units(actual)
                            );
                            break;
                        }
                    }
                }
            }
            mismatches.push(name);
        }
    }
    assert!(mismatches.is_empty(), "source/native mismatches: {mismatches:?}");
}

fn scoped_model_state_cases(base: Vec<Value>, custom_cancel: Value, inherited: Value) -> Vec<(&'static str, Value)> {
    let mut cases = vec![
        (
            "duplicate-model-last-write",
            request(
                vec![fixture("a", "first"), fixture("a", "last")],
                None,
                vec![key("\u{1b}[B")],
            ),
        ),
        (
            "explicit-scope-ordered-duplicate-rows",
            request(
                vec![
                    fixture("a", "First Alpha"),
                    fixture("b", "Beta"),
                    fixture("c", "Gamma"),
                    fixture("d", "Delta"),
                    fixture("a", "Last Alpha"),
                ],
                Some(vec!["provider/d", "provider/b", "provider/d"]),
                vec![key("\u{1b}[A"), key("\u{1b}[A"), key("\u{1b}[A"), key("\u{13}")],
            ),
        ),
        (
            "reorder-later-enabled-duplicate",
            request(
                vec![fixture("a", "Alpha"), fixture("b", "Beta"), fixture("c", "Gamma")],
                Some(vec!["provider/a", "provider/b", "provider/a", "provider/c"]),
                vec![
                    key("\u{1b}[B"),
                    key("\u{1b}[B"),    // Select the second a.
                    key("\u{1b}[1;3A"), // First a is already at the upper boundary.
                    key("\u{1b}[1;3B"), // Swap to [b, a, a, c] and select the first a.
                    key("\u{13}"),      // Persist the callback order, including both copies.
                ],
            ),
        ),
        (
            "bulk-enable-duplicate-catalog-then-filtered-clear",
            request(
                vec![fixture("a", "Alpha"), fixture("b", "Beta"), fixture("b", "Beta")],
                Some(vec![]),
                vec![
                    key("\u{1}"), // Enable all -> explicit [a, b], not null.
                    key("\u{13}"),
                    key("Beta"),
                    key("\u{18}"), // Clear filtered b -> [a].
                    key("\u{13}"),
                ],
            ),
        ),
        (
            "bulk-enable-duplicate-scope-normalizes-by-length",
            request(
                vec![fixture("a", "Alpha"), fixture("b", "Beta"), fixture("c", "Gamma")],
                Some(vec!["provider/a", "provider/a"]),
                vec![
                    key("Beta"),
                    key("\u{1}"), // [a, a, b] reaches catalog length -> null.
                    key("\u{13}"),
                    key("\u{18}"), // Clear filtered b from null -> [a, c].
                    key("\u{13}"),
                ],
            ),
        ),
        (
            "live-search-input",
            request(
                base.clone(),
                None,
                vec![search("Beta"), key("\u{3}"), search("Beta"), key("\r")],
            ),
        ),
        ("custom-cancel-bindings", custom_cancel),
        ("inherited-container", inherited),
        (
            "filtered-reorder-underflow",
            request(
                base,
                Some(vec!["provider/a", "provider/b"]),
                vec![search("Beta"), key("\u{1b}[C"), key("\u{1b}[1;3A"), key("\u{1b}[B")],
            ),
        ),
    ];
    let mut proxy_model = fixture("openai/gpt-5", "GPT-5");
    proxy_model["provider"] = json!("openrouter");
    let mut openai_model = fixture("gpt-5", "GPT-5");
    openai_model["provider"] = json!("openai");
    cases.push((
        "exact-provider-id-ranks-first",
        request(vec![proxy_model, openai_model], None, vec![key("openai/gpt-5")]),
    ));
    append_scoped_model_mutation_cases(&mut cases);
    cases
}

fn append_scoped_model_mutation_cases(cases: &mut Vec<(&'static str, Value)>) {
    for enabled in [
        None,
        Some(vec![]),
        Some(vec!["provider/b"]),
        Some(vec!["missing/model", "provider/b"]),
        Some(vec!["provider/b", "provider/b"]),
    ] {
        let mut models = vec![fixture("a", "Alpha"), fixture("b", "Beta"), fixture("c", "Gamma")];
        models[2]["provider"] = json!("other");
        cases.push((
            "mutation-helpers",
            request(
                models,
                enabled,
                vec![
                    key("\u{1b}[A"),
                    key("\u{1b}[B"),
                    key("\u{1}"),
                    key("\u{18}"),
                    key("\r"),
                    key("\u{1b}[1;3A"),
                    key("\u{1b}[1;3B"),
                    key("\u{10}"),
                    key("\u{13}"),
                    key("Beta"),
                    key("\u{18}"),
                    key("\u{1}"),
                    key("\u{3}"),
                    key("\u{3}"),
                    key("\u{1b}"),
                ],
            ),
        ));
    }
}

fn append_scoped_model_failure_and_edge_cases(cases: &mut Vec<(&'static str, Value)>) {
    for kind in ["change", "persist", "cancel"] {
        let mut failure = request(
            vec![fixture("a", "Alpha"), fixture("b", "Beta")],
            None,
            vec![key("\r"), key("\u{13}"), key("\u{1b}")],
        );
        failure["callbackError"] = json!(kind);
        cases.push(("synchronous-callback-error", failure));
    }
    let mut raw = request(
        vec![fixture("a", "Alpha")],
        Some(vec![]),
        vec![
            json!({"op":"key","units":[55296]}),
            key("\r"),
            key("\u{3}"),
            key("\u{13}"),
        ],
    );
    raw["enabled"] = json!([[55296]]);
    cases.push(("raw-missing-id-and-search", raw));
    cases.push((
        "empty-model-list",
        request(
            vec![],
            None,
            vec![
                key("\u{1b}[A"),
                key("\u{1b}[B"),
                key("\r"),
                key("\u{10}"),
                key("\u{1b}[1;3A"),
                key("\u{1}"),
                key("\u{18}"),
                key("\u{13}"),
            ],
        ),
    ));
    let mut many = request(
        (0..12)
            .map(|id| fixture(&format!("m{id}"), &format!("Model {id}")))
            .collect(),
        None,
        (0..15).map(|_| key("\u{1b}[B")).collect(),
    );
    many["width"] = json!(24);
    cases.push(("scroll-and-wrap-narrow", many));
}

#[test]
fn filtered_reorder_matches_frozen_process_boundary() {
    use std::{path::PathBuf, process::Command};
    const CHILD: &str = "PI_SCOPED_UNCAUGHT_NATIVE";
    if std::env::var_os(CHILD).is_some() {
        pi_coding_agent::utils::uncaught::install_uncaught_handler();
        println!("before");
        native(
            &request(
                vec![fixture("a", "Alpha"), fixture("b", "Beta")],
                Some(vec!["provider/a", "provider/b"]),
                vec![search("Beta"), key("\u{1b}[C"), key("\u{1b}[1;3A")],
            ),
            true,
        );
        println!("after");
        return;
    }
    let lock: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/porting/source-lock.json"
    )))
    .unwrap();
    let source = PathBuf::from(lock["worktree"].as_str().unwrap());
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&source)
        .output()
        .unwrap();
    assert!(head.status.success());
    assert_eq!(
        std::str::from_utf8(&head.stdout).unwrap().trim(),
        lock["commit"].as_str().unwrap()
    );
    let source_output = Command::new(source.join("node_modules/.bin/tsx"))
        .arg("--tsconfig")
        .arg(source.join("tsconfig.json"))
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/scoped-models-selector-oracle.ts"))
        .arg(source.join("packages/coding-agent/src"))
        .env("PI_SCOPED_UNCAUGHT", "1")
        .output()
        .unwrap();
    let native_output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "filtered_reorder_matches_frozen_process_boundary",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    for (name, output) in [("source", &source_output), ("native", &native_output)] {
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let events: Vec<_> = std::str::from_utf8(&output.stdout)
            .unwrap()
            .lines()
            .filter(|line| matches!(*line, "before" | "after" | "change" | "persist"))
            .collect();
        assert_eq!(
            events,
            ["before", "change", "after"],
            "{name} must finish the reorder and callback"
        );
    }
}

// Shared support is compiled once per integration target.
#[path = "support/oracle.rs"]
pub mod shared_oracle;
