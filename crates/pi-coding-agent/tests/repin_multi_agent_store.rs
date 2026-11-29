use crate::shared_oracle as oracle;
use pi_coding_agent::bundled_extensions::agents_core::mailbox_runtime::{SendAgentMessageParams, send_agent_message};
use pi_coding_agent::core::extensions::{ExtensionContext, ExtensionRunner};
use pi_coding_agent::core::multi_agent_store::*;
use pi_coding_agent::core::session_manager::{NewSessionOptions, SessionManager, SharedSessionManager};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[path = "support/extensions.rs"]
mod extension_support;
struct Session {
    db: String,
    path: String,
}
impl SessionPersistence for Session {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.db.as_str().into())
    }
    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.path.as_str().into())
    }
}
fn input() -> RecordOutboundSessionMessageInput {
    serde_json::from_value(json!({"fromAgentId":"main","toAgentId":"main","body":"body"})).unwrap()
}
fn call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let r = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(r["output"][0]["ok"], true, "{r}");
    r["output"][0]["value"].clone()
}
#[test]
fn delivered_message_is_removed_and_original_snapshot_returned() {
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let msg = store.record_outbound_session_message(&input()).unwrap();
    assert_eq!(store.mark_mailbox_message_delivered(&msg.id).unwrap().unwrap(), msg);
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
#[test]
fn mailbox_expires_at_controlled_creation_age_not_updated_age() {
    let now = Arc::new(Mutex::new(pi_js_compat::date::js_now_millis() as i64));
    let clock = now.clone();
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(move || {
            Ok(pi_coding_agent::utils::iso_time::format_iso_millis(*clock.lock().unwrap()).into())
        })),
    });
    store.record_outbound_session_message(&input()).unwrap();
    *now.lock().unwrap() += 86_400_000 - 1;
    assert_eq!(store.list_mailbox_messages().unwrap().len(), 1);
    *now.lock().unwrap() += 1;
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
#[test]
fn ts_removed_persisted_row_is_evicted_without_resurrection() {
    let tmp = tempfile::tempdir().unwrap();
    let session = Session {
        db: tmp.path().join("control.sqlite").display().to_string(),
        path: "/fixture/s".into(),
    };
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    call(&mut ts, "readMultiAgentState", json!([session.db, session.path]));
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    store.set_persistence_session_manager(Some(&session));
    let msg = store.record_outbound_session_message(&input()).unwrap();
    assert_eq!(store.list_mailbox_messages().unwrap().len(), 1);
    call(
        &mut ts,
        "consumeRuntimeMailboxMessageByStoreRef",
        json!([session.db,{"sessionPath":session.path,"messageId":msg.id}]),
    );
    assert!(store.list_mailbox_messages().unwrap().is_empty());
    assert!(store.mark_mailbox_message_failed(&msg.id, "late").unwrap().is_none());
    assert!(
        call(
            &mut ts,
            "getMultiAgentMailboxMessageStatus",
            json!([session.db, session.path, msg.id])
        )
        .is_null()
    );
}
#[test]
fn persisted_tool_activity_roundtrip_preserves_detail() {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let activity: AgentCurrentActivity = serde_json::from_value(
        json!({"phase":"tool","startedAt":now,"toolCallId":"t","toolName":"read","detail":"/fixture/a.rs"}),
    )
    .unwrap();
    assert_eq!(serde_json::to_value(activity).unwrap()["detail"], "/fixture/a.rs");
}
fn explore_consultation_agent(id: &str, lifecycle: &str, revision: i64, now: &str) -> AgentSnapshot {
    serde_json::from_value(json!({
        "id": id,
        "displayName": id,
        "agentType": "explore",
        "origin": "attached",
        "exploreConsultation": true,
        "lifecycle": lifecycle,
        "revision": revision,
        "createdAt": now,
        "updatedAt": now,
        "cwd": "/repo",
        "permission": {"policy": "read-only", "narrowed": true}
    }))
    .unwrap()
}

#[test]
fn attached_parent_contact_and_explore_marker_roundtrip_both_ways() {
    let temporary = tempfile::tempdir().unwrap();
    let session = Session {
        db: temporary.path().join("control.sqlite").display().to_string(),
        path: "/fixture/explore-consultation".into(),
    };
    let mut source = oracle::TsOracle::spawn(
        "multi-agent-store-oracle.ts",
        "packages/coding-agent/src/core/multi-agent-store.ts",
    );
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let source_agent = explore_consultation_agent("source-written", "running", 1, &now);
    let terminal_agent = explore_consultation_agent("source-terminal", "completed", 2, &now);
    let mut source_empty_parent = explore_consultation_agent("source-empty", "running", 1, &now);
    source_empty_parent.parent_id = Some("".into());
    source_empty_parent.origin = None;
    let native_agent = explore_consultation_agent("native-written", "running", 1, &now);
    let mut native_empty_parent = explore_consultation_agent("native-empty", "running", 1, &now);
    native_empty_parent.parent_id = Some("".into());
    native_empty_parent.origin = None;
    let mut control_db_source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for (agent_id, agent) in [
        ("source-written", &source_agent),
        ("source-empty", &source_empty_parent),
        ("native-written", &native_agent),
        ("native-empty", &native_empty_parent),
    ] {
        call(
            &mut control_db_source,
            "bootstrapMultiAgentAgent",
            json!([session.db.clone(), session.path.clone(), agent_id, agent]),
        );
    }
    let response = source.request(&json!({
        "id": 21,
        "now": now.clone(),
        "steps": [
            {"op":"probeRestoreListeners","args":[session.db.clone(),session.path.clone(),source_agent.clone(),terminal_agent]},
            {"op":"contactParent","args":["source-written",{"body":"source attached request"}]},
            {"op":"getAgent","args":["source-written"]},
            {"op":"publishLifecycleCoordinatorSnapshot","args":[source_empty_parent.clone()]},
            {"op":"contactParent","args":["source-empty",{"body":"source empty-parent request"}]}
        ]
    }));
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["output"][1]["ok"], true, "{response}");
    assert_eq!(response["output"][4]["ok"], true, "{response}");
    assert_eq!(response["output"][1]["value"]["message"]["toAgentId"], "main");
    assert_eq!(response["output"][2]["value"]["exploreConsultation"], true);
    assert_eq!(response["output"][4]["value"]["message"]["toAgentId"], "");

    let native = MultiAgentStore::from_session_manager(&session, MultiAgentStoreOptions::default()).unwrap();
    let restored = native.get_agent(&"source-written".into()).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap()["exploreConsultation"], true);
    let source_messages = native.list_mailbox_messages().unwrap();
    let source_contact = source_messages
        .iter()
        .find(|message| message.from_agent_id == "source-written")
        .unwrap();
    assert_eq!(source_contact.to_agent_id, "main");
    let source_empty_contact = source_messages
        .iter()
        .find(|message| message.from_agent_id == "source-empty")
        .unwrap();
    assert_eq!(source_empty_contact.to_agent_id, "");
    assert_native_parent_contacts(&native, &mut control_db_source, &session);
}

fn assert_native_parent_contacts(
    native: &MultiAgentStore,
    control_db_source: &mut oracle::TsOracle,
    session: &Session,
) {
    let native_contact = native
        .contact_parent(
            &"native-written".into(),
            &ContactParentInput {
                body: "native attached request".into(),
                thread_id: None,
                file_refs: None,
            },
        )
        .unwrap();
    let ParentContactResult::Ok { message, .. } = native_contact else {
        panic!("expected attached contact to route to the main thread");
    };
    assert_eq!(message.to_agent_id, "main");
    let native_empty_contact = native
        .contact_parent(
            &"native-empty".into(),
            &ContactParentInput {
                body: "native empty-parent request".into(),
                thread_id: None,
                file_refs: None,
            },
        )
        .unwrap();
    let ParentContactResult::Ok { message, .. } = native_empty_contact else {
        panic!("expected an empty parent ID to remain an empty target");
    };
    assert_eq!(message.to_agent_id, "");
    let state = call(
        control_db_source,
        "readMultiAgentState",
        json!([session.db, session.path]),
    );
    let native_row = state["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "native-written")
        .unwrap();
    assert_eq!(native_row["exploreConsultation"], true);
    let native_message = state["mailboxMessages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["fromAgentId"] == "native-written")
        .unwrap();
    assert_eq!(native_message["toAgentId"], "main");
    let native_empty_message = state["mailboxMessages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["fromAgentId"] == "native-empty")
        .unwrap();
    assert_eq!(native_empty_message["toAgentId"], "");
}

#[test]
fn shallow_copy_nested_extras_roundtrip_through_frozen_control_db() {
    let temporary = tempfile::tempdir().unwrap();
    let session = Session {
        db: temporary.path().join("control.sqlite").display().to_string(),
        path: "/fixture/copy-extras".into(),
    };
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    call(&mut source, "readMultiAgentState", json!([session.db, session.path]));
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let source_agent = json!({
        "id": "source-written",
        "parentId": "main",
        "displayName": "Source",
        "agentType": "worker",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": now,
        "updatedAt": now,
        "cwd": "/repo",
        "transcript": {"sessionId":"routed-session", "host":"spoke-id"},
        "permission": {"policy":"read-only", "narrowed":true, "futurePermission":{"mode":"future"}},
        "model": {"providerId":"provider", "modelId":"model", "futureModel":["future"]},
        "slot": {"index":1, "pinned":true, "futureSlot":"future"},
        "currentActivity": {"phase":"thinking", "startedAt":now, "futureActivity":true},
        "lastActivity": {"description":"reading", "futureActivity":"future"},
        "error": {"message":"failure", "futureError":{"code":"E"}},
        "worktree": {"path":"/repo/worktree", "futureWorktree":"future"}
    });
    call(
        &mut source,
        "bootstrapMultiAgentAgent",
        json!([session.db, session.path, "source-written", source_agent]),
    );

    let store = MultiAgentStore::from_session_manager(&session, MultiAgentStoreOptions::default()).unwrap();
    let source_snapshot = store.get_agent(&"source-written".into()).unwrap();
    let native_source_value = pi_js_compat::js_json::to_value(&source_snapshot).unwrap();
    assert_eq!(
        native_source_value["transcript"],
        pi_js_compat::js_json::JsValue::from(json!({"sessionId":"routed-session", "host":"spoke-id"}))
    );
    assert_eq!(
        native_source_value["permission"]["futurePermission"]["mode"],
        pi_js_compat::js_json::JsValue::String("future".into())
    );
    assert_eq!(
        native_source_value["model"]["futureModel"][0],
        pi_js_compat::js_json::JsValue::String("future".into())
    );
    assert_eq!(
        native_source_value["currentActivity"]["futureActivity"],
        pi_js_compat::js_json::JsValue::Bool(true)
    );
    assert_eq!(
        native_source_value["worktree"]["futureWorktree"],
        pi_js_compat::js_json::JsValue::String("future".into())
    );

    let mut native_agent = source_snapshot;
    native_agent.id = "native-written".into();
    let native_value = pi_js_compat::js_json::to_value(&native_agent).unwrap();
    let native_wire = pi_js_compat::js_json::stringify_lossless(&native_value);
    pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent(
        &session.db,
        &session.path,
        &native_agent.id,
        &native_value,
    )
    .unwrap();

    let read_agent_data = |agent_id: &str, source: &mut oracle::TsOracle| {
        let response = source.request(&json!({
            "id": 2,
            "steps": [{
                "op": "fixtureSql",
                "args": [
                    session.db,
                    "SELECT data FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
                    [session.path, agent_id]
                ]
            }]
        }));
        assert_eq!(response["output"][0]["ok"], true, "{response}");
        response["output"][0]["value"][0]["data"].as_str().unwrap().to_owned()
    };
    assert_eq!(
        read_agent_data("source-written", &mut source),
        pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json::JsValue::from(source_agent))
    );
    assert_eq!(read_agent_data("native-written", &mut source), native_wire);
    let state = call(&mut source, "readMultiAgentState", json!([session.db, session.path]));
    let restored_source_row = state["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "native-written")
        .unwrap();
    assert_eq!(restored_source_row, &serde_json::to_value(&native_agent).unwrap());
}

#[test]
fn terminal_snapshot_suppression_prevents_owner_notifications() {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let agent:AgentSnapshot=serde_json::from_value(json!({"id":"child","parentId":"main","displayName":"child","agentType":"worker","lifecycle":"completed","revision":2,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true},"detached":true,"suppressTerminalNotification":true})).unwrap();
    store.publish_terminal_outbox_snapshot(&agent).unwrap();
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}

fn read_raw_mailbox_rows(db_path: &str, session_path: &str) -> Vec<(String, String)> {
    let connection = pi_coding_agent::core::sqlite::create_sqlite_database(db_path).unwrap();
    let mut statement = connection
        .prepare("SELECT message_id, data FROM multi_agent_mailbox_messages WHERE session_path=? ORDER BY rowid")
        .unwrap();
    statement
        .query_map([session_path], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

async fn create_child_mailbox_context(
    cwd: &str,
    control_db_path: String,
    child_session_manager: SharedSessionManager,
    parent_session_id: pi_js_compat::js_json::JsString,
) -> (
    ExtensionRunner,
    ExtensionContext,
    Arc<Mutex<String>>,
    pi_js_compat::js_json::JsString,
) {
    let sender_id = Arc::new(Mutex::new("child".to_owned()));
    let sender_id_for_context = Arc::clone(&sender_id);
    let db_path_for_context = control_db_path.clone();
    let parent_id_for_context = parent_session_id;
    let mut context_actions = extension_support::context_actions();
    context_actions.get_control_db_path = Some(Arc::new(move || Some(db_path_for_context.clone().into())));
    context_actions.get_multi_agent_agent_id = Some(Arc::new(move || {
        Some(sender_id_for_context.lock().unwrap().clone().into())
    }));
    context_actions.get_multi_agent_parent_session_id = Some(Arc::new(move || Some(parent_id_for_context.clone())));
    context_actions.get_multi_agent_requires_agent_id = Some(Arc::new(|| true));

    let sender_session_id = child_session_manager.lock().unwrap().get_session_id().clone();
    let mut runner = ExtensionRunner::new(
        Vec::new(),
        extension_support::runtime(),
        cwd,
        child_session_manager,
        extension_support::model_registry().await,
        None,
    );
    runner
        .bind_core(extension_support::actions(), context_actions, None)
        .unwrap();
    let context = runner.create_context();
    (runner, context, sender_id, sender_session_id)
}

fn mailbox_tool_text(result: &pi_agent_core::agent::types::AgentToolResult) -> String {
    match &result.content[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.to_utf8().unwrap(),
        pi_ai::types::TextOrImageContent::Image(_) => panic!("expected text content"),
    }
}

struct MainParentMailboxSessions {
    _temp: tempfile::TempDir,
    cwd: String,
    db_path: String,
    parent_session: SessionManager,
    parent_session_id: pi_js_compat::js_json::JsString,
    parent_session_path_text: String,
    child_session_manager: SharedSessionManager,
    child_session_id: pi_js_compat::js_json::JsString,
}

fn create_main_parent_mailbox_sessions() -> MainParentMailboxSessions {
    let temp = tempfile::tempdir().unwrap();
    let cwd_path = temp.path().join("repo");
    let sessions_path = temp.path().join("sessions");
    std::fs::create_dir_all(&cwd_path).unwrap();
    std::fs::create_dir_all(&sessions_path).unwrap();
    let cwd = cwd_path.display().to_string();
    let sessions = sessions_path.display().to_string();
    let cwd_js = pi_js_compat::js_json::JsString::from(cwd.clone());
    let sessions_js = pi_js_compat::js_json::JsString::from(sessions);
    let db_path = pi_coding_agent::core::session_control_db::get_control_db_path(
        pi_js_compat::node_fs::decode_node_path(temp.path().as_os_str()),
    )
    .to_utf8()
    .unwrap();
    let db_path_js = pi_js_compat::js_json::JsString::from(db_path.clone());

    let mut parent_session = SessionManager::create(&cwd_js, Some(&sessions_js), None).unwrap();
    parent_session
        .set_metadata_control_db_path(Some(&db_path_js), Default::default())
        .unwrap();
    parent_session.persist_for_recovery().unwrap();
    let parent_session_id = parent_session.get_session_id().clone();
    let parent_session_path = parent_session.get_session_file().unwrap().clone();
    let parent_session_path_text = parent_session_path.to_utf8().unwrap();

    let mut child_session = SessionManager::create(
        &cwd_js,
        Some(&sessions_js),
        Some(NewSessionOptions {
            parent_session: Some(parent_session_path),
            is_subagent: true,
            ..Default::default()
        }),
    )
    .unwrap();
    child_session
        .set_metadata_control_db_path(Some(&db_path_js), Default::default())
        .unwrap();
    child_session.persist_for_recovery().unwrap();
    let child_session_manager = Arc::new(Mutex::new(child_session));
    let child_session_id = child_session_manager.lock().unwrap().get_session_id().clone();

    MainParentMailboxSessions {
        _temp: temp,
        cwd,
        db_path,
        parent_session,
        parent_session_id,
        parent_session_path_text,
        child_session_manager,
        child_session_id,
    }
}

#[tokio::test]
async fn main_child_mailbox_persistence_and_parent_ipc_match_frozen_both_ways() {
    let sessions = create_main_parent_mailbox_sessions();
    let db_path = &sessions.db_path;
    let parent_session = &sessions.parent_session;
    let parent_session_id = sessions.parent_session_id.clone();
    let parent_session_path_text = &sessions.parent_session_path_text;
    let (runner, context, current_agent_id, child_session_id) = create_child_mailbox_context(
        &sessions.cwd,
        sessions.db_path.clone(),
        Arc::clone(&sessions.child_session_manager),
        sessions.parent_session_id.clone(),
    )
    .await;
    assert_eq!(child_session_id, sessions.child_session_id);
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut source = oracle::TsOracle::spawn(
        "main-parent-mailbox-oracle.mts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let source_send = source.request(&json!({
        "id":1,
        "op":"sourceSend",
        "db":db_path,
        "sessionPath":parent_session_path_text,
        "parentSessionId":parent_session_id.to_utf8().unwrap(),
        "senderSessionId":child_session_id.to_utf8().unwrap(),
        "now":now,
        "body":"frozen child to parent",
        "threadId":"frozen-thread"
    }));
    assert_eq!(source_send["ok"], true, "{source_send}");
    let source_send = &source_send["output"];
    assert_eq!(source_send["result"]["content"][0]["text"], "Sent message to main.");
    assert_eq!(source_send["result"]["details"]["message"]["toAgentId"], "main");
    assert_eq!(source_send["result"]["details"]["message"]["fromAgentId"], "child");

    let native_now = now.clone();
    let native_store = Arc::new(
        MultiAgentStore::from_session_manager(
            parent_session,
            MultiAgentStoreOptions {
                now: Some(Arc::new(move || Ok(native_now.clone().into()))),
            },
        )
        .unwrap(),
    );
    assert_frozen_child_mailbox(
        source_send,
        &native_store,
        db_path,
        parent_session_path_text,
        &parent_session_id,
        &child_session_id,
    );
    let native_send = send_and_assert_native_child(&native_store, &context);
    let native_message = &native_send.details.as_ref().unwrap()["message"];
    assert_native_child_mailbox(
        &mut source,
        db_path,
        parent_session_path_text,
        &parent_session_id,
        &child_session_id,
        &now,
        native_message,
    );
    let nested_source = source.request(&json!({
        "id":3,
        "op":"nestedSend",
        "db":db_path,
        "sessionPath":parent_session_path_text,
        "parentSessionId":parent_session_id.to_utf8().unwrap(),
        "senderSessionId":child_session_id.to_utf8().unwrap(),
        "now":now,
        "body":"nested to parent"
    }));
    assert_eq!(nested_source["ok"], true, "{nested_source}");
    *current_agent_id.lock().unwrap() = "nested".to_owned();
    let nested_native = send_agent_message(
        &native_store,
        &SendAgentMessageParams {
            message: "nested to parent".into(),
            to_agent_id: "main".into(),
            ..Default::default()
        },
        Some(&context),
        None,
    )
    .unwrap();
    assert_eq!(
        mailbox_tool_text(&nested_native),
        nested_source["output"]["result"]["content"][0]["text"]
    );
    assert_eq!(native_store.list_mailbox_messages().unwrap().len(), 2);
    assert_eq!(
        pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages(db_path)
            .unwrap()
            .len(),
        2
    );
    drop(runner);
}

fn send_and_assert_native_child(
    native_store: &Arc<MultiAgentStore>,
    context: &pi_coding_agent::core::extensions::ExtensionContext,
) -> pi_agent_core::agent::types::AgentToolResult {
    let params = SendAgentMessageParams {
        file_refs: None,
        message: "native child to parent".into(),
        thread_id: Some("native-thread".into()),
        to_agent_id: "main".into(),
        to_session_id: None,
        to_host: None,
    };
    let native_send = send_agent_message(native_store, &params, Some(context), None).unwrap();
    assert_eq!(mailbox_tool_text(&native_send), "Sent message to main.");
    let native_message = &native_send.details.as_ref().unwrap()["message"];
    assert_eq!(
        native_message["fromAgentId"].as_string().unwrap().to_utf8().unwrap(),
        "child"
    );
    assert_eq!(
        native_message["toAgentId"].as_string().unwrap().to_utf8().unwrap(),
        "main"
    );
    assert_eq!(
        native_message["status"].as_string().unwrap().to_utf8().unwrap(),
        "pending"
    );
    assert_eq!(
        native_message["body"].as_string().unwrap().to_utf8().unwrap(),
        "native child to parent"
    );

    native_send
}

fn assert_native_child_mailbox(
    source: &mut oracle::TsOracle,
    db_path: &str,
    parent_session_path_text: &str,
    parent_session_id: &pi_js_compat::js_json::JsString,
    child_session_id: &pi_js_compat::js_json::JsString,
    now: &str,
    native_message: &pi_js_compat::js_json::JsValue,
) {
    let source_read = source.request(&json!({
        "id":2,
        "op":"read",
        "db":db_path,
        "sessionPath":parent_session_path_text,
        "parentSessionId":parent_session_id.to_utf8().unwrap(),
        "senderSessionId":child_session_id.to_utf8().unwrap(),
        "now":now
    }));
    assert_eq!(source_read["ok"], true, "{source_read}");
    let source_read = &source_read["output"];
    assert_eq!(source_read["mailbox"].as_array().unwrap().len(), 2);
    assert_eq!(source_read["mailbox"][1]["fromAgentId"], "child");
    assert_eq!(source_read["mailbox"][1]["toAgentId"], "main");
    assert_eq!(source_read["mailbox"][1]["body"], "native child to parent");
    assert_eq!(source_read["runtimeMessages"].as_array().unwrap().len(), 2);
    assert_eq!(
        source_read["runtimeMessages"][1]["storeRef"]["messageId"],
        native_message["id"].as_string().unwrap().to_utf8().unwrap()
    );
    assert_eq!(source_read["runtimeMessages"][1]["sender"]["agentId"], "child");
    assert_eq!(
        source_read["runtimeMessages"][1]["sender"]["sessionId"],
        child_session_id.to_utf8().unwrap()
    );
    assert!(
        source_read["runtimeMessages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|message| message["recipient"]["agentId"].is_null()
                && message["recipient"]["sessionId"] == parent_session_id.to_utf8().unwrap())
    );
    let raw_rows = read_raw_mailbox_rows(db_path, parent_session_path_text);
    assert_eq!(raw_rows.len(), 2);
    assert_eq!(source_read["stored"][1]["data"].as_str().unwrap(), raw_rows[1].1);
}

fn assert_frozen_child_mailbox(
    source_send: &Value,
    native_store: &MultiAgentStore,
    db_path: &str,
    parent_session_path_text: &str,
    parent_session_id: &pi_js_compat::js_json::JsString,
    child_session_id: &pi_js_compat::js_json::JsString,
) {
    let source_message = &source_send["result"]["details"]["message"];
    let loaded_messages = native_store.list_mailbox_messages().unwrap();
    assert_eq!(loaded_messages.len(), 1);
    assert_eq!(
        loaded_messages[0].id.to_utf8().unwrap(),
        source_message["id"].as_str().unwrap()
    );
    assert_eq!(loaded_messages[0].from_agent_id.to_utf8().unwrap(), "child");
    assert_eq!(loaded_messages[0].to_agent_id.to_utf8().unwrap(), "main");
    assert_eq!(
        loaded_messages[0].body.as_ref().unwrap().to_utf8().unwrap(),
        "frozen child to parent"
    );
    let source_raw = source_send["stored"][0]["data"].as_str().unwrap();
    assert_eq!(
        read_raw_mailbox_rows(db_path, parent_session_path_text)[0].1,
        source_raw
    );

    let source_runtime = &source_send["runtimeMessages"];
    assert_eq!(source_runtime.as_array().unwrap().len(), 1);
    assert_eq!(source_runtime[0]["recipient"]["agentId"], Value::Null);
    assert_eq!(
        source_runtime[0]["recipient"]["sessionId"],
        parent_session_id.to_utf8().unwrap()
    );
    assert_eq!(source_runtime[0]["sender"]["agentId"], "child");
    assert_eq!(
        source_runtime[0]["sender"]["sessionId"],
        child_session_id.to_utf8().unwrap()
    );
    assert_eq!(source_runtime[0]["storeRef"]["messageId"], source_message["id"]);
    assert_eq!(
        source_runtime[0]["storeRef"]["sessionPath"].as_str().unwrap(),
        parent_session_path_text
    );
    let native_runtime = pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages(db_path).unwrap();
    assert_eq!(native_runtime.len(), 1);
    assert!(native_runtime[0].recipient.agent_id.is_none());
    assert_eq!(native_runtime[0].recipient.session_id, *parent_session_id);
    assert_eq!(
        native_runtime[0].sender.agent_id.as_ref().unwrap().to_utf8().unwrap(),
        "child"
    );
    assert_eq!(native_runtime[0].sender.session_id, *child_session_id);
    assert_eq!(native_runtime[0].store_ref.message_id, loaded_messages[0].id);
    assert_eq!(
        native_runtime[0].store_ref.session_path.to_utf8().unwrap(),
        parent_session_path_text
    );
}
