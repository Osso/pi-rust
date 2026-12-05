use std::time::Duration;

/// Keep the process-global watcher registry inside one Tokio test runtime at a time.
pub(crate) static REPLY_WATCHER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxMessage, RuntimeMailboxMessageKind, RuntimeMailboxMessageStatus,
    RuntimeMailboxStoreRef, SupervisorReplyRoute, list_runtime_mailbox_listeners, list_runtime_mailbox_messages,
};
use pi_coding_agent::core::supervisor_mail::supervisor_route_key;
use pi_coding_agent::supervisor::mail::deliver_supervisor_mail;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use tempfile::TempDir;

fn database(directory: &TempDir, name: &str) -> String {
    directory.path().join(name).to_str().unwrap().to_owned()
}

fn route_key_text(route: &SupervisorReplyRoute) -> String {
    supervisor_route_key(route)
        .to_utf8()
        .expect("test route keys are valid UTF-8")
}

#[tokio::test]
async fn remote_session_name_lookup_filters_and_cleans_temporary_route() {
    let _watcher_guard = crate::supervisor_mail::REPLY_WATCHER_TEST_LOCK.lock().await;
    let temporary = tempfile::tempdir().unwrap();
    let path = database(&temporary, "remote-session-names.sqlite");
    let control_db_path = JsString::from(path.clone());
    let target_host = JsString::from("names-peer");
    let session_ids = vec![JsString::from("session-a"), JsString::from("session-b")];
    let task_path = control_db_path.clone();
    let task_host = target_host.clone();
    let task_ids = session_ids.clone();
    let task = tokio::spawn(async move {
        pi_coding_agent::supervisor::inspect_session::lookup_remote_session_names(
            &task_path, &task_host, &task_ids, None,
        )
        .await
        .unwrap()
    });

    let request = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(message) = list_runtime_mailbox_messages(&control_db_path)
                .unwrap()
                .into_iter()
                .find(|message| message.store_ref.message_id.starts_with("supervisor_inspect_names:"))
            {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("remote name request should be queued");
    let request_body = js_json::parse_lossless(&request.body).unwrap();
    let route: SupervisorReplyRoute = js_json::from_value(request_body.get("replyTo").unwrap()).unwrap();
    assert_eq!(
        request_body.get("sessionIds").unwrap(),
        &JsValue::Array(session_ids.iter().cloned().map(JsValue::String).collect())
    );

    let mut session_names = JsObject::new();
    session_names.insert("session-a".into(), JsValue::String(" Alpha ".into()));
    session_names.insert("session-b".into(), JsValue::String("  ".into()));
    session_names.insert(
        "unrequested".into(),
        JsValue::String("Must not escape the filter".into()),
    );
    let mut response = JsObject::new();
    response.insert("kind".into(), JsValue::String("inspection".into()));
    response.insert("text".into(), JsValue::String(JsString::default()));
    response.insert("sessionNames".into(), JsValue::Object(session_names));
    let mut reply = JsObject::new();
    reply.insert("type".into(), JsValue::String("supervisor_response".into()));
    reply.insert("requestId".into(), JsValue::String(route.request_id.clone()));
    reply.insert("requestKind".into(), JsValue::String("supervisor_advisory".into()));
    reply.insert("response".into(), JsValue::Object(response));
    let reply_message = RuntimeMailboxMessage {
        id: -1,
        recipient: RuntimeMailboxAddress {
            session_id: route.session_id.clone(),
            agent_id: route.agent_id.clone(),
        },
        sender: RuntimeMailboxAddress {
            session_id: "pi-session-name-lookup".into(),
            agent_id: None,
        },
        sender_host: Some(target_host.clone()),
        kind: RuntimeMailboxMessageKind::System,
        body: js_json::stringify_lossless(&JsValue::Object(reply)).into(),
        thread_id: None,
        file_refs: None,
        target_checkpoint: None,
        from_user: None,
        store_ref: RuntimeMailboxStoreRef {
            message_id: format!("supervisor_inspect_names_reply:{}:inspection", route_key_text(&route)).into(),
            session_path: "supervisor-mail".into(),
        },
        status: RuntimeMailboxMessageStatus::Pending,
        created_at: "2026-11-26T00:00:00.000Z".to_owned().into(),
        updated_at: "2026-11-26T00:00:00.000Z".to_owned().into(),
        claimed_at: None,
        error: None,
    };
    assert!(deliver_supervisor_mail(&reply_message).unwrap());
    let names = task.await.unwrap();
    assert_eq!(names.get("session-a"), Some(&JsValue::String(" Alpha ".into())));
    assert_eq!(names.get("session-b"), None);
    assert_eq!(names.get("unrequested"), None);
    assert!(
        list_runtime_mailbox_listeners(&control_db_path)
            .unwrap()
            .iter()
            .all(|listener| listener.session_id != route.session_id || listener.agent_id != route.agent_id)
    );
}
