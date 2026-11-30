use pi_js_compat::js_json::JsValueParts;
use std::time::Duration;

/// Keep the process-global watcher registry inside one Tokio test runtime at a time.
pub(crate) static REPLY_WATCHER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

use crate::shared_oracle as oracle;
use pi_coding_agent::core::host_relay_store::next_relay_mailbox;
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxMessage, RuntimeMailboxMessageKind, RuntimeMailboxMessageStatus,
    RuntimeMailboxStoreRef, SupervisorReplyRoute, SupervisorRequestKind, SupervisorRequestStatus,
    claim_next_supervisor_request, list_runtime_mailbox_listeners, list_runtime_mailbox_messages,
    list_runtime_mailbox_messages_for_session, read_runtime_mailbox_message_for_delivery, read_supervisor_request,
    register_runtime_mailbox_listener,
};
use pi_coding_agent::core::supervisor_mail::supervisor_route_key;
use pi_coding_agent::supervisor::interrupt::send_supervisor_interrupt;
use pi_coding_agent::supervisor::mail::{
    self as native_mail, SupervisorAddress, SupervisorRequestInput, cancel_submitted_supervisor_request,
    deliver_supervisor_mail, mark_supervisor_question_answered_locally, send_session_inspection_request,
    send_session_names_request, send_supervisor_reply, submit_supervisor_request, watch_supervisor_replies,
};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use tempfile::TempDir;

fn database(directory: &TempDir, name: &str) -> String {
    directory.path().join(name).to_str().unwrap().to_owned()
}

fn remote_host() -> JsString {
    pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str()) + "-peer"
}

fn route(session_id: &str, request_id: &str, host: Option<&str>) -> SupervisorReplyRoute {
    SupervisorReplyRoute {
        session_id: session_id.into(),
        agent_id: None,
        request_id: request_id.into(),
        host: host.map(Into::into),
    }
}

fn route_key_text(route: &SupervisorReplyRoute) -> String {
    supervisor_route_key(route)
        .to_utf8()
        .expect("test route keys are valid UTF-8")
}

fn request(route: SupervisorReplyRoute) -> SupervisorRequestInput {
    SupervisorRequestInput {
        deadline_at: "2099-01-01T00:00:00.000Z".to_owned(),
        kind: SupervisorRequestKind::Question,
        payload: json!({"questions":[{"question":"Which runner?"}]})
            .as_object()
            .unwrap()
            .clone(),
        project_id: "project".into(),
        reply_to: route,
    }
}

fn advisory_reply(answer: &str) -> JsObject {
    let mut response = JsObject::new();
    response.insert("answer".into(), JsValue::String(answer.into()));
    response.insert("kind".into(), JsValue::String("advisory".into()));
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), JsValue::String("supervisor_advisory".into()));
    reply.insert("response".into(), JsValue::Object(response));
    reply
}

fn question_reply() -> JsObject {
    let mut answer = JsObject::new();
    answer.insert("answer".into(), JsValue::String("vitest".into()));
    answer.insert("reason".into(), JsValue::String("The repo uses it.".into()));
    let mut answers = JsObject::new();
    answers.insert("Which runner?".into(), JsValue::Object(answer));
    let mut response = JsObject::new();
    response.insert("kind".into(), JsValue::String("answer".into()));
    response.insert("answers".into(), JsValue::Object(answers));
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), JsValue::String("question".into()));
    reply.insert("response".into(), JsValue::Object(response));
    reply
}

fn oracle_call(ts: &mut oracle::TsOracle, op: &str, function: &str, path: &str, args: JsValue) -> JsValue {
    let response = ts.request(&json!({
        "op": op,
        "fn": function,
        "path": path,
        "args": js_json::stringify_lossless(&args)
    }));
    assert_eq!(response["ok"], json!(true), "{response:?}");
    js_json::parse_lossless(response["wire"].as_string().unwrap()).unwrap()
}

fn oracle_watch(
    ts: &mut oracle::TsOracle,
    op: &str,
    path: &str,
    route: &SupervisorReplyRoute,
    waiter_id: &str,
) -> JsValue {
    let response = ts.request(&json!({
        "op": op,
        "path": path,
        "route": js_json::to_value(route).unwrap(),
        "waiterId": waiter_id
    }));
    assert_eq!(response["ok"], json!(true), "{response:?}");
    js_json::parse_lossless(response["wire"].as_string().unwrap()).unwrap()
}

fn source_message_body(ts: &mut oracle::TsOracle, path: &str, message_id: &JsString) -> JsString {
    let messages = oracle_call(ts, "db", "listRuntimeMailboxMessages", path, json!([path]));
    messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message
                .get("storeRef")
                .and_then(JsValue::as_object)
                .and_then(|reference| reference.get("messageId"))
                .and_then(JsValue::as_string)
                == Some(message_id)
        })
        .and_then(|message| message.get("body"))
        .and_then(JsValue::as_string)
        .cloned()
        .expect("source mailbox message exists")
}

fn normalize_interrupt_payload(payload: &str, target_session_id: &JsString) -> JsValue {
    let JsValueParts::Object(mut message) = js_json::parse_lossless(payload).unwrap().into_parts() else {
        panic!("stored interrupt payload is an object");
    };
    let stable_id = JsString::from("supervisor_interrupt:") + target_session_id + ":fixed";
    message.insert("id".into(), JsValue::String(stable_id.clone()));
    message.shift_remove("createdAt");
    message.shift_remove("updatedAt");
    if let Some(JsValueParts::Object(mut store_ref)) = message.get("storeRef").cloned().map(JsValue::into_parts) {
        store_ref.insert("messageId".into(), JsValue::String(stable_id));
        message.insert("storeRef".into(), JsValue::Object(store_ref));
    }
    JsValue::Object(message)
}

fn assert_interrupt_id(message: &JsValue, target_session_id: &JsString) {
    let message_id = message
        .get("storeRef")
        .and_then(JsValue::as_object)
        .and_then(|store_ref| store_ref.get("messageId"))
        .and_then(JsValue::as_string)
        .expect("interrupt has a stored message ID");
    let prefix = JsString::from("supervisor_interrupt:") + target_session_id + ":";
    assert!(
        message_id.starts_with(&prefix),
        "unexpected interrupt ID: {message_id:?}"
    );
}

fn native_message_body(path: &str, message_id: &JsString) -> JsString {
    list_runtime_mailbox_messages_for_session(path, "supervisor-mail")
        .unwrap()
        .into_iter()
        .find(|message| &message.store_ref.message_id == message_id)
        .expect("native mailbox message exists")
        .body
}

fn inbound_message(mut message: RuntimeMailboxMessage, host: &str) -> RuntimeMailboxMessage {
    message.sender_host = Some(host.into());
    message
}

#[test]
fn remote_mail_producer_bodies_match_frozen_source() {
    let temporary = tempfile::tempdir().unwrap();
    let source_path = database(&temporary, "source.sqlite");
    let native_path = database(&temporary, "native.sqlite");
    let reply_route = route("asker", "question-42", Some("asker-host"));
    let route = route("asker", "question-42", None);
    let request = request(route.clone());
    let supervisor = SupervisorAddress {
        session_id: "supervisor".into(),
        host: Some(remote_host()),
    };
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let request_value = js_json::to_value(&request).unwrap();
    let supervisor_value = js_json::to_value(&supervisor).unwrap();
    oracle_call(
        &mut source,
        "mail",
        "submitSupervisorRequest",
        &source_path,
        json!([source_path, supervisor_value.clone(), request_value]),
    );
    submit_supervisor_request(&native_path.as_str().into(), &supervisor, &request).unwrap();
    let request_id = JsString::from(format!("supervisor_request:{}", route_key_text(&route)));
    assert_eq!(
        source_message_body(&mut source, &source_path, &request_id),
        native_message_body(&native_path, &request_id)
    );
    let cancel_reason = JsString::from("request withdrawn");
    let local_answers = JsObject::from([("Which runner?".into(), JsValue::String("vitest".into()))]);
    oracle_call(
        &mut source,
        "mail",
        "cancelSubmittedSupervisorRequest",
        &source_path,
        json!([
            source_path,
            supervisor_value,
            js_json::to_value(&route).unwrap(),
            cancel_reason,
            JsValue::Object(local_answers.clone())
        ]),
    );
    cancel_submitted_supervisor_request(
        &native_path.as_str().into(),
        &supervisor,
        &route,
        &"request withdrawn".into(),
        Some(&local_answers),
    )
    .unwrap();
    let cancel_id = JsString::from(format!("supervisor_cancel:{}", route_key_text(&route)));
    assert_eq!(
        source_message_body(&mut source, &source_path, &cancel_id),
        native_message_body(&native_path, &cancel_id)
    );

    let reply = question_reply();
    oracle_call(
        &mut source,
        "mail",
        "sendSupervisorReply",
        &source_path,
        json!([
            source_path,
            "supervisor",
            js_json::to_value(&reply_route).unwrap(),
            JsValue::Object(reply.clone())
        ]),
    );
    send_supervisor_reply(
        &native_path.as_str().into(),
        &supervisor.session_id,
        &reply_route,
        &reply,
    )
    .unwrap();
    let reply_id = JsString::from(format!("supervisor_response:{}:answer", route_key_text(&route)));
    assert_eq!(
        source_message_body(&mut source, &source_path, &reply_id),
        native_message_body(&native_path, &reply_id)
    );
}

#[test]
fn supervisor_interrupt_persistence_matches_frozen_source_bidirectionally() {
    let temporary = tempfile::tempdir().unwrap();
    let source_path = database(&temporary, "source-interrupt.sqlite");
    let native_path = database(&temporary, "native-interrupt.sqlite");
    let host = remote_host();
    let supervisor_session_id = JsString::from("supervisor-session");
    let target_session_id = JsString::from("worker-session");
    let reason = JsString::from("  skip the stuck build  ");
    let target = SupervisorAddress {
        session_id: target_session_id.clone(),
        host: Some(host.clone()),
    };
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");

    oracle_call(
        &mut source,
        "interrupt",
        "sendSupervisorInterrupt",
        &source_path,
        json!([
            source_path,
            supervisor_session_id,
            {"sessionId": target_session_id, "host": host}
            , reason
        ]),
    );
    let source_messages = list_runtime_mailbox_messages(&source_path).unwrap();
    assert_eq!(source_messages.len(), 1);
    let source_message = &source_messages[0];
    assert_eq!(
        source_message.body,
        "Supervisor interrupt: skip the stuck build\nIf a tool call or turn was running, the Supervisor stopped it. Continue your work with this in mind."
    );
    assert_eq!(source_message.sender.session_id, "supervisor-session");
    assert_eq!(source_message.recipient.session_id, "worker-session");
    assert_interrupt_id(&js_json::to_value(source_message).unwrap(), &target_session_id);
    let source_payload = read_runtime_mailbox_message_for_delivery(&source_path, source_message.id)
        .unwrap()
        .expect("source interrupt row exists");
    assert!(!source_payload.payload_valid);
    let source_payload_data = source_payload.payload_data.expect("source payload bytes");

    send_supervisor_interrupt(&JsString::from(&native_path), &supervisor_session_id, &target, &reason).unwrap();
    let native_messages = list_runtime_mailbox_messages(&native_path).unwrap();
    assert_eq!(native_messages.len(), 1);
    let native_message = &native_messages[0];
    assert_eq!(native_message.body, source_message.body);
    assert_eq!(native_message.sender, source_message.sender);
    assert_eq!(native_message.recipient, source_message.recipient);
    assert_eq!(native_message.kind, source_message.kind);
    assert_eq!(
        native_message.store_ref.session_path,
        source_message.store_ref.session_path
    );
    assert_interrupt_id(&js_json::to_value(native_message).unwrap(), &target_session_id);
    let native_payload = read_runtime_mailbox_message_for_delivery(&native_path, native_message.id)
        .unwrap()
        .expect("native interrupt row exists");
    assert!(!native_payload.payload_valid);
    let native_payload_data = native_payload.payload_data.expect("native payload bytes");
    assert_eq!(
        js_json::stringify_lossless(&normalize_interrupt_payload(&source_payload_data, &target_session_id)),
        js_json::stringify_lossless(&normalize_interrupt_payload(&native_payload_data, &target_session_id))
    );

    let source_relay = oracle_call(
        &mut source,
        "store",
        "nextRelayMailbox",
        &source_path,
        json!([source_path, host]),
    );
    let native_relay = next_relay_mailbox(&JsString::from(&native_path), &host, None)
        .unwrap()
        .expect("native remote interrupt is queued for relay");
    assert_eq!(
        source_relay.get("sessionPath").and_then(JsValue::as_string),
        Some(&JsString::from("supervisor-mail"))
    );
    assert_eq!(native_relay.session_path, "supervisor-mail");
    assert!(
        source_relay
            .get("messageId")
            .and_then(JsValue::as_string)
            .is_some_and(|message_id| message_id.starts_with(JsString::from("supervisor_interrupt:worker-session:")))
    );
    assert!(
        native_relay
            .message_id
            .starts_with("supervisor_interrupt:worker-session:")
    );
}

#[test]
fn inspection_mail_and_answer_bodies_match_frozen_source() {
    let temporary = tempfile::tempdir().unwrap();
    let source_path = database(&temporary, "source-inspection.sqlite");
    let native_path = database(&temporary, "native-inspection.sqlite");
    let route = route("asker", "inspection-7", None);
    let target_session = JsString::from("local-session");
    let target_host = JsString::from("remote-host");
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    oracle_call(
        &mut source,
        "mail",
        "sendSessionInspectionRequest",
        &source_path,
        json!([
            source_path.clone(),
            {"sessionId":target_session.clone(),"host":target_host.clone()},
            js_json::to_value(&route).unwrap()
        ]),
    );
    send_session_inspection_request(&native_path.as_str().into(), &target_session, &target_host, &route).unwrap();
    let inspection_id = JsString::from(format!("supervisor_inspect:{}", route_key_text(&route)));
    assert_eq!(
        source_message_body(&mut source, &source_path, &inspection_id),
        native_message_body(&native_path, &inspection_id)
    );
    assert!(native_mail::is_session_inspection_request(&inspection_id));
    assert_eq!(
        oracle_call(
            &mut source,
            "mail",
            "isSessionInspectionRequest",
            &source_path,
            json!([inspection_id.clone()]),
        ),
        json!(true)
    );

    let mut inspect_request = JsObject::new();
    inspect_request.insert("type".into(), JsValue::String("supervisor_inspect".into()));
    inspect_request.insert("replyTo".into(), js_json::to_value(&route).unwrap());
    let request_body = js_json::stringify_lossless(&JsValue::Object(inspect_request));
    let data = json!({"recipientSessionId":"local-session","body":request_body.clone()});
    oracle_call(
        &mut source,
        "mailAnswerInspection",
        "",
        &source_path,
        json!([
            source_path.clone(),
            "relay-peer",
            data.clone(),
            "Fixture session description."
        ]),
    );
    native_mail::answer_session_inspection_request(
        &native_path.as_str().into(),
        &"relay-peer".into(),
        data.as_object().unwrap(),
        |session_id| {
            assert_eq!(session_id, &target_session);
            "Fixture session description.".into()
        },
        |session_ids| {
            assert!(session_ids.is_empty());
            Ok(JsObject::new())
        },
    )
    .unwrap();
    let answer_id = JsString::from(format!("supervisor_response:{}:inspection", route_key_text(&route)));
    assert_eq!(
        source_message_body(&mut source, &source_path, &answer_id),
        native_message_body(&native_path, &answer_id)
    );
}

#[test]
fn session_name_inspection_mail_matches_frozen_source() {
    let temporary = tempfile::tempdir().unwrap();
    let source_path = database(&temporary, "source-session-names.sqlite");
    let native_path = database(&temporary, "native-session-names.sqlite");
    let route = SupervisorReplyRoute {
        session_id: "pi-questions-test".into(),
        agent_id: Some("name-lookup".into()),
        request_id: "names-request-9".into(),
        host: None,
    };
    let target_host = JsString::from("remote-host");
    let session_ids = vec![JsString::from("session-a"), JsString::from("session-b")];
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    oracle_call(
        &mut source,
        "mail",
        "sendSessionNamesRequest",
        &source_path,
        json!([
            source_path.clone(),
            {"host":target_host.clone()},
            session_ids.clone(),
            js_json::to_value(&route).unwrap()
        ]),
    );
    assert!(
        send_session_names_request(&native_path.as_str().into(), &target_host, &session_ids, &route)
            .unwrap()
            .is_some()
    );
    let request_id = JsString::from(format!("supervisor_inspect_names:{}", route_key_text(&route)));
    assert_eq!(
        source_message_body(&mut source, &source_path, &request_id),
        native_message_body(&native_path, &request_id)
    );
    assert!(native_mail::is_session_inspection_request(&request_id));

    let mut inspect_request = JsObject::new();
    inspect_request.insert("type".into(), JsValue::String("supervisor_inspect_names".into()));
    inspect_request.insert("replyTo".into(), js_json::to_value(&route).unwrap());
    inspect_request.insert(
        "sessionIds".into(),
        JsValue::Array(session_ids.iter().cloned().map(JsValue::String).collect()),
    );
    let request_body = js_json::stringify_lossless(&JsValue::Object(inspect_request));
    let data = json!({"recipientSessionId":"name-lookup-names-request-9","body":request_body});
    let source_names = json!({"session-a":"Alpha","session-b":"Beta"});
    oracle_call(
        &mut source,
        "mailAnswerInspection",
        "",
        &source_path,
        json!([
            source_path.clone(),
            "relay-peer",
            data.clone(),
            "",
            source_names.clone()
        ]),
    );
    let names = JsObject::from([
        ("session-a".into(), JsValue::String("Alpha".into())),
        ("session-b".into(), JsValue::String("Beta".into())),
    ]);
    native_mail::answer_session_inspection_request(
        &native_path.as_str().into(),
        &"relay-peer".into(),
        data.as_object().unwrap(),
        |_| panic!("name-only inspection must not read a transcript"),
        |requested| {
            assert_eq!(requested, session_ids.as_slice());
            Ok(names.clone())
        },
    )
    .unwrap();
    let answer_id = JsString::from(format!(
        "supervisor_inspect_names_reply:{}:inspection",
        route_key_text(&route)
    ));
    assert_eq!(
        source_message_body(&mut source, &source_path, &answer_id),
        native_message_body(&native_path, &answer_id)
    );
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

#[test]
fn local_submit_and_cancellation_match_frozen_storage() {
    let temporary = tempfile::tempdir().unwrap();
    let source_path = database(&temporary, "source-local.sqlite");
    let native_path = database(&temporary, "native-local.sqlite");
    let route = route("asker", "question-local", None);
    let request = request(route.clone());
    let supervisor = SupervisorAddress {
        session_id: "supervisor".into(),
        host: None,
    };
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    oracle_call(
        &mut source,
        "mail",
        "submitSupervisorRequest",
        &source_path,
        json!([
            source_path,
            js_json::to_value(&supervisor).unwrap(),
            js_json::to_value(&request).unwrap()
        ]),
    );
    submit_supervisor_request(&native_path.as_str().into(), &supervisor, &request).unwrap();
    let source_request = read_supervisor_request(&source_path, 1).unwrap().unwrap();
    let native_request = read_supervisor_request(&native_path, 1).unwrap().unwrap();
    assert_eq!(source_request.kind, native_request.kind);
    assert_eq!(source_request.payload, native_request.payload);
    assert_eq!(source_request.reply_to, native_request.reply_to);

    let local_answers = JsObject::from([("Which runner?".into(), JsValue::String("vitest".into()))]);
    oracle_call(
        &mut source,
        "mail",
        "cancelSubmittedSupervisorRequest",
        &source_path,
        json!([
            source_path,
            js_json::to_value(&supervisor).unwrap(),
            js_json::to_value(&route).unwrap(),
            "cancelled locally",
            JsValue::Object(local_answers.clone())
        ]),
    );
    cancel_submitted_supervisor_request(
        &native_path.as_str().into(),
        &supervisor,
        &route,
        &"cancelled locally".into(),
        Some(&local_answers),
    )
    .unwrap();
    let source_request = read_supervisor_request(&source_path, 1).unwrap().unwrap();
    let native_request = read_supervisor_request(&native_path, 1).unwrap().unwrap();
    assert_eq!(source_request.status, native_request.status);
    assert_eq!(source_request.response, native_request.response);
}

#[test]
fn request_ingestion_persists_routes_created_by_source_and_native_mail() {
    let temporary = tempfile::tempdir().unwrap();
    let source_outbox = database(&temporary, "source-outbox.sqlite");
    let native_outbox = database(&temporary, "native-outbox.sqlite");
    let rust_target = database(&temporary, "rust-target.sqlite");
    let source_target = database(&temporary, "source-target.sqlite");
    let expected_route = route("asker", "question-source", Some("asker-host"));
    let route = route("asker", "question-source", None);
    let expected_route_value = js_json::to_value(&expected_route).unwrap();
    let request = request(route.clone());
    let supervisor = SupervisorAddress {
        session_id: "supervisor".into(),
        host: Some(remote_host()),
    };
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");

    oracle_call(
        &mut source,
        "mail",
        "submitSupervisorRequest",
        &source_outbox,
        json!([
            source_outbox,
            js_json::to_value(&supervisor).unwrap(),
            js_json::to_value(&request).unwrap()
        ]),
    );
    let source_message = list_runtime_mailbox_messages_for_session(&source_outbox, "supervisor-mail")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(
        native_mail::ingest_supervisor_request_mail(
            &rust_target.as_str().into(),
            &inbound_message(source_message, "asker-host")
        )
        .unwrap()
    );
    let native_claim = claim_next_supervisor_request(&rust_target, &"native-claim".into())
        .unwrap()
        .unwrap();
    assert_eq!(native_claim.kind, SupervisorRequestKind::Question);
    assert_eq!(native_claim.reply_to, Some(expected_route_value.clone()));

    submit_supervisor_request(&native_outbox.as_str().into(), &supervisor, &request).unwrap();
    let native_message = list_runtime_mailbox_messages_for_session(&native_outbox, "supervisor-mail")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let native_message = inbound_message(native_message, "asker-host");
    assert_eq!(
        oracle_call(
            &mut source,
            "mail",
            "ingestSupervisorRequestMail",
            &source_target,
            json!([source_target, js_json::to_value(&native_message).unwrap()]),
        ),
        json!(true)
    );
    let source_claim = claim_next_supervisor_request(&source_target, &"source-claim".into())
        .unwrap()
        .unwrap();
    assert_eq!(source_claim.kind, SupervisorRequestKind::Question);
    assert_eq!(source_claim.reply_to, Some(expected_route_value));
    let source_read = oracle_call(
        &mut source,
        "db",
        "readSupervisorRequest",
        &source_target,
        json!([source_target, source_claim.id]),
    );
    assert_eq!(source_read["replyTo"]["host"], json!("asker-host"));

    assert_source_mail_cancellation(
        &mut source,
        &source_outbox,
        &rust_target,
        &supervisor,
        &route,
        native_claim.id,
    );
    assert_native_mail_cancellation(
        &mut source,
        &native_outbox,
        &source_target,
        &supervisor,
        &route,
        source_claim.id,
    );
}

fn assert_native_mail_cancellation(
    source: &mut oracle::TsOracle,
    native_outbox: &str,
    source_target: &str,
    supervisor: &SupervisorAddress,
    route: &SupervisorReplyRoute,
    request_id: i64,
) {
    let native_cancel_reason = JsString::from("native canceled the source request");
    let native_local_answers = js_json::from_value(&json!({"Which runner?":"native-answer"})).unwrap();
    cancel_submitted_supervisor_request(
        &native_outbox.into(),
        supervisor,
        route,
        &native_cancel_reason,
        Some(&native_local_answers),
    )
    .unwrap();
    let native_cancel = supervisor_cancel_message(native_outbox);
    assert_eq!(
        oracle_call(
            source,
            "mail",
            "ingestSupervisorRequestMail",
            source_target,
            json!([
                source_target,
                js_json::to_value(&inbound_message(native_cancel, "asker-host")).unwrap()
            ]),
        ),
        json!(true)
    );
    let source_row = oracle_call(
        source,
        "db",
        "readSupervisorRequest",
        source_target,
        json!([source_target, request_id]),
    );
    assert_eq!(source_row["status"], json!("cancelled"));
    assert_eq!(
        source_row["response"],
        json!({
            "kind":"answer",
            "answers":{"Which runner?":{"answer":"native-answer","reason":""}},
            "answeredBy":"local"
        })
    );
}

fn assert_source_mail_cancellation(
    source: &mut oracle::TsOracle,
    source_outbox: &str,
    rust_target: &str,
    supervisor: &SupervisorAddress,
    route: &SupervisorReplyRoute,
    request_id: i64,
) {
    let source_cancel_reason = JsString::from("source canceled the native request");
    let local_answers = JsObject::from([("Which runner?".into(), JsValue::String("source-answer".into()))]);
    oracle_call(
        source,
        "mail",
        "cancelSubmittedSupervisorRequest",
        source_outbox,
        json!([
            source_outbox,
            js_json::to_value(supervisor).unwrap(),
            js_json::to_value(route).unwrap(),
            source_cancel_reason,
            JsValue::Object(local_answers.clone())
        ]),
    );
    let source_cancel = supervisor_cancel_message(source_outbox);
    assert!(
        native_mail::ingest_supervisor_request_mail(&rust_target.into(), &inbound_message(source_cancel, "asker-host"))
            .unwrap()
    );
    let rust_row = read_supervisor_request(rust_target, request_id).unwrap().unwrap();
    assert_eq!(rust_row.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(
        rust_row.response,
        Some(json!({
            "kind":"answer",
            "answers":{"Which runner?":{"answer":"source-answer","reason":""}},
            "answeredBy":"local"
        }))
    );
}

fn supervisor_cancel_message(path: &str) -> RuntimeMailboxMessage {
    list_runtime_mailbox_messages_for_session(path, "supervisor-mail")
        .unwrap()
        .into_iter()
        .find(|message| message.store_ref.message_id.starts_with("supervisor_cancel:"))
        .expect("remote Supervisor cancellation message")
}

fn mailbox_message(message_id: &str, body: &str) -> RuntimeMailboxMessage {
    RuntimeMailboxMessage {
        id: 1,
        recipient: RuntimeMailboxAddress {
            session_id: "asker".into(),
            agent_id: None,
        },
        sender: RuntimeMailboxAddress {
            session_id: "supervisor".into(),
            agent_id: None,
        },
        sender_host: None,
        kind: RuntimeMailboxMessageKind::Reply,
        body: body.into(),
        thread_id: None,
        file_refs: None,
        target_checkpoint: None,
        from_user: None,
        store_ref: RuntimeMailboxStoreRef {
            session_path: "supervisor-mail".into(),
            message_id: message_id.into(),
        },
        status: RuntimeMailboxMessageStatus::Pending,
        created_at: "2026-01-01T00:00:00.000Z".into(),
        updated_at: "2026-01-01T00:00:00.000Z".into(),
        claimed_at: None,
        error: None,
    }
}

#[test]
fn unclaimed_question_reply_retention_matches_frozen_mail() {
    let temporary = tempfile::tempdir().unwrap();
    let path = database(&temporary, "control.sqlite");
    let route = route("asker", "question-stale", None);
    let route_key = route_key_text(&route);
    let answer = mailbox_message(
        &format!("supervisor_response:{route_key}:answer"),
        r#"{"type":"supervisor_response","requestId":"question-stale","requestKind":"question","response":{"kind":"answer","answers":{}}}"#,
    );
    let escalation = mailbox_message(
        &format!("supervisor_response:{route_key}:escalate"),
        r#"{"type":"supervisor_response","requestId":"question-stale","requestKind":"question","response":{"kind":"escalate","reason":"Need user input."}}"#,
    );
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    for (message, expected) in [(&answer, false), (&escalation, false)] {
        assert_eq!(deliver_supervisor_mail(message).unwrap(), expected);
        assert_eq!(
            oracle_call(
                &mut source,
                "mail",
                "deliverSupervisorMail",
                &path,
                json!([js_json::to_value(message).unwrap()]),
            ),
            json!(expected)
        );
    }
    mark_supervisor_question_answered_locally(&route);
    oracle_call(
        &mut source,
        "mail",
        "markSupervisorQuestionAnsweredLocally",
        &path,
        json!([js_json::to_value(&route).unwrap()]),
    );
    assert!(deliver_supervisor_mail(&escalation).unwrap());
    assert_eq!(
        oracle_call(
            &mut source,
            "mail",
            "deliverSupervisorMail",
            &path,
            json!([js_json::to_value(&escalation).unwrap()]),
        ),
        json!(true)
    );
}

#[tokio::test]
async fn not_running_notice_becomes_the_same_error_reply_in_both_runtimes() {
    let _watcher_test_guard = REPLY_WATCHER_TEST_LOCK.lock().await;
    let temporary = tempfile::tempdir().unwrap();
    let native_path = database(&temporary, "native-not-running.sqlite");
    let route = route("asker", "not-running-7", None);
    let recipient = RuntimeMailboxAddress {
        session_id: route.session_id.clone(),
        agent_id: route.agent_id.clone(),
    };
    register_runtime_mailbox_listener(&native_path, &recipient, std::process::id(), None, Default::default()).unwrap();
    let mut watcher = watch_supervisor_replies(&native_path.as_str().into(), &route).unwrap();
    let message_id = format!("supervisor_request:{}-not-running", route_key_text(&route));
    let message = mailbox_message(&message_id, "Not delivered yet");
    assert!(deliver_supervisor_mail(&message).unwrap());
    let native_reply = watcher.recv().await.expect("native not-running notice delivered");
    let expected = json!({
        "type":"supervisor_response",
        "requestId":"not-running-7",
        "requestKind":"supervisor_advisory",
        "response":{"kind":"error","reason":"The Supervisor session is not running: Not delivered yet"},
        "notRunning":true
    });
    assert_eq!(JsValue::Object(native_reply), expected);
    drop(watcher);

    let source_path = database(&temporary, "source-not-running.sqlite");
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    assert_eq!(
        oracle_watch(
            &mut source,
            "mailWatchStart",
            &source_path,
            &route,
            "not-running-watcher"
        ),
        json!(true)
    );
    assert_eq!(
        oracle_call(
            &mut source,
            "mail",
            "deliverSupervisorMail",
            &source_path,
            json!([js_json::to_value(&message).unwrap()]),
        ),
        json!(true)
    );
    let source_reply = oracle_watch(
        &mut source,
        "mailWatchRead",
        &source_path,
        &route,
        "not-running-watcher",
    );
    assert_eq!(source_reply[0], expected);
    oracle_watch(
        &mut source,
        "mailWatchStop",
        &source_path,
        &route,
        "not-running-watcher",
    );
}

#[tokio::test]
async fn source_and_native_reply_watchers_receive_persisted_mail() {
    let _watcher_test_guard = REPLY_WATCHER_TEST_LOCK.lock().await;
    let temporary = tempfile::tempdir().unwrap();
    let native_path = database(&temporary, "native-watcher.sqlite");
    let native_route = route("native-asker", "source-reply", None);
    let native_recipient = RuntimeMailboxAddress {
        session_id: native_route.session_id.clone(),
        agent_id: native_route.agent_id.clone(),
    };
    register_runtime_mailbox_listener(
        &native_path,
        &native_recipient,
        std::process::id(),
        None,
        Default::default(),
    )
    .unwrap();
    let mut native_watcher = watch_supervisor_replies(&native_path.as_str().into(), &native_route).unwrap();
    let mut source = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let source_reply = advisory_reply("Received from frozen mail.");
    oracle_call(
        &mut source,
        "mail",
        "sendSupervisorReply",
        &native_path,
        json!([
            native_path,
            "supervisor",
            js_json::to_value(&native_route).unwrap(),
            JsValue::Object(source_reply)
        ]),
    );
    let received = tokio::time::timeout(Duration::from_secs(3), native_watcher.recv())
        .await
        .expect("native watcher deadline")
        .expect("source reply delivered");
    assert_eq!(received["response"]["answer"], json!("Received from frozen mail."));
    drop(native_watcher);

    let source_path = database(&temporary, "source-watcher.sqlite");
    let source_route = route("source-asker", "native-reply", None);
    assert_eq!(
        oracle_watch(
            &mut source,
            "mailWatchStart",
            &source_path,
            &source_route,
            "source-watcher"
        ),
        json!(true)
    );
    let native_reply = advisory_reply("Received from native mail.");
    send_supervisor_reply(
        &source_path.as_str().into(),
        &"supervisor".into(),
        &source_route,
        &native_reply,
    )
    .unwrap();
    let received = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let replies = oracle_watch(
                &mut source,
                "mailWatchRead",
                &source_path,
                &source_route,
                "source-watcher",
            );
            if replies.as_array().is_some_and(|replies| !replies.is_empty()) {
                break replies;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("source watcher deadline");
    assert_eq!(received[0]["response"]["answer"], json!("Received from native mail."));
    assert_eq!(
        oracle_watch(
            &mut source,
            "mailWatchStop",
            &source_path,
            &source_route,
            "source-watcher"
        ),
        json!(true)
    );
}
