use crate::shared_bundled as bundled;
use crate::shared_extensions as support;

use bundled::{Harness, HarnessOptions, test_model};
use pi_coding_agent::core::extensions::types::{
    ExtensionEvent, ModelSelectEvent, ModelSelectSource, NotifyType, SessionStartEvent, SessionStartReason,
    SessionTreeEvent,
};
use pi_coding_agent::core::extensions::{ExtensionRegistry, create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use std::sync::{Arc, Mutex};

fn model(value: &Value) -> Option<pi_ai::types::Model> {
    let object = value.as_object()?;
    let mut model = test_model(true);
    model.id = object.get("id")?.as_string()?.to_utf8().expect("model id");
    model.provider = object.get("provider")?.as_string()?.to_utf8().expect("provider");
    Some(model)
}

async fn run_case(case: &Value) -> Value {
    let runtime = create_extension_runtime();
    let mut registry = ExtensionRegistry::new();
    pi_coding_agent::bundled_extensions::register_small_extensions(
        &mut registry,
        &pi_coding_agent::bundled_extensions::SmallExtensionsOptions {
            get_debug_repl: Arc::new(|| panic!("debug must not be invoked")),
            multi_agent_store: None,
            fast_mode_authority: Default::default(),
            fetch: None,
        },
    );
    let factory = registry
        .get(&"<first-party:codex-daybreak>".into())
        .expect("daybreak registration")
        .clone();
    let extension = load_extension_from_factory(
        factory,
        &"/repo".into(),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<first-party:codex-daybreak>".into(),
    )
    .await
    .expect("extension");
    let mut options = HarnessOptions::new("/repo");
    options.model = model(&case["model"]);
    let request_model = options.model.clone().unwrap_or_else(|| test_model(true));
    options.multi_agent_agent_id = case.get("child").and_then(Value::as_string).cloned();
    options.multi_agent_requires_agent_id = case["requiresId"].as_bool().unwrap_or(false);
    let mut manager = SessionManager::in_memory(Some(&JsString::from("/repo")), None).expect("session");
    let branch_ids = case
        .get("branch")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| entry["type"].as_string().is_some_and(|value| value == "custom"))
                .map(|entry| {
                    manager
                        .append_custom_entry(
                            entry["customType"].as_string().expect("custom type"),
                            entry.get("data").cloned(),
                        )
                        .expect("entry")
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let session_manager = Arc::new(Mutex::new(manager));
    options.session_manager = Arc::clone(&session_manager);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let command = extension
        .read()
        .commands
        .get(&JsString::from("daybreak"))
        .expect("command")
        .clone();
    let payloads = run_daybreak_operations(
        case,
        &harness,
        &extension,
        &command,
        &session_manager,
        &branch_ids,
        &request_model,
    )
    .await;
    json!({
        "description": command.description,
        "entries": harness.actions.entries.lock().unwrap().iter().map(|(name, data)| json!([name, data])).collect::<Vec<_>>(),
        "notifications": harness.ui.notifications().iter().map(|(text, kind)| json!([text, match kind {
            Some(NotifyType::Warning) => "warning",
            Some(NotifyType::Info) => "info",
            Some(NotifyType::Error) => "error",
            None => "unspecified",
        }])).collect::<Vec<_>>(),
        "statuses": harness.ui.status_calls.lock().unwrap().iter().map(|(key, value)| json!([key, value])).collect::<Vec<_>>(),
        "editor": harness.ui.editor_texts.lock().unwrap().clone(), "payloads": payloads,
    })
}

async fn run_daybreak_operations(
    case: &Value,
    harness: &Harness,
    extension: &pi_coding_agent::core::extensions::Extension,
    command: &pi_coding_agent::core::extensions::types::RegisteredCommand,
    session_manager: &Mutex<SessionManager>,
    branch_ids: &[JsString],
    request_model: &pi_ai::types::Model,
) -> Vec<Value> {
    let mut payloads = Vec::new();
    for op in case["ops"].as_array().expect("ops") {
        let handlers = extension.read().handlers.clone();
        match op["kind"]
            .as_string()
            .expect("kind")
            .to_utf8()
            .expect("kind tag")
            .as_str()
        {
            "command" => (command.handler)(
                op.get("args").and_then(Value::as_string).cloned().unwrap_or_default(),
                harness.command_context(),
            )
            .await
            .expect("command"),
            "session_start" => {
                handlers.session_start[0]
                    .call(
                        SessionStartEvent {
                            reason: SessionStartReason::Resume,
                            previous_session_file: None,
                        },
                        harness.context(),
                    )
                    .await
                    .expect("session start");
            }
            "session_tree" => {
                let branch_index = op.get("branchIndex").and_then(Value::as_f64).expect("branch index") as usize;
                let new_leaf_id = branch_ids.get(branch_index).expect("selected branch id").clone();
                session_manager
                    .lock()
                    .unwrap()
                    .branch(&new_leaf_id)
                    .expect("select session branch");
                handlers.session_tree[0]
                    .call(
                        SessionTreeEvent {
                            new_leaf_id: Some(new_leaf_id),
                            old_leaf_id: None,
                            summary_entry: None,
                            from_extension: None,
                        },
                        harness.context(),
                    )
                    .await
                    .expect("session tree");
            }
            "model_select" => {
                let selected = model(&op["model"]).expect("selected model");
                *harness.model.lock().unwrap() = Some(selected.clone());
                handlers.model_select[0]
                    .call(
                        ModelSelectEvent {
                            model: selected,
                            previous_model: None,
                            source: ModelSelectSource::Set,
                        },
                        harness.context(),
                    )
                    .await
                    .expect("model select");
            }
            "before_provider_request" => {
                let event_model = op.get("model").and_then(model).unwrap_or_else(|| request_model.clone());
                let payload = harness
                    .runner
                    .emit_before_provider_request(op["payload"].clone(), event_model)
                    .await;
                payloads.push(payload);
            }
            _ => panic!("unknown op"),
        }
    }
    payloads
}

#[tokio::test]
async fn codex_daybreak_command_selects_queries_and_persists() {
    let result = run_case(&json!({
        "model": {"id": "gpt-6-sol", "provider": "openai-codex"},
        "ops": [
            {"kind": "session_start"},
            {"kind": "command", "args": " "},
            {"kind": "command", "args": "on"},
            {"kind": "command", "args": " BlUe "},
            {"kind": "command", "args": ""},
            {"kind": "model_select", "model": {"id": "gpt-6-astra", "provider": "openai-codex"}},
            {"kind": "command", "args": ""},
            {"kind": "model_select", "model": {"id": "gpt-5.5", "provider": "openai-codex-gc"}},
            {"kind": "command", "args": " OFF "},
            {"kind": "command"}
        ]
    }))
    .await;
    assert_eq!(
        result["description"],
        json!("Select the OpenAI Daybreak Blue access program for eligible Codex models in this session")
    );
    assert_eq!(
        result["entries"],
        json!([
            ["codex-daybreak", {"cyber": "daybreak_blue"}],
            ["codex-daybreak", {"cyber": null}]
        ])
    );
    assert_eq!(
        result["notifications"],
        json!([
            ["Daybreak: off", "info"],
            ["Usage: /daybreak [blue|off]", "warning"],
            ["Daybreak: blue", "info"],
            ["Daybreak: blue", "info"],
            ["Daybreak: blue (not applied to gpt-6-astra)", "warning"],
            ["Daybreak: off", "info"],
            ["Daybreak: off", "info"]
        ])
    );
    assert_eq!(
        result["statuses"],
        json!([
            ["codex-daybreak", null],
            ["codex-daybreak", "daybreak blue"],
            ["codex-daybreak", "daybreak blue inactive"],
            ["codex-daybreak", "daybreak blue"],
            ["codex-daybreak", null]
        ])
    );
    assert_eq!(result["editor"], json!(["", "", "", "", "", "", ""]));
}

#[tokio::test]
async fn codex_daybreak_commands_refuse_unsupported_providers_but_allow_off() {
    for selected in [
        json!({"id": "gpt-6-sol", "provider": "openai"}),
        json!({"id": "gpt-6-sol", "provider": "proxy"}),
        Value::Null,
    ] {
        let case = json!({
            "model": selected,
            "ops": [{"kind": "command", "args": "blue"}, {"kind": "command", "args": "off"}]
        });
        let result = run_case(&case).await;
        assert_eq!(
            result["notifications"],
            json!([
                ["Daybreak requires a Codex provider", "warning"],
                ["Daybreak: off", "info"]
            ]),
            "{case:?}"
        );
        assert_eq!(result["entries"], json!([["codex-daybreak", {"cyber": null}]]));
        assert_eq!(result["statuses"], json!([["codex-daybreak", null]]));
        assert_eq!(result["editor"], json!(["", ""]));
    }
}

#[tokio::test]
async fn codex_daybreak_children_refuse_commands_and_do_not_restore() {
    for (child, requires_id) in [(Some("child"), false), (Some(""), false), (None, true)] {
        let case = json!({
            "model": {"id": "gpt-6-sol", "provider": "openai-codex"},
            "child": child, "requiresId": requires_id,
            "branch": [{"type": "custom", "customType": "codex-daybreak", "data": {"cyber": "daybreak_blue"}}],
            "ops": [
                {"kind": "session_start"},
                {"kind": "command", "args": "blue"},
                {"kind": "command", "args": "off"},
                {"kind": "command", "args": ""},
                {"kind": "before_provider_request", "payload": {"model": "gpt-6-sol"}},
                {"kind": "before_provider_request", "payload": []}
            ]
        });
        let result = run_case(&case).await;
        assert_eq!(
            result["notifications"],
            json!([
                ["Daybreak applies only to the main thread", "warning"],
                ["Daybreak applies only to the main thread", "warning"],
                ["Daybreak applies only to the main thread", "warning"]
            ]),
            "{case:?}"
        );
        assert_eq!(result["entries"], json!([]));
        assert_eq!(result["statuses"], json!([]));
        assert_eq!(result["editor"], json!(["", "", ""]));
        assert_eq!(result["payloads"], json!([{"model": "gpt-6-sol"}, []]));
    }
}

#[tokio::test]
async fn codex_daybreak_inactive_selection_uses_request_model_id() {
    let result = run_case(&json!({
        "model": {"id": "gpt-6.1-sol", "provider": "openai-codex"},
        "ops": [
            {"kind": "command", "args": "blue"},
            {"kind": "before_provider_request", "payload": {"model": "gpt-6.1-sol"}},
            {"kind": "before_provider_request", "payload": {"model": "gpt-6-sol"}},
            {"kind": "command", "args": "off"},
            {"kind": "before_provider_request", "payload": {"model": "gpt-6-sol"}}
        ]
    }))
    .await;
    assert_eq!(
        result["entries"],
        json!([
            ["codex-daybreak", {"cyber": "daybreak_blue"}], ["codex-daybreak", {"cyber": null}]
        ])
    );
    assert_eq!(
        result["notifications"],
        json!([
            ["Daybreak: blue (not applied to gpt-6.1-sol)", "warning"],
            ["Daybreak: off", "info"]
        ])
    );
    assert_eq!(
        result["statuses"],
        json!([["codex-daybreak", "daybreak blue inactive"], ["codex-daybreak", null]])
    );
    assert_eq!(
        result["payloads"],
        json!([
            {"model": "gpt-6.1-sol"}, {"model": "gpt-6-sol", "access_programs": {"cyber": "daybreak_blue"}},
            {"model": "gpt-6-sol"}
        ])
    );
}

#[tokio::test]
async fn codex_daybreak_requests_merge_and_preserve_payload_values() {
    let raw = JsString::from_utf16(vec![0xd800]);
    let result = run_case(&json!({
        "model": {"id": "gpt-6-sol", "provider": "openai-codex"},
        "ops": [
            {"kind": "command", "args": "blue"},
            {"kind": "before_provider_request", "payload": {
                "model": "gpt-6-sol", "input": [{"content": raw}], "stream": true,
                "access_programs": {"other": "kept", "cyber": "old", "raw": raw}
            }},
            {"kind": "before_provider_request", "model": {"id": "gpt-6-luna", "provider": "openai-codex-team"},
                "payload": {"model": "gpt-6-luna", "access_programs": [], "temperature": 0.5}},
            {"kind": "before_provider_request", "model": {"id": "gpt-5.5", "provider": "openai-codex-gc"},
                "payload": {"model": "gpt-5.6-sol"}},
            {"kind": "before_provider_request", "payload": {"model": "gpt-5.5", "access_programs": "old"}}
        ]
    }))
    .await;
    assert_eq!(
        result["payloads"],
        json!([
            {"model": "gpt-6-sol", "input": [{"content": raw}], "stream": true,
                "access_programs": {"other": "kept", "cyber": "daybreak_blue", "raw": raw}},
            {"model": "gpt-6-luna", "access_programs": {"cyber": "daybreak_blue"}, "temperature": 0.5},
            {"model": "gpt-5.6-sol", "access_programs": {"cyber": "daybreak_blue"}},
            {"model": "gpt-5.5", "access_programs": {"cyber": "daybreak_blue"}}
        ])
    );
    assert_eq!(result["notifications"], json!([["Daybreak: blue", "info"]]));
}

#[tokio::test]
async fn codex_daybreak_request_guards_precede_nonobject_warnings() {
    let result = run_case(&json!({
        "model": {"id": "gpt-6-sol", "provider": "openai-codex"},
        "ops": [
            {"kind": "before_provider_request", "payload": {"model": "gpt-6-sol"}},
            {"kind": "before_provider_request", "payload": []},
            {"kind": "command", "args": "blue"},
            {"kind": "before_provider_request", "model": {"id": "gpt-6-sol", "provider": "openai"}, "payload": []},
            {"kind": "before_provider_request", "model": {"id": "gpt-6-sol", "provider": "proxy"}, "payload": {"model": "gpt-6-sol"}},
            {"kind": "before_provider_request", "payload": {"model": 42}},
            {"kind": "before_provider_request", "payload": {"input": "no model"}},
            {"kind": "before_provider_request", "payload": {"model": "GPT-6-SOL"}},
            {"kind": "before_provider_request", "payload": []},
            {"kind": "before_provider_request", "payload": null}
        ]
    })).await;
    assert_eq!(
        result["payloads"],
        json!([
            {"model": "gpt-6-sol"}, [], [], {"model": "gpt-6-sol"}, {"model": 42},
            {"input": "no model"}, {"model": "GPT-6-SOL"}, [], null
        ])
    );
    assert_eq!(
        result["notifications"],
        json!([
            ["Daybreak: blue", "info"],
            ["Daybreak skipped: provider payload is not an object", "warning"],
            ["Daybreak skipped: provider payload is not an object", "warning"]
        ])
    );
}

#[tokio::test]
async fn codex_daybreak_restores_latest_recognized_entry_for_pooled_request() {
    let result = run_case(&json!({
        "model": {"id": "codex-pool", "provider": "pool"},
        "branch": [
            {"type": "custom", "customType": "codex-daybreak", "data": {"cyber": null}},
            {"type": "custom", "customType": "codex-daybreak", "data": {"cyber": "daybreak_blue"}},
            {"type": "custom", "customType": "other", "data": {"cyber": null}},
            {"type": "custom", "customType": "codex-daybreak", "data": {"cyber": "unknown"}},
            {"type": "custom", "customType": "codex-daybreak", "data": []},
            {"type": "custom", "customType": "codex-daybreak", "data": {}},
            {"type": "custom", "customType": "codex-daybreak", "data": {"cyber": false}}
        ],
        "ops": [
            {"kind": "session_start"},
            {"kind": "command"},
            {"kind": "before_provider_request", "model": {"id": "gpt-6-sol", "provider": "openai-codex"}, "payload": {"model": "gpt-6-sol"}},
            {"kind": "before_provider_request", "payload": {"model": "gpt-6-sol"}},
            {"kind": "session_tree", "branchIndex": 0},
            {"kind": "before_provider_request", "model": {"id": "gpt-6-sol", "provider": "openai-codex"}, "payload": {"model": "gpt-6-sol"}}
        ]
    })).await;
    assert_eq!(
        result["payloads"],
        json!([
            {"model": "gpt-6-sol", "access_programs": {"cyber": "daybreak_blue"}},
            {"model": "gpt-6-sol"}, {"model": "gpt-6-sol"}
        ])
    );
    assert_eq!(
        result["notifications"],
        json!([["Daybreak: blue (not applied to codex-pool)", "warning"]])
    );
    assert_eq!(
        result["statuses"],
        json!([["codex-daybreak", "daybreak blue inactive"], ["codex-daybreak", null]])
    );
    assert_eq!(result["entries"], json!([]));
}

#[tokio::test]
async fn codex_daybreak_restores_selection_after_session_tree() {
    let result = run_case(&json!({
        "model": {"id": "gpt-6-sol", "provider": "openai-codex"},
        "branch": [
            {"type": "custom", "customType": "codex-daybreak", "data": {"cyber": null}},
            {"type": "custom", "customType": "codex-daybreak", "data": {"cyber": "daybreak_blue"}}
        ],
        "ops": [
            {"kind": "session_start"},
            {"kind": "session_tree", "branchIndex": 0},
            {
                "kind": "before_provider_request",
                "model": {"id": "gpt-6-sol", "provider": "openai-codex"},
                "payload": {"model": "gpt-6-sol"}
            }
        ]
    }))
    .await;

    assert_eq!(result["payloads"], json!([{"model": "gpt-6-sol"}]));
    assert_eq!(
        result["statuses"],
        json!([["codex-daybreak", "daybreak blue"], ["codex-daybreak", null]])
    );
}

#[tokio::test]
async fn codex_daybreak_restores_an_entry_before_a_compacted_loaded_slice() {
    let temp = tempfile::tempdir().expect("temporary session directory");
    let cwd = JsString::from(temp.path().to_str().expect("UTF-8 test path"));
    let entry_type = JsString::from("codex-daybreak");
    let manager =
        bundled::compacted_session_with_custom_entry(&cwd, &entry_type, Some(json!({"cyber": "daybreak_blue"})));
    let branch = manager.lock().unwrap().get_branch(None);
    assert!(branch.iter().all(|entry| {
        !matches!(
            entry.known().as_deref(),
            Some(pi_coding_agent::core::session_manager::KnownSessionEntry::Custom(custom))
                if custom.custom_type == "codex-daybreak"
        )
    }));

    let runtime = create_extension_runtime();
    let extension = support::extension(
        &runtime,
        &cwd.to_utf8().expect("UTF-8 test path"),
        "<first-party:codex-daybreak>",
        |pi| pi_coding_agent::bundled_extensions::codex_daybreak::codex_daybreak_extension(pi).expect("extension"),
    )
    .await;
    let mut model = test_model(true);
    model.id = "gpt-6-sol".to_owned();
    let mut options = HarnessOptions::new(&cwd.to_utf8().expect("UTF-8 test path"));
    options.model = Some(model.clone());
    options.session_manager = manager;
    let harness = Harness::new(vec![extension], runtime, options).await;
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;

    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(json!({"model": "gpt-6-sol"}), model)
            .await,
        json!({"model": "gpt-6-sol", "access_programs": {"cyber": "daybreak_blue"}})
    );
}
