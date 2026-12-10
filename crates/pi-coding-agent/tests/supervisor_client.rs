//! Port of `packages/coding-agent/test/supervisor-client.test.ts`.

use std::sync::Arc;
use std::time::Duration;

use crate::SUPERVISOR_CLIENT_TEST_LOCK;

use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxMessage, RuntimeMailboxMessageKind, RuntimeMailboxMessageStatus,
    RuntimeMailboxStoreRef, SupervisorReplyRoute, SupervisorRequest, SupervisorRequestKind, SupervisorRequestStatus,
    SupervisorResponse, claim_next_supervisor_request, complete_supervisor_request, get_control_db_path,
    list_runtime_mailbox_messages_for_session, read_supervisor_request, register_runtime_mailbox_listener,
};
use pi_coding_agent::core::supervisor_mail::supervisor_route_key;
use pi_coding_agent::supervisor::client::{
    RequestSupervisorDecisionInput, SupervisorClientDependencies, request_supervisor_decision_with_dependencies,
};
use pi_coding_agent::supervisor::ensure_running::EnsureSupervisorAvailabilityError;
use pi_coding_agent::supervisor::mail::{SupervisorAddress, deliver_supervisor_mail, send_supervisor_reply};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::{js_json as json, node_error::NativeNodeError};
use tempfile::TempDir;

fn control_db(temp: &TempDir) -> JsString {
    get_control_db_path(pi_js_compat::node_fs::decode_node_path(temp.path().as_os_str()))
}

fn input(path: &JsString, timeout_ms: f64) -> RequestSupervisorDecisionInput {
    RequestSupervisorDecisionInput {
        control_db_path: path.clone(),
        kind: SupervisorRequestKind::SupervisorAdvisory,
        payload: json!({"question":"Which behavior is pinned?"})
            .as_object()
            .unwrap()
            .clone(),
        project_id: "pi".into(),
        sender_session_id: "asker-session".into(),
        sender_agent_id: None,
        timeout_ms,
        signal: None,
    }
}

fn available_dependencies() -> SupervisorClientDependencies {
    let address = SupervisorAddress {
        session_id: "supervisor-session".into(),
        host: None,
    };
    SupervisorClientDependencies {
        ensure_running: Some(Arc::new(move |_| {
            let address = address.clone();
            Box::pin(async move { Ok(address) })
        })),
        restart_grace_ms: Some(5_000.0),
    }
}

fn remote_dependencies() -> SupervisorClientDependencies {
    let address = SupervisorAddress {
        session_id: "supervisor-session".into(),
        host: Some("remote-supervisor.test".into()),
    };
    SupervisorClientDependencies {
        ensure_running: Some(Arc::new(move |_| {
            let address = address.clone();
            Box::pin(async move { Ok(address) })
        })),
        restart_grace_ms: Some(5_000.0),
    }
}

fn stopped_dependencies() -> SupervisorClientDependencies {
    let address = SupervisorAddress {
        session_id: "supervisor-session".into(),
        host: None,
    };
    SupervisorClientDependencies {
        ensure_running: Some(Arc::new(move |_| {
            let address = address.clone();
            Box::pin(async move { Err(EnsureSupervisorAvailabilityError::NotRunning(address)) })
        })),
        restart_grace_ms: Some(5_000.0),
    }
}

fn ensure_error_dependencies(message: &'static str) -> SupervisorClientDependencies {
    SupervisorClientDependencies {
        ensure_running: Some(Arc::new(move |_| {
            Box::pin(async move {
                Err(EnsureSupervisorAvailabilityError::Error(NativeNodeError::new(
                    "Error", message,
                )))
            })
        })),
        restart_grace_ms: None,
    }
}

fn route_from_value(value: &JsValue) -> SupervisorReplyRoute {
    let reply_to = value.as_object().expect("reply route is an object");
    SupervisorReplyRoute {
        session_id: reply_to
            .get("sessionId")
            .and_then(JsValue::as_string)
            .cloned()
            .expect("reply route has a session id"),
        agent_id: reply_to.get("agentId").and_then(JsValue::as_string).cloned(),
        request_id: reply_to
            .get("requestId")
            .and_then(JsValue::as_string)
            .cloned()
            .expect("reply route has a request id"),
        host: reply_to.get("host").and_then(JsValue::as_string).cloned(),
    }
}

fn route_from_request(request: &SupervisorRequest) -> SupervisorReplyRoute {
    route_from_value(request.reply_to.as_ref().expect("request has a reply route"))
}

async fn claim_request(path: &JsString) -> SupervisorRequest {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(request) = claim_next_supervisor_request(path.clone(), &"test-runtime".into()).unwrap() {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("client submitted a durable request")
}

fn register_asker(path: &JsString, agent_id: Option<JsString>) {
    register_runtime_mailbox_listener(
        path,
        &RuntimeMailboxAddress {
            session_id: "asker-session".into(),
            agent_id,
        },
        std::process::id(),
        None,
        Default::default(),
    )
    .unwrap();
}

fn advisory_reply(answer: &str) -> JsObject {
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), JsValue::String("supervisor_advisory".into()));
    reply.insert("response".into(), json!({"kind":"advisory","answer":answer}));
    reply
}

fn not_running_notice(route: &SupervisorReplyRoute) -> RuntimeMailboxMessage {
    let route_key = supervisor_route_key(route).to_utf8().expect("test route key is UTF-8");
    RuntimeMailboxMessage {
        id: 1,
        recipient: RuntimeMailboxAddress {
            session_id: route.session_id.clone(),
            agent_id: route.agent_id.clone(),
        },
        sender: RuntimeMailboxAddress {
            session_id: "supervisor-session".into(),
            agent_id: None,
        },
        sender_host: Some("remote-supervisor.test".into()),
        kind: RuntimeMailboxMessageKind::Reply,
        body: "Not delivered yet".into(),
        images: Vec::new(),
        thread_id: None,
        file_refs: None,
        target_checkpoint: None,
        from_user: None,
        store_ref: RuntimeMailboxStoreRef {
            session_path: "supervisor-mail".into(),
            message_id: format!("supervisor_request:{route_key}-not-running").into(),
        },
        status: RuntimeMailboxMessageStatus::Pending,
        created_at: "2026-11-24T00:00:00.000Z".into(),
        updated_at: "2026-11-24T00:00:00.000Z".into(),
        claimed_at: None,
        error: None,
    }
}

fn answer(path: &JsString, request: &SupervisorRequest, answer: &str) {
    let response = json!({"kind":"advisory","answer":answer});
    complete_supervisor_request(
        path.clone(),
        request.id,
        request.claim_token.as_ref().expect("claimed request has a token"),
        &response,
    )
    .unwrap();
    send_supervisor_reply(
        path,
        &"supervisor-session".into(),
        &route_from_request(request),
        &advisory_reply(answer),
    )
    .unwrap();
}

#[tokio::test]
async fn returns_the_reply_from_the_requesting_child_mailbox() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    let child_id: JsString = "worker-7".into();
    register_asker(&path, Some(child_id.clone()));
    let mut decision = input(&path, 5_000.0);
    decision.sender_agent_id = Some(child_id.clone());

    let responder_path = path.clone();
    let responder = tokio::spawn(async move {
        let request = claim_request(&responder_path).await;
        let route = route_from_request(&request);
        assert_eq!(route.session_id, "asker-session");
        assert_eq!(route.agent_id.as_ref(), Some(&child_id));
        answer(&responder_path, &request, "Use the pinned behavior.");
    });

    let response = request_supervisor_decision_with_dependencies(&decision, &available_dependencies())
        .await
        .unwrap();
    responder.await.unwrap();
    assert_eq!(
        response,
        SupervisorResponse::Advisory {
            answer: "Use the pinned behavior.".into(),
        }
    );
    assert_eq!(
        read_supervisor_request(&path, 1).unwrap().unwrap().status,
        SupervisorRequestStatus::Completed
    );
}

#[tokio::test]
async fn routes_remote_request_and_returns_the_relayed_reply() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    register_asker(&path, None);
    let decision = input(&path, 5_000.0);
    let client_path = path.clone();
    let client =
        tokio::spawn(
            async move { request_supervisor_decision_with_dependencies(&decision, &remote_dependencies()).await },
        );
    let message = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(message) = list_runtime_mailbox_messages_for_session(&path, "supervisor-mail")
                .unwrap()
                .into_iter()
                .find(|message| message.store_ref.message_id.starts_with("supervisor_request:"))
            {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("remote request is queued for the relay");
    let envelope = pi_js_compat::js_json::parse_lossless(message.body).unwrap();
    assert!(
        envelope
            .get("kind")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "supervisor_advisory")
    );
    let route = route_from_value(envelope.get("replyTo").expect("remote request has a reply route"));
    assert_eq!(route.session_id, "asker-session");
    assert_eq!(route.host, None);

    send_supervisor_reply(
        &client_path,
        &"supervisor-session".into(),
        &route,
        &advisory_reply("The relay delivered this response."),
    )
    .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), client)
        .await
        .expect("client receives the relayed response")
        .unwrap()
        .unwrap();
    assert_eq!(
        response,
        SupervisorResponse::Advisory {
            answer: "The relay delivered this response.".into(),
        }
    );
    assert!(read_supervisor_request(&path, 1).unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn remote_not_running_notice_starts_restart_grace() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    register_asker(&path, None);
    let decision = input(&path, 1_000.0);
    let started = tokio::time::Instant::now();
    let client = tokio::spawn(async move {
        let mut dependencies = remote_dependencies();
        dependencies.restart_grace_ms = Some(20.0);
        request_supervisor_decision_with_dependencies(&decision, &dependencies).await
    });
    let message = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(message) = list_runtime_mailbox_messages_for_session(&path, "supervisor-mail")
                .unwrap()
                .into_iter()
                .find(|message| message.store_ref.message_id.starts_with("supervisor_request:"))
            {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("remote request is queued for the relay");
    let envelope = pi_js_compat::js_json::parse_lossless(message.body).unwrap();
    let route = route_from_value(envelope.get("replyTo").expect("remote request has a reply route"));
    let notice_at = tokio::time::Instant::now();
    assert!(deliver_supervisor_mail(&not_running_notice(&route)).unwrap());

    assert_eq!(
        client.await.unwrap().unwrap(),
        SupervisorResponse::Error {
            reason: "The Supervisor session is not running: Not delivered yet".into(),
        }
    );
    assert!(notice_at.elapsed() >= Duration::from_millis(20));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn a_stopped_local_supervisor_can_answer_during_restart_grace() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    register_asker(&path, None);
    let decision = input(&path, 5_000.0);
    let responder_path = path.clone();
    let responder = tokio::spawn(async move {
        let request = claim_request(&responder_path).await;
        answer(&responder_path, &request, "The restarted session replied.");
    });

    let response = request_supervisor_decision_with_dependencies(&decision, &stopped_dependencies())
        .await
        .unwrap();
    responder.await.unwrap();
    assert_eq!(
        response,
        SupervisorResponse::Advisory {
            answer: "The restarted session replied.".into(),
        }
    );
}

#[tokio::test]
async fn rejects_an_inspection_reply_for_a_decision_request() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    register_asker(&path, None);
    let decision = input(&path, 5_000.0);
    let client_path = path.clone();
    let client = tokio::spawn(async move {
        request_supervisor_decision_with_dependencies(&decision, &available_dependencies()).await
    });
    let request = claim_request(&path).await;
    let mut inspection = JsObject::new();
    inspection.insert("kind".into(), JsValue::String("inspection".into()));
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), JsValue::String("session_inspection".into()));
    reply.insert("response".into(), JsValue::Object(inspection));
    send_supervisor_reply(
        &client_path,
        &"supervisor-session".into(),
        &route_from_request(&request),
        &reply,
    )
    .unwrap();

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), client)
            .await
            .expect("inspection reply settles the caller")
            .unwrap()
            .unwrap(),
        SupervisorResponse::Error {
            reason: "Unexpected session inspection reply".into(),
        }
    );
}

#[tokio::test]
async fn restart_grace_expiry_leaves_the_request_pending() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    register_asker(&path, None);
    let decision = input(&path, 1_000.0);
    let mut dependencies = stopped_dependencies();
    dependencies.restart_grace_ms = Some(20.0);

    let response = request_supervisor_decision_with_dependencies(&decision, &dependencies)
        .await
        .unwrap();
    assert_eq!(
        response,
        SupervisorResponse::Error {
            reason: "Supervisor startup failed: the Supervisor session supervisor-session is not running".into(),
        }
    );
    assert_eq!(
        read_supervisor_request(&path, 1).unwrap().unwrap().status,
        SupervisorRequestStatus::Pending
    );
}

#[tokio::test]
async fn timeout_leaves_the_durable_request_pending() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    register_asker(&path, None);

    let response = request_supervisor_decision_with_dependencies(&input(&path, 15.5), &available_dependencies())
        .await
        .unwrap();
    assert_eq!(
        response,
        SupervisorResponse::Error {
            reason: "Supervisor request timed out".into(),
        }
    );
    assert_eq!(
        read_supervisor_request(&path, 1).unwrap().unwrap().status,
        SupervisorRequestStatus::Pending
    );
}

#[tokio::test]
async fn abort_cancels_the_submitted_request_and_returns_the_fixed_reason() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);
    register_asker(&path, None);
    let controller = AbortController::new();
    let mut decision = input(&path, 1_000.0);
    decision.signal = Some(controller.signal());

    let request_path = path.clone();
    let request = tokio::spawn(async move {
        request_supervisor_decision_with_dependencies(&decision, &available_dependencies()).await
    });
    claim_request(&path).await;
    controller.abort(None);
    let response = tokio::time::timeout(Duration::from_millis(500), request)
        .await
        .expect("abort settles the waiting caller")
        .unwrap()
        .unwrap();
    assert_eq!(
        response,
        SupervisorResponse::Error {
            reason: "Supervisor request cancelled".into(),
        }
    );
    assert_eq!(
        read_supervisor_request(&request_path, 1).unwrap().unwrap().status,
        SupervisorRequestStatus::Cancelled
    );
}

#[tokio::test]
async fn configuration_error_returns_without_posting_a_request() {
    let temp = TempDir::new().unwrap();
    let path = control_db(&temp);

    let response = request_supervisor_decision_with_dependencies(
        &input(&path, 1_000.0),
        &ensure_error_dependencies("no Supervisor session is configured"),
    )
    .await
    .unwrap();
    assert_eq!(
        response,
        SupervisorResponse::Error {
            reason: "Supervisor startup failed: no Supervisor session is configured".into(),
        }
    );
    assert!(read_supervisor_request(&path, 1).unwrap().is_none());
}
