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

fn post_question(path: &JsString, route: &SupervisorReplyRoute) -> i64 {
    use pi_coding_agent::core::session_control_db::{
        PostSupervisorRequestInput, SupervisorRequestKind, post_supervisor_request,
    };
    post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: route.session_id.clone(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::Question,
            payload: js_json::parse_lossless(r#"{"questions":[{"question":"Which format?"}]}"#)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
            reply_to: Some(js_json::to_value(route).unwrap()),
        },
    )
    .unwrap()
}

#[test]
fn gap_supervisor_mail_cancellation_is_route_and_status_scoped() {
    use pi_coding_agent::core::session_control_db::{
        SupervisorRequestStatus as Status, cancel_supervisor_request_by_route, claim_next_supervisor_request,
        complete_supervisor_request, read_supervisor_request,
    };
    let directory = tempfile::tempdir().unwrap();
    let db = JsString::from(database(&directory, "routes.sqlite"));
    let mut route = SupervisorReplyRoute {
        session_id: "asker".into(),
        agent_id: None,
        request_id: "question".into(),
        host: None,
    };
    let completed_id = post_question(&db, &route);
    let answer = js_json::parse_lossless(
        r#"{"kind":"answer","answers":{"Which format?":{"answer":"JSONL","reason":"specified"}}}"#,
    )
    .unwrap();
    assert_eq!(
        claim_next_supervisor_request(&db, &"done-claim".into())
            .unwrap()
            .unwrap()
            .id,
        completed_id
    );
    complete_supervisor_request(&db, completed_id, &"done-claim".into(), &answer).unwrap();
    assert!(!cancel_supervisor_request_by_route(&db, &route, &"late".into(), None, &[]).unwrap());
    let completed = read_supervisor_request(&db, completed_id).unwrap().unwrap();
    assert_eq!(completed.status, Status::Completed);
    assert_eq!(completed.response, Some(answer));

    for (request, status) in [
        ("pending", Status::Pending),
        ("claimed", Status::Claimed),
        ("escalated", Status::Escalated),
    ] {
        route.request_id = request.into();
        let id = post_question(&db, &route);
        if status != Status::Pending {
            assert_eq!(
                claim_next_supervisor_request(&db, &"claim".into()).unwrap().unwrap().id,
                id
            );
        }
        if status == Status::Escalated {
            let escalate = js_json::parse_lossless(r#"{"kind":"escalate","reason":"user decision"}"#).unwrap();
            complete_supervisor_request(&db, id, &"claim".into(), &escalate).unwrap();
        }
        let mut wrong = route.clone();
        wrong.session_id = "other".into();
        assert!(!cancel_supervisor_request_by_route(&db, &wrong, &"wrong sender".into(), None, &[]).unwrap());
        wrong.session_id = route.session_id.clone();
        wrong.request_id = "other".into();
        assert!(!cancel_supervisor_request_by_route(&db, &wrong, &"wrong route".into(), None, &[]).unwrap());
        assert_eq!(read_supervisor_request(&db, id).unwrap().unwrap().status, status);
        assert!(cancel_supervisor_request_by_route(&db, &route, &"withdrawn".into(), None, &[]).unwrap());
        let cancelled = read_supervisor_request(&db, id).unwrap().unwrap();
        assert_eq!(cancelled.status, Status::Cancelled);
        assert_eq!(cancelled.claim_token, None);
        assert_eq!(
            cancelled.response,
            Some(js_json::parse_lossless(r#"{"kind":"error","reason":"withdrawn"}"#).unwrap())
        );
    }
}

#[test]
fn remote_legacy_goal_set_preserves_objective_and_leaves_question_claimable() {
    assert_legacy_goal_set_reply(
        "9999-12-31T23:59:59.999Z",
        serde_json::json!({"kind":"set", "objective": LEGACY_OBJECTIVE, "reason":"Goal-set review retired"}),
    );
}

#[test]
fn expired_remote_legacy_goal_set_returns_deadline_error() {
    assert_legacy_goal_set_reply(
        "2000-01-01T00:00:00.000Z",
        serde_json::json!({"kind":"error", "reason":"Supervisor request deadline expired"}),
    );
}

const LEGACY_OBJECTIVE: &str = "  Preserve this objective.\nKeep  spacing.  ";

fn assert_legacy_goal_set_reply(deadline: &str, expected: serde_json::Value) {
    use pi_coding_agent::core::session_control_db::{SupervisorRequestKind, claim_next_supervisor_request};
    use pi_coding_agent::supervisor::mail::ingest_supervisor_request_mail;

    let directory = tempfile::tempdir().unwrap();
    let sender = JsString::from(database(&directory, "sender.sqlite"));
    let receiver = JsString::from(database(&directory, "receiver.sqlite"));
    let sender_host = JsString::from("asker-host");
    queue_legacy_then_question(&sender, deadline);
    let mut mail = list_runtime_mailbox_messages(&sender).unwrap();
    let [legacy, question] = mail.as_mut_slice() else {
        panic!("expected a legacy request followed by a question");
    };
    legacy.sender_host = Some(sender_host.clone());
    question.sender_host = Some(sender_host.clone());
    assert!(ingest_supervisor_request_mail(&receiver, legacy).unwrap());
    let review = claim_next_supervisor_request(&receiver, &"review".into()).unwrap();
    assert!(review.is_none(), "legacy mail must not post a review");
    assert_routed_legacy_reply(&receiver, &sender_host, &legacy.sender, expected);

    assert!(ingest_supervisor_request_mail(&receiver, question).unwrap());
    let claimed = claim_next_supervisor_request(&receiver, &"next".into())
        .unwrap()
        .unwrap();
    assert_eq!(claimed.kind, SupervisorRequestKind::Question);
    let route = claimed.reply_to.unwrap();
    assert_eq!(route.get("requestId"), Some(&JsValue::String("question-8".into())));
}

fn queue_legacy_then_question(sender: &JsString, deadline: &str) {
    use pi_coding_agent::core::supervisor_mail::queue_remote_supervisor_request;
    use serde_json::json;

    let queue = |id: &str, kind: &str, payload: serde_json::Value, deadline: &str| {
        let request = JsValue::from(json!({
            "senderSessionId":"asker", "projectId":"project", "kind":kind, "payload":payload,
            "deadlineAt":deadline, "replyTo":{"sessionId":"asker", "agentId":"worker", "requestId":id}
        }));
        queue_remote_supervisor_request(
            sender,
            &"supervisor".into(),
            &"peer-host".into(),
            request.as_object().unwrap(),
        )
        .unwrap();
    };
    queue(
        "legacy-7",
        "goal_set_review",
        json!({"proposedObjective":LEGACY_OBJECTIVE}),
        deadline,
    );
    queue(
        "question-8",
        "question",
        json!({"questions":[{"question":"Which format?"}]}),
        "9999-12-31T23:59:59.999Z",
    );
}

fn assert_routed_legacy_reply(
    receiver: &JsString,
    sender_host: &JsString,
    sender: &RuntimeMailboxAddress,
    expected: serde_json::Value,
) {
    use pi_coding_agent::core::host_relay_store::next_relay_mailbox;

    let relay = next_relay_mailbox(receiver, sender_host, None)
        .unwrap()
        .expect("reply to remote asker");
    let replies = list_runtime_mailbox_messages(receiver).unwrap();
    assert_eq!(replies.len(), 1);
    let reply = &replies[0];
    assert_eq!(relay.message_id, reply.store_ref.message_id);
    assert_eq!(&reply.recipient, sender);
    let body = js_json::parse_lossless(&reply.body).unwrap();
    assert_eq!(body.get("requestId"), Some(&JsValue::String("legacy-7".into())));
    assert_eq!(
        body.get("requestKind"),
        Some(&JsValue::String("goal_set_review".into()))
    );
    assert_eq!(body.get("response"), Some(&JsValue::from(expected)));
}

#[test]
fn gap_supervisor_mail_remote_cancel_preserves_local_answers() {
    use pi_coding_agent::core::session_control_db::{SupervisorRequestStatus, read_supervisor_request};
    use pi_coding_agent::supervisor::mail::{
        SupervisorAddress, cancel_submitted_supervisor_request, ingest_supervisor_request_mail,
    };
    let directory = tempfile::tempdir().unwrap();
    let sender_db = JsString::from(database(&directory, "sender.sqlite"));
    let receiver_db = JsString::from(database(&directory, "receiver.sqlite"));
    let route = SupervisorReplyRoute {
        session_id: "asker".into(),
        agent_id: None,
        request_id: "route-7".into(),
        host: None,
    };
    let id = post_question(&receiver_db, &route);
    let answers = JsObject::from([("Which format?".into(), JsValue::String("JSONL".into()))]);
    let supervisor = SupervisorAddress {
        session_id: "supervisor".into(),
        host: Some("peer-host".into()),
    };
    cancel_submitted_supervisor_request(
        &sender_db,
        &supervisor,
        &route,
        &"already answered".into(),
        Some(&answers),
        &[],
    )
    .unwrap();
    let rows = list_runtime_mailbox_messages(&sender_db).unwrap();
    assert_eq!(rows.len(), 1);
    let mail = &rows[0];
    assert_eq!(mail.store_ref.session_path, "supervisor-mail");
    assert_eq!(mail.recipient.session_id, "supervisor");
    assert_eq!(js_json::parse_lossless(&mail.body).unwrap(), js_json::parse_lossless(r#"{"type":"supervisor_cancel","replyTo":{"sessionId":"asker","agentId":null,"requestId":"route-7"},"reason":"already answered","localAnswers":{"Which format?":"JSONL"}}"#).unwrap());
    assert!(ingest_supervisor_request_mail(&receiver_db, mail).unwrap());
    let result = read_supervisor_request(&receiver_db, id).unwrap().unwrap();
    assert_eq!(result.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(
        result.response,
        Some(
            js_json::parse_lossless(
                r#"{"kind":"answer","answers":{"Which format?":{"answer":"JSONL","reason":""}},"answeredBy":"local"}"#
            )
            .unwrap()
        )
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
        images: Vec::new(),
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

/// Takes the one reply that waits for `host`, as the relay link does.
fn relay_reply(path: &JsString, host: &JsString) -> RuntimeMailboxMessage {
    use pi_coding_agent::core::host_relay_store::{ack_relay_mailbox, next_relay_mailbox};
    let mut replies = list_runtime_mailbox_messages(path).unwrap();
    assert_eq!(replies.len(), 1, "one reply waits for the asking host");
    let relay = next_relay_mailbox(path, host, None).unwrap().unwrap();
    ack_relay_mailbox(path, &relay).unwrap();
    replies.remove(0)
}

#[tokio::test]
async fn a_remote_question_asked_again_keeps_its_entry_and_delivers_one_answer() {
    use pi_coding_agent::core::question_answers::answer_question_as_user;
    use pi_coding_agent::core::session_control_db::{claim_next_supervisor_request, complete_supervisor_request};
    use pi_coding_agent::supervisor::mail::{ingest_supervisor_request_mail, watch_supervisor_replies};
    use pi_coding_agent::supervisor::request_evaluation::reply_to_finished_supervisor_request;

    let _watcher_guard = REPLY_WATCHER_TEST_LOCK.lock().await;
    let directory = tempfile::tempdir().unwrap();
    let asker_db = JsString::from(database(&directory, "asker.sqlite"));
    let hub_db = JsString::from(database(&directory, "hub.sqlite"));
    let asker_host = JsString::from("asker-host");
    let supervisor = JsString::from("supervisor");
    queue_legacy_then_question(&asker_db, "9999-12-31T23:59:59.999Z");
    let mut question = list_runtime_mailbox_messages(&asker_db).unwrap().remove(1);
    question.sender_host = Some(asker_host.clone());

    assert!(ingest_supervisor_request_mail(&hub_db, &question).unwrap());
    let claim = JsString::from("claim");
    let id = claim_next_supervisor_request(&hub_db, &claim).unwrap().unwrap().id;
    let escalation = js_json::parse_lossless(r#"{"kind":"escalate","reason":"Ask the user"}"#).unwrap();
    complete_supervisor_request(&hub_db, id, &claim, &escalation).unwrap();
    reply_to_finished_supervisor_request(&hub_db, id, &supervisor).unwrap();
    let escalated = relay_reply(&hub_db, &asker_host);

    for _restart in 0..2 {
        assert!(ingest_supervisor_request_mail(&hub_db, &question).unwrap());
        assert_eq!(relay_reply(&hub_db, &asker_host).body, escalated.body);
        assert!(claim_next_supervisor_request(&hub_db, &claim).unwrap().is_none());
    }

    let answers = JsObject::from([("Which format?".into(), JsValue::String("JSONL".into()))]);
    let answered = answer_question_as_user(&hub_db, &supervisor, id, &answers, &[]).unwrap();
    assert!(answered.is_some());
    let first = relay_reply(&hub_db, &asker_host);
    assert!(ingest_supervisor_request_mail(&hub_db, &question).unwrap());
    let again = relay_reply(&hub_db, &asker_host);
    assert_eq!(again.body, first.body);
    assert!(claim_next_supervisor_request(&hub_db, &claim).unwrap().is_none());

    let route = SupervisorReplyRoute {
        session_id: "asker".into(),
        agent_id: Some("worker".into()),
        request_id: "question-8".into(),
        host: None,
    };
    let mut watcher = watch_supervisor_replies(&asker_db, &route).unwrap();
    assert!(deliver_supervisor_mail(&first).unwrap());
    let reply = watcher.recv().await.unwrap();
    assert_eq!(reply.get("answeredBy"), Some(&JsValue::String("user".into())));
    drop(watcher);
    assert!(
        deliver_supervisor_mail(&again).unwrap(),
        "the repeated answer must not become a message to the model"
    );
}

#[test]
fn closing_repeated_questions_keeps_the_last_entry_of_each_open_question() {
    use pi_coding_agent::core::session_control_db::{
        SupervisorRequestStatus as Status, cancel_supervisor_request_by_route, close_repeated_questions,
        read_supervisor_request,
    };
    let directory = tempfile::tempdir().unwrap();
    let db = JsString::from(database(&directory, "control.sqlite"));
    let route = |request: &str| SupervisorReplyRoute {
        session_id: "asker".into(),
        agent_id: None,
        request_id: request.into(),
        host: None,
    };
    let answers = JsObject::from([("Which format?".into(), JsValue::String("JSONL".into()))]);
    let withdrawn = post_question(&db, &route("withdrawn-then-open"));
    cancel_supervisor_request_by_route(&db, &route("withdrawn-then-open"), &"withdrawn".into(), None, &[]).unwrap();
    let reopened = post_question(&db, &route("withdrawn-then-open"));
    let answered = post_question(&db, &route("answered"));
    cancel_supervisor_request_by_route(&db, &route("answered"), &"answered".into(), Some(&answers), &[]).unwrap();
    let copy_of_answered = post_question(&db, &route("answered"));
    let repeated: Vec<_> = (0..3).map(|_| post_question(&db, &route("repeated"))).collect();
    let single = post_question(&db, &route("single"));

    assert_eq!(close_repeated_questions(&db).unwrap(), 3);
    let status = |id| read_supervisor_request(&db, id).unwrap().unwrap().status;
    for closed in [withdrawn, answered, copy_of_answered, repeated[0], repeated[1]] {
        assert_eq!(status(closed), Status::Cancelled, "entry {closed}");
    }
    for open in [reopened, repeated[2], single] {
        assert_eq!(status(open), Status::Pending, "entry {open}");
    }
    assert_eq!(close_repeated_questions(&db).unwrap(), 0);
}

#[test]
fn an_answer_closes_every_other_entry_of_the_question_and_refuses_a_second_answer() {
    use pi_coding_agent::core::question_answers::answer_question_as_user;
    use pi_coding_agent::core::session_control_db::{
        SupervisorRequestStatus as Status, claim_next_supervisor_request, complete_supervisor_request,
        read_supervisor_request,
    };
    let directory = tempfile::tempdir().unwrap();
    let db = JsString::from(database(&directory, "control.sqlite"));
    let supervisor = JsString::from("supervisor");
    let route = |request: &str| SupervisorReplyRoute {
        session_id: "asker".into(),
        agent_id: None,
        request_id: request.into(),
        host: None,
    };
    let ids = ["merge", "merge", "merge", "other"].map(|request| post_question(&db, &route(request)));
    let claim = JsString::from("claim");
    let escalation = js_json::parse_lossless(r#"{"kind":"escalate","reason":"Ask the user"}"#).unwrap();
    for id in ids {
        assert_eq!(claim_next_supervisor_request(&db, &claim).unwrap().unwrap().id, id);
        complete_supervisor_request(&db, id, &claim, &escalation).unwrap();
    }

    let answer = |id, text: &str| {
        let answers = JsObject::from([("Which format?".into(), JsValue::String(text.into()))]);
        answer_question_as_user(&db, &supervisor, id, &answers, &[]).unwrap()
    };
    assert!(answer(ids[1], "Why this format?").is_some());
    let statuses = ids.map(|id| read_supervisor_request(&db, id).unwrap().unwrap().status);
    assert_eq!(
        statuses,
        [
            Status::Cancelled,
            Status::Completed,
            Status::Cancelled,
            Status::Escalated
        ]
    );
    for id in [ids[0], ids[1], ids[2]] {
        assert!(answer(id, "yes").is_none(), "entry {id} accepts no second answer");
    }
    let replies = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(replies.len(), 1, "the asking session gets one answer");
    assert!(replies[0].body.to_utf8().unwrap().contains("Why this format?"));
}

#[test]
fn a_question_answered_in_its_own_dialog_does_not_open_again() {
    use pi_coding_agent::core::session_control_db::{
        cancel_supervisor_request_by_route, claim_next_supervisor_request,
    };
    use pi_coding_agent::supervisor::mail::ingest_supervisor_request_mail;
    let directory = tempfile::tempdir().unwrap();
    let asker_db = JsString::from(database(&directory, "asker.sqlite"));
    let hub_db = JsString::from(database(&directory, "hub.sqlite"));
    let asker_host = JsString::from("asker-host");
    queue_legacy_then_question(&asker_db, "9999-12-31T23:59:59.999Z");
    let mut question = list_runtime_mailbox_messages(&asker_db).unwrap().remove(1);
    question.sender_host = Some(asker_host.clone());
    ingest_supervisor_request_mail(&hub_db, &question).unwrap();
    let route = SupervisorReplyRoute {
        session_id: "asker".into(),
        agent_id: Some("worker".into()),
        request_id: "question-8".into(),
        host: None,
    };
    let answers = JsObject::from([("Which format?".into(), JsValue::String("JSONL".into()))]);
    cancel_supervisor_request_by_route(&hub_db, &route, &"answered".into(), Some(&answers), &[]).unwrap();

    ingest_supervisor_request_mail(&hub_db, &question).unwrap();
    assert!(
        claim_next_supervisor_request(&hub_db, &"claim".into())
            .unwrap()
            .is_none()
    );
    let reply = relay_reply(&hub_db, &asker_host);
    assert!(reply.body.to_utf8().unwrap().contains("JSONL"));
}
