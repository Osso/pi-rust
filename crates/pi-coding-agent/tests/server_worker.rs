use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_coding_agent::cli::server_command::{Attachment, AttachmentMode, Client, PendingRpc, SessionTurn, Worker};
use pi_coding_agent::cli::server_worker::{parse_worker_line, session_summaries, session_summary_for_id};
use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, get_control_db_path, write_session_metadata};
use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};
use serde_json::json;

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
            runtime_instance_id: JsString::from("runtime-1"),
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
        peer: pi_coding_agent::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }))
}

static SERVER_ENVIRONMENT_LOCK: Mutex<()> = Mutex::new(());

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

fn empty_worker(session_id: &str, runtime_instance_id: &str) -> Worker {
    Worker {
        waits_for_schedule: false,
        child: None,
        stdin: None,
        session_id: session_id.into(),
        session_path: None,
        cwd: "/work".into(),
        name: None,
        runtime_instance_id: runtime_instance_id.into(),
        turn: SessionTurn {
            busy: false,
            since: "2026-01-01T00:00:00.000Z".into(),
            outcome: None,
            supervisor_wait: false,
        },
        sequence: 0,
        request_number: 0,
        unload: Arc::default(),
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::new(),
        stderr: JsString::default(),
        tool_session: false,
        tool_owner: None,
        project_worker: false,
        #[cfg(target_os = "linux")]
        deployment: None,
        project_inbox: None,
        request_queue: None,
        project_model: None,
        project_goal_active: false,
        project_agents: Default::default(),
        remote_tool_grant_hash: None,
        spawn_error: false,
        pid: None,
        process_identity: None,
        #[cfg(target_os = "linux")]
        project_runners: Vec::new(),
        message_updates: Default::default(),
    }
}

#[test]
fn exact_summary_leaves_unrelated_dead_listener_for_directory_reconciliation() {
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, read_runtime_mailbox_listener, register_runtime_mailbox_listener,
    };
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().unwrap();
    let state = tempfile::tempdir().unwrap();
    let dir = state.path().display().to_string();
    let _environment = EnvironmentGuard::new(&[
        (pi_coding_agent::config::env_state_dir(), dir.clone()),
        (pi_coding_agent::config::env_agent_dir(), dir.clone()),
    ]);
    let db = get_control_db_path(&dir);
    for id in ["target", "unrelated"] {
        write_metadata(
            &db,
            id,
            &format!("/sessions/{id}.jsonl"),
            "prompt",
            1,
            "2026-01-01T00:00:00.000Z",
        );
    }
    let unrelated = RuntimeMailboxAddress {
        session_id: "unrelated".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(&db, &unrelated, i32::MAX as u32, None, Default::default()).unwrap();
    let workers = IndexMap::new();
    let summary = session_summary_for_id(&workers, &"target".into()).unwrap().unwrap();
    assert_eq!(summary["sessionId"], JsValue::String("target".into()));
    assert!(read_runtime_mailbox_listener(&db, &unrelated).unwrap().is_some());
    session_summaries(&workers).unwrap();
    assert!(read_runtime_mailbox_listener(&db, &unrelated).unwrap().is_none());
}

#[test]
fn a_starting_worker_session_is_hidden_until_its_session_id_is_known() {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, register_runtime_mailbox_listener};
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().unwrap();
    let state = tempfile::tempdir().unwrap();
    let dir = state.path().display().to_string();
    let _environment = EnvironmentGuard::new(&[
        (pi_coding_agent::config::env_state_dir(), dir.clone()),
        (pi_coding_agent::config::env_agent_dir(), dir.clone()),
    ]);
    let db = get_control_db_path(&dir);
    let session_path = JsString::from("/sessions/fresh.jsonl");
    write_metadata(&db, "fresh", "/sessions/fresh.jsonl", "", 0, "2026-01-01T00:00:00.000Z");
    let address = RuntimeMailboxAddress {
        session_id: "fresh".into(),
        agent_id: None,
    };
    let pid = std::process::id();
    register_runtime_mailbox_listener(&db, &address, pid, Some(&session_path), Default::default()).unwrap();
    let fresh = |workers: &IndexMap<JsString, _>| {
        session_summaries(workers)
            .unwrap()
            .into_iter()
            .find(|summary| summary["sessionId"] == JsValue::String("fresh".into()))
    };

    let external = fresh(&IndexMap::new()).expect("a running session outside the server is listed");
    assert_eq!(external["owner"], JsValue::String("external".into()));
    assert_eq!(external["attachment"], JsValue::String("terminal".into()));

    let mut starting = empty_worker("", "runtime-starting");
    starting.pid = Some(pid);
    let starting = Arc::new(Mutex::new(starting));
    let workers = IndexMap::from([(JsString::from("starting:runtime-starting"), Arc::clone(&starting))]);
    assert!(
        fresh(&workers).is_none(),
        "a worker still starting must not be listed as external"
    );

    starting.lock().unwrap().session_id = "fresh".into();
    let workers = IndexMap::from([(JsString::from("fresh"), starting)]);
    let owned = fresh(&workers).expect("the installed worker's session is listed");
    assert_eq!(owned["owner"], JsValue::String("server".into()));
    assert_eq!(owned["attachment"], JsValue::String("rpc".into()));
    assert_eq!(owned["runtimeInstanceId"], JsValue::String("runtime-starting".into()));
}

#[test]
fn worker_replies_resolve_only_matching_string_ids_without_forwarding_events() {
    let mut worker = empty_worker("session-1", "runtime-1");
    let sent = Arc::new(Mutex::new(Vec::new()));
    worker
        .clients
        .push(worker_test_client(AttachmentMode::Observe, false, Arc::clone(&sent)));
    let (first, mut first_reply) = tokio::sync::oneshot::channel();
    let (second, mut second_reply) = tokio::sync::oneshot::channel();
    worker.pending.insert(
        "1".into(),
        PendingRpc {
            sender: first,
            capture_dialogs: false,
        },
    );
    worker.pending.insert(
        "server-2".into(),
        PendingRpc {
            sender: second,
            capture_dialogs: false,
        },
    );

    for line in [
        r#"{"type":"response","success":true}"#,
        r#"{"type":"response","id":1,"success":true}"#,
        r#"{"type":"response","id":"unknown","success":true}"#,
        r#"{"type":"response","id":"server-2","success":false,"error":"cancelled"}"#,
        r#"{"type":"response","id":"server-2","success":true}"#,
    ] {
        parse_worker_line(&mut worker, line);
    }
    assert_eq!(
        second_reply.try_recv().unwrap().frame["error"].as_string().unwrap(),
        "cancelled"
    );
    assert!(matches!(
        first_reply.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    parse_worker_line(&mut worker, r#"{"type":"response","id":"1","success":true,"data":[7]}"#);
    assert_eq!(
        first_reply.try_recv().unwrap().frame["data"],
        pi_js_compat::js_json!([7])
    );

    parse_worker_line(&mut worker, r#"{"type":"agent_start"}"#);
    let frames = sent.lock().unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["sequence"], JsValue::Number(1.0));
    assert_eq!(frames[0]["event"]["type"].as_string().unwrap(), "agent_start");
}

fn assert_unattached_turn_outcomes(workers: &IndexMap<JsString, Arc<Mutex<Worker>>>, id: &JsString) {
    let turn = || session_summary_for_id(workers, id).unwrap().unwrap()["turn"].clone();
    let send = |event: serde_json::Value| parse_worker_line(&mut workers[id].lock().unwrap(), &event.to_string());
    let start = || send(json!({"type":"agent_start"}));
    let end = |reason: &str, retry: bool| {
        send(json!({"type":"agent_end","willRetry":retry,"messages":[
            {"role":"assistant","stopReason":"toolUse"}, {"role":"toolResult"},
            {"role":"assistant","stopReason":reason}
        ]}))
    };
    let settle = |aborted: bool| send(json!({"type":"agent_settled","aborted":aborted}));
    assert!(turn().get("outcome").is_none());
    start();
    end("error", true);
    let busy = turn();
    assert!(busy.get("outcome").is_none());
    start();
    end("stop", false);
    assert_eq!(turn(), busy);
    settle(false);
    assert_eq!(turn().get("outcome"), Some(&JsValue::String("completed".into())));
    for (reason, aborted, expected) in [("error", false, "error"), ("aborted", true, "aborted")] {
        start();
        assert!(turn().get("outcome").is_none());
        end(reason, false);
        settle(aborted);
        assert_eq!(turn()["outcome"].as_string().unwrap(), expected);
    }
    start();
    end("error", true);
    send(json!({"type":"auto_retry_end","success":false,"attempt":1,"finalError":"Retry cancelled"}));
    settle(true);
    assert_eq!(turn()["outcome"].as_string().unwrap(), "aborted");
    start();
    send(json!({"type":"agent_end","messages":[]}));
    settle(false);
    assert!(turn().get("outcome").is_none());
}

fn assert_supervisor_wait(workers: &IndexMap<JsString, Arc<Mutex<Worker>>>, id: &JsString) {
    let turn = || session_summary_for_id(workers, id).unwrap().unwrap()["turn"].clone();
    let send = |event: serde_json::Value| parse_worker_line(&mut workers[id].lock().unwrap(), &event.to_string());
    let status = |data: serde_json::Value| {
        send(json!({"type":"entry_appended","entry":{"type":"custom","customType":"supervisor-status","data":data}}))
    };
    let goal = |text: Option<&str>| {
        send(json!({"type":"extension_ui_request","id":"g","method":"setStatus","statusKey":"goal","statusText":text}))
    };
    let start = || send(json!({"type":"agent_start"}));
    let wait = || status(json!({"message":"Waiting: job","reviewAt":"2026-12-28T09:00:00.000Z"}));
    let waits = || turn().get("supervisorWait").cloned();

    start();
    wait();
    assert_eq!(waits(), None, "a busy turn is not a wait");
    send(json!({"type":"agent_settled"}));
    assert_eq!(waits(), Some(JsValue::Bool(true)));
    let since = turn()["since"].clone();
    goal(Some("goal: ship"));
    status(json!({"message":"Waiting for Supervisor…","displayId":"d"}));
    assert_eq!(waits(), Some(JsValue::Bool(true)), "the later review is still a wait");
    status(json!({"message":"Goal waiting: user decision","displayId":"d"}));
    assert_eq!(waits(), None);
    wait();
    assert_eq!(turn()["since"], since);
    for ended in [None, Some("goal paused: ship")] {
        wait();
        goal(ended);
        assert_eq!(waits(), None);
    }
    wait();
    start();
    send(json!({"type":"agent_settled"}));
    assert_eq!(waits(), None, "a new turn ends the wait");
}

#[test]
fn managed_turn_activity_reports_unattached_outcomes() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().unwrap();
    let state = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_state_dir(),
        state.path().display().to_string(),
    )]);
    let mut worker = empty_worker("managed", "rt");
    worker.project_worker = true;
    worker.cwd = "/home/osso/demo/src".into();
    worker.session_path = Some("/home/osso/demo/session.jsonl".into());
    let id = worker.session_id.clone();
    let workers = IndexMap::from([(id.clone(), Arc::new(Mutex::new(worker)))]);
    assert_unattached_turn_outcomes(&workers, &id);
}

#[test]
fn turn_activity_delta_only_changes_on_busy_transitions() {
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, register_runtime_mailbox_listener, retire_runtime_mailbox_listener,
    };
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().unwrap();
    let state = tempfile::tempdir().unwrap();
    let agent = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            state.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            agent.path().display().to_string(),
        ),
    ]);
    let db = get_control_db_path(state.path().to_str().unwrap());
    let id = JsString::from("session-1");
    let session_path = state.path().join("owned.jsonl");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    write_metadata(&db, "session-1", session_path.to_str().unwrap(), "prompt", 1, &now);
    let recipient = RuntimeMailboxAddress {
        session_id: id.clone(),
        agent_id: None,
    };
    let pid = std::process::id();
    register_runtime_mailbox_listener(
        &db,
        &recipient,
        pid,
        Some(&session_path.to_str().unwrap().into()),
        Default::default(),
    )
    .unwrap();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let worker = Arc::new(Mutex::new(empty_worker("session-1", "runtime-1")));
    worker
        .lock()
        .unwrap()
        .clients
        .push(worker_test_client(AttachmentMode::Control, false, Arc::clone(&sent)));
    let workers = IndexMap::from([(id.clone(), Arc::clone(&worker))]);
    let summary = || session_summary_for_id(&workers, &id).unwrap().unwrap();
    let initial = summary();
    assert_ne!(initial["status"], JsValue::String("ended".into()));
    let mut previous = initial.get("turn").expect("live owner initially has a turn").clone();
    assert_eq!(previous["busy"], JsValue::Bool(false));
    for (sequence, (kind, busy, changed)) in [
        ("agent_settled", false, false),
        ("agent_start", true, true),
        ("agent_end", true, false),
        ("agent_start", true, false),
        ("turn_end", true, false),
        ("agent_settled", false, true),
        ("agent_settled", false, false),
    ]
    .into_iter()
    .enumerate()
    {
        // Ensure an incorrect clock refresh on a repeated event cannot land in the same millisecond.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let event = json!({"type":kind});
        parse_worker_line(&mut worker.lock().unwrap(), &event.to_string());
        let turn = summary()["turn"].clone();
        assert_eq!(turn["busy"], JsValue::Bool(busy), "{kind}");
        if changed {
            assert_ne!(turn["since"], previous["since"], "{kind}");
        } else {
            assert_eq!(turn, previous, "{kind}");
        }
        previous = turn;
        let forwarded = &sent.lock().unwrap()[sequence];
        let packet = json!({"type":"session_event","sessionId":"session-1","runtimeInstanceId":"runtime-1","sequence":sequence + 1,"event":event});
        assert_eq!(stringify_lossless(forwarded), packet.to_string());
    }
    worker.lock().unwrap().clients.clear();
    assert_unattached_turn_outcomes(&workers, &id);
    assert_supervisor_wait(&workers, &id);
    retire_runtime_mailbox_listener(&db, &recipient, pid).unwrap();
    let ended = summary();
    assert_eq!(ended["status"], JsValue::String("ended".into()));
    assert_eq!(ended["owner"], JsValue::String("server".into()));
    assert!(
        !ended.contains_key("turn"),
        "ended entries omit turn even while ownership remains"
    );
}
