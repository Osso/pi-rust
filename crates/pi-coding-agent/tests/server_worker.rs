#[path = "support/oracle.rs"]
mod oracle;

use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_coding_agent::cli::server_command::{Attachment, AttachmentMode, Client, SharedWorker, Worker};
use pi_coding_agent::cli::server_worker::{parse_worker_line, session_summaries, session_summary_for_id};
use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, get_control_db_path, write_session_metadata};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use serde_json::{Value, json};
use tokio::sync::oneshot;

fn wire(value: &JsValue) -> Value {
    value.to_serde().expect("fixture contains scalar JSON")
}

fn direct_questions(worker: &Worker) -> Vec<Value> {
    worker
        .direct_questions
        .iter()
        .map(|(id, question)| {
            json!([
                encode_node_utf8(id),
                {
                    "dialogId": encode_node_utf8(&question.dialog_id),
                    "toolCallId": encode_node_utf8(&question.tool_call_id),
                    "blocking": question.blocking,
                    "createdAt": encode_node_utf8(&question.created_at),
                    "questions": wire(&question.questions),
                    "review": if question.supervisor_escalated { "escalated" } else if question.supervisor_review { "supervisor" } else { "none" },
                }
            ])
        })
        .collect()
}

#[tokio::test]
async fn worker_response_questions_events_and_invalid_lines_match_frozen_source() {
    let mut source = oracle::TsOracle::spawn(
        "server-worker-oracle.ts",
        "packages/coding-agent/src/cli/server-worker.ts",
    );
    let expected: Value = source.request(&json!({"id": 1, "operation": "parse"}));

    let sent = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let buffered_client = worker_test_client(AttachmentMode::Observe, true, Arc::clone(&sent));
    let live_client = worker_test_client(AttachmentMode::Control, false, Arc::clone(&sent));
    let mut pending = IndexMap::new();
    let (response_tx, response_rx) = oneshot::channel::<JsValue>();
    pending.insert(JsString::from("server-1"), response_tx);
    let mut worker = Worker {
        child: None,
        stdin: None,
        session_id: JsString::from("session-1"),
        session_path: None,
        cwd: JsString::from("/tmp"),
        name: None,
        runtime_instance_id: JsString::from("runtime-1"),
        sequence: 0,
        request_number: 0,
        pending,
        clients: vec![buffered_client.clone(), live_client],
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::new(),
        stderr: JsString::default(),
        tool_session: false,
        spawn_error: false,
    };

    parse_worker_line(
        &mut worker,
        r#"{"type":"response","id":"server-1","command":"get_state","success":true,"data":{"sessionId":"session-1"}}"#,
    );
    let response = response_rx.await.expect("response frame resolves pending request");
    parse_worker_line(
        &mut worker,
        r#"{"type":"response","command":"get_state","success":true}"#,
    );
    let (direct_questions_after_request, pending_dialogs_after_request) = parse_worker_dialog_fixture(&mut worker);

    let buffered_events = buffered_worker_events(&buffered_client);
    let actual = json!({
        "responses": [wire(&response)],
        "pendingSize": worker.pending.len(),
        "sequence": worker.sequence,
        "directQuestionsAfterRequest": direct_questions_after_request,
        "directQuestions": direct_questions(&worker),
        "pendingDialogsAfterRequest": pending_dialogs_after_request,
        "pendingDialogs": worker.pending_dialogs.values().map(wire).collect::<Vec<_>>(),
        "bufferedEvents": buffered_events,
        "sent": sent.lock().expect("sent frames lock").iter().map(wire).collect::<Vec<_>>(),
        "stderr": encode_node_utf8(&worker.stderr),
    });
    let mut expected = expected["result"].clone();
    for index in 0..2 {
        expected["directQuestionsAfterRequest"][index][1]["createdAt"] =
            actual["directQuestionsAfterRequest"][index][1]["createdAt"].clone();
    }
    expected["directQuestions"][0][1]["createdAt"] = actual["directQuestions"][0][1]["createdAt"].clone();
    assert_eq!(actual["directQuestions"][0][1]["review"], "escalated");
    assert_eq!(actual, expected);

    let sent = sent.lock().expect("sent frames lock");
    assert_eq!(
        stringify_lossless(&sent[0]),
        stringify_lossless(&parse_lossless(
            r#"{"type":"session_event","sessionId":"session-1","runtimeInstanceId":"runtime-1","sequence":1,"event":{"type":"extension_ui_request","method":"questions","id":"dialog-1","toolCallId":"tool-1","blocking":true,"questions":[{"id":"q1","type":"text","message":"Continue?"}]}}"#
        )
        .expect("expected packet is valid JSON"))
    );
}

fn buffered_worker_events(buffered_client: &pi_coding_agent::cli::server_command::SharedClient) -> Vec<Value> {
    buffered_client
        .lock()
        .expect("buffered client lock")
        .attachments
        .lock()
        .expect("attachments lock")
        .get("session-1")
        .expect("session attachment")
        .events
        .iter()
        .map(|packet| {
            json!({
                "sequence": packet.sequence,
                "event": wire(&packet.event),
            })
        })
        .collect::<Vec<_>>()
}

fn worker_test_client(
    mode: AttachmentMode,
    buffering: bool,
    sent: Arc<Mutex<Vec<JsValue>>>,
) -> pi_coding_agent::cli::server_command::SharedClient {
    let sink = Arc::clone(&sent);
    let mut attachments = IndexMap::new();
    attachments.insert(
        JsString::from("session-1"),
        Attachment {
            mode,
            buffering,
            events: Vec::new(),
        },
    );
    Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| sink.lock().expect("sent frames lock").push(frame)),
        attachments: Mutex::new(attachments),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }))
}

struct EnvironmentGuard(Vec<(String, Option<String>)>);

impl EnvironmentGuard {
    fn new(values: &[(String, String)]) -> Self {
        let mut previous = Vec::new();
        for (name, value) in values {
            previous.push((name.clone(), pi_js_compat::process_env::get(name)));
            pi_js_compat::process_env::set(name, value);
        }
        Self(previous)
    }
}

impl Drop for EnvironmentGuard {
    fn drop(&mut self) {
        for (name, value) in &self.0 {
            match value {
                Some(value) => pi_js_compat::process_env::set(name, value),
                None => pi_js_compat::process_env::remove(name),
            }
        }
    }
}

fn write_metadata(
    control_db_path: &JsString,
    id: &str,
    session_path: &str,
    first_message: &str,
    message_count: i64,
    modified_at: &str,
) {
    let metadata = WritableSessionMetadata {
        session_path: session_path.into(),
        id: id.into(),
        cwd: "/work".into(),
        name: None,
        parent_session_path: None,
        archived_at: None,
        is_archived: Some(false),
        is_subagent: Some(false),
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: modified_at.into(),
        modified_at: modified_at.into(),
        message_count,
        first_message: first_message.into(),
    };
    write_session_metadata(control_db_path.clone(), &metadata).expect("write session metadata");
}

fn write_subagent_metadata(control_db_path: &JsString) {
    let metadata = WritableSessionMetadata {
        session_path: "/sessions/subagent.jsonl".into(),
        id: "s-subagent".into(),
        cwd: "/work".into(),
        name: None,
        parent_session_path: Some("pi-host://hub-id/parent-session/agent".into()),
        archived_at: None,
        is_archived: Some(false),
        is_subagent: Some(true),
        subagent_name: Some("remote-child".into()),
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: "2026-01-02T00:00:00.000Z".into(),
        modified_at: "2026-01-02T00:00:00.000Z".into(),
        message_count: 1,
        first_message: "sub-agent prompt".into(),
    };
    write_session_metadata(control_db_path.clone(), &metadata).expect("write sub-agent metadata");
}

fn empty_worker(session_id: &str, runtime_instance_id: &str) -> Worker {
    Worker {
        child: None,
        stdin: None,
        session_id: session_id.into(),
        session_path: None,
        cwd: "/work".into(),
        name: None,
        runtime_instance_id: runtime_instance_id.into(),
        sequence: 0,
        request_number: 0,
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::new(),
        stderr: JsString::default(),
        tool_session: false,
        spawn_error: false,
    }
}

#[test]
fn active_agent_summary_matches_frozen_control_db_queries_in_both_directions() {
    use pi_coding_agent::cli::server_session_agents::read_active_session_agents;
    use pi_coding_agent::core::session_control_db::with_control_db;

    let root = tempfile::tempdir().unwrap();
    let db = get_control_db_path(root.path().to_str().unwrap());
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut source = oracle::TsOracle::spawn(
        "server-session-agents-oracle.ts",
        "packages/coding-agent/src/cli/server-session-agents.ts",
    );
    let agent = |label: &str, lifecycle: &str, activity: Value, model: Value| {
        json!({
            "parentId":"main","displayName":label,"agentType":"explore","lifecycle":lifecycle,
            "currentActivity":activity,"lastActivity":{"description":"last activity"},"model":model,
            "createdAt":now,"updatedAt":now,
        })
    };
    let waiting = agent("wait", "waiting_for_input", Value::Null, Value::Null);
    let thinking = agent(
        "think",
        "running",
        json!({"phase":"thinking"}),
        json!({"providerId":"faux","modelId":"m"}),
    );
    let tools = agent(
        "tools",
        "running",
        json!({"phase":"tool","toolName":"bash","detail":"sleep 4"}),
        json!({"modelId":"local"}),
    );
    let completed = agent("completed", "completed", json!({"phase":"thinking"}), Value::Null);
    // Rust writes; TypeScript reads the actual file and compares the native projection.
    with_control_db(&db, |connection| {
        for (path, id, data) in [
            ("/main", "z", waiting.to_string()),
            ("/main", "a", thinking.to_string()),
            ("/main", "done", completed.to_string()),
            ("/other", "t", tools.to_string()),
            ("/main", "bad", "{".to_owned()),
        ] {
            connection.execute(
                "INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?,?,?,?)",
                rusqlite::params![path, id, data, now],
            )?;
        }
        Ok(())
    })
    .unwrap();
    let paths = vec!["/other".into(), "/main".into(), "/absent".into()];
    let actual = |paths: &[JsString]| {
        let result = read_active_session_agents(&db, paths).unwrap();
        serde_json::to_value(
            result
                .into_iter()
                .map(|(path, agents)| (path, agents.into_iter().map(|a| wire(&a)).collect::<Vec<_>>()))
                .collect::<Vec<_>>(),
        )
        .unwrap()
    };
    let expected: Value = source.request(&json!({"db":db,"paths":paths}));
    assert_eq!(actual(&paths), expected["summaries"]);
    assert_eq!(
        expected["summaries"],
        json!([
            ["/main",[
                {"id":"a","parentId":"main","displayName":"think","agentType":"explore","lifecycle":"running","activity":"thinking","model":"faux/m"},
                {"id":"z","parentId":"main","displayName":"wait","agentType":"explore","lifecycle":"waiting_for_input","activity":"last activity"}
            ]],
            ["/other",[{"id":"t","parentId":"main","displayName":"tools","agentType":"explore","lifecycle":"running","activity":"bash: sleep 4","model":"local"}]]
        ])
    );
    // TypeScript updates lifecycle and a tool description; Rust reads those persisted records.
    let finished = agent("think", "aborted", Value::Null, Value::Null);
    let tool = agent(
        "wait",
        "running",
        json!({"phase":"tool","toolName":"read","detail":""}),
        Value::Null,
    );
    let expected: Value = source.request(&json!({"db":db,"paths":paths,"write":[
        {"sessionPath":"/main","id":"a","data":finished}, {"sessionPath":"/main","id":"z","data":tool},
    ]}));
    assert_eq!(actual(&paths), expected["summaries"]);
    assert_eq!(expected["summaries"][0][1][0]["activity"], "read");
    assert_eq!(expected["summaries"][0][1].as_array().unwrap().len(), 1);
    assert_eq!(actual(&[]), json!([]));
}

#[tokio::test]
async fn session_summaries_and_direct_lookup_match_frozen_source() {
    let state_dir = tempfile::tempdir().expect("state directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    std::fs::write(
        agent_dir.path().join("settings.json"),
        r#"{"supervisor":{"sessionId":"s-supervisor"}}"#,
    )
    .expect("write global settings");
    let env_values = [
        (
            pi_coding_agent::config::env_state_dir(),
            state_dir.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            agent_dir.path().display().to_string(),
        ),
    ];
    let _environment = EnvironmentGuard::new(&env_values);
    let control_db_path = get_control_db_path(JsString::from(state_dir.path().display().to_string()));
    seed_summary_metadata(&control_db_path);

    let source_env = env_values
        .iter()
        .map(|(name, value)| (name.as_str(), OsString::from(value)))
        .collect::<Vec<_>>();
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-worker-oracle.ts",
        "packages/coding-agent/src/cli/server-worker.ts",
        &source_env,
    );
    let expected_summaries: Value = source.request(&json!({"id": 3, "operation": "summaries"}));
    let expected_subagent: Value = source.request(&json!({
        "id": 4,
        "operation": "summaryForId",
        "sessionId": "s-subagent",
    }));
    let expected_resumable: Value = source.request(&json!({
        "id": 5,
        "operation": "summaryForId",
        "sessionId": "s-resumable",
    }));

    let mut workers = IndexMap::<JsString, SharedWorker>::new();
    workers.insert(
        "worker".into(),
        Arc::new(Mutex::new(empty_worker("s-owned", "r-owned"))),
    );
    let actual_summaries = session_summaries(&workers)
        .expect("session summaries load")
        .iter()
        .map(|summary| {
            serde_json::from_str(&stringify_lossless(&JsValue::Object(summary.clone()))).expect("summary is valid JSON")
        })
        .collect::<Vec<Value>>();
    assert_eq!(
        actual_summaries.clone(),
        expected_summaries["result"].as_array().unwrap().clone()
    );
    let actual_subagent = session_summary_for_id(&workers, &JsString::from("s-subagent"))
        .expect("sub-agent lookup")
        .expect("sub-agent exists");
    assert_eq!(
        serde_json::from_str::<Value>(&stringify_lossless(&JsValue::Object(actual_subagent)))
            .expect("sub-agent summary JSON"),
        expected_subagent["result"]
    );
    let actual_resumable = session_summary_for_id(&workers, &JsString::from("s-resumable"))
        .expect("session lookup")
        .expect("resumable session exists");
    assert_eq!(
        actual_resumable.get("sessionPath").and_then(JsValue::as_string),
        expected_resumable["result"]["sessionPath"]
            .as_str()
            .map(JsString::from)
            .as_ref()
    );
    workers.values().next().unwrap().lock().unwrap().tool_session = true;
    assert_tool_session_is_hidden(&mut source, &workers);
    assert!(actual_summaries.iter().any(|summary| {
        summary["sessionId"] == "s-supervisor" && summary["name"] == "Supervisor" && summary["supervisor"] == true
    }));
    assert!(
        actual_summaries
            .iter()
            .any(|summary| { summary["sessionId"] == "s-resumable" && summary["firstMessage"] == "first prompt" })
    );
    assert!(!actual_summaries.iter().any(|summary| {
        summary["sessionId"] == "supervisor"
            || summary["sessionId"] == "s-empty"
            || summary["sessionId"] == "s-subagent"
    }));
}

fn assert_tool_session_is_hidden(source: &mut oracle::TsOracle, workers: &IndexMap<JsString, SharedWorker>) {
    let expected_hidden: Value = source.request(&json!({
        "id": 6,
        "operation": "summaries",
        "toolSession": true,
        "includeToolSessions": true,
    }));
    let actual_hidden = session_summaries(workers).expect("tool session is hidden");
    let actual_hidden_json = actual_hidden
        .iter()
        .map(|summary| {
            serde_json::from_str::<Value>(&stringify_lossless(&JsValue::Object(summary.clone()))).expect("summary JSON")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual_hidden_json,
        expected_hidden["result"].as_array().unwrap().clone()
    );
    assert!(
        actual_hidden_json
            .iter()
            .all(|summary| summary["sessionId"] != "s-owned")
    );
}

fn parse_worker_dialog_fixture(worker: &mut Worker) -> (Vec<Value>, Vec<Value>) {
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_request","method":"questions","id":"dialog-1","toolCallId":"tool-1","blocking":true,"questions":[{"id":"q1","type":"text","message":"Continue?"}]}"#,
    );
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_request","method":"questions","id":"dialog-2","questions":[{"id":"q2","type":"text","message":"Next?"}],"review":"supervisor"}"#,
    );
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_request","method":"select","id":"dialog-select","title":"Choose"}"#,
    );
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_request","method":"confirm","id":"dialog-confirm","title":"Confirm"}"#,
    );
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_request","method":"input","id":"dialog-input","title":"Enter"}"#,
    );
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_request","method":"editor","id":"dialog-editor","title":"Edit"}"#,
    );
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_request","method":"alert","id":"dialog-alert","title":"Alert"}"#,
    );
    let direct_questions_after_request = direct_questions(worker);
    let pending_dialogs_after_request = worker.pending_dialogs.values().map(wire).collect::<Vec<_>>();
    let fallback_question = worker
        .direct_questions
        .get("session-1:dialog-2")
        .expect("question without a tool call id is retained");
    assert_eq!(fallback_question.tool_call_id, JsString::from("dialog-2"));
    assert!(!fallback_question.blocking);
    assert!(fallback_question.supervisor_review);
    assert!(
        !worker
            .direct_questions
            .get("session-1:dialog-1")
            .unwrap()
            .supervisor_review
    );
    parse_worker_line(
        worker,
        r#"{"type":"extension_ui_update","id":"dialog-2","review":"escalated"}"#,
    );
    parse_worker_line(worker, r#"{"type":"extension_ui_dismiss","id":"dialog-confirm"}"#);
    parse_worker_line(worker, r#"{"type":"extension_ui_dismiss","id":"dialog-1"}"#);
    parse_worker_line(worker, "{bad frame");
    (direct_questions_after_request, pending_dialogs_after_request)
}

fn seed_summary_metadata(control_db_path: &JsString) {
    write_subagent_metadata(control_db_path);
    write_metadata(
        control_db_path,
        "s-resumable",
        "/sessions/resumable.jsonl",
        "first prompt",
        3,
        "2026-01-03T00:00:00.000Z",
    );
    write_metadata(
        control_db_path,
        "s-owned",
        "/sessions/owned.jsonl",
        "",
        0,
        "2026-01-04T00:00:00.000Z",
    );
    write_metadata(
        control_db_path,
        "s-supervisor",
        "/sessions/supervisor.jsonl",
        "supervisor prompt",
        2,
        "2026-01-02T00:00:00.000Z",
    );
    write_metadata(
        control_db_path,
        "supervisor",
        "/agent/supervisor-sessions/resident.jsonl",
        "resident prompt",
        4,
        "2026-01-01T00:00:00.000Z",
    );
    write_metadata(
        control_db_path,
        "s-empty",
        "/sessions/empty.jsonl",
        "",
        0,
        "2025-12-31T00:00:00.000Z",
    );
}
