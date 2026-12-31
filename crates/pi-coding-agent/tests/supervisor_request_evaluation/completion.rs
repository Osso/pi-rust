use pi_coding_agent_tools::core::session_control_db::{
    PostSupervisorRequestInput, RuntimeMailboxMessageKind, SupervisorReplyRoute, SupervisorRequest,
    SupervisorRequestKind, SupervisorRequestStatus, cancel_supervisor_request_by_route, claim_next_supervisor_request,
    get_control_db_path, list_runtime_mailbox_messages, post_supervisor_request, read_supervisor_request,
};
use pi_coding_agent_tools::supervisor::request_evaluation::GENERIC_GOAL_CONTINUATION;
use pi_coding_agent_tools::supervisor::request_evaluation::evaluate_and_complete_supervisor_request;
use pi_coding_agent_tools::supervisor::service::SupervisorEvaluator;
use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue},
};
use std::sync::Arc;

struct Fixture {
    _directory: tempfile::TempDir,
    database: JsString,
    route: SupervisorReplyRoute,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = get_control_db_path(JsString::from(directory.path().to_str().unwrap()));
        Self {
            _directory: directory,
            database,
            route: SupervisorReplyRoute {
                session_id: "asking-session".into(),
                agent_id: Some("agent-7".into()),
                request_id: "request-1".into(),
                host: None,
            },
        }
    }

    fn post(&self, kind: SupervisorRequestKind, has_route: bool) -> i64 {
        post_supervisor_request(
            &self.database,
            &PostSupervisorRequestInput {
                sender_session_id: "asking-session".into(),
                project_id: "pi".into(),
                kind,
                payload: if kind == SupervisorRequestKind::Question {
                    json!({"questions":[{"question":"Which runner?"}]})
                        .into_object()
                        .unwrap()
                } else {
                    Default::default()
                },
                reply_to: has_route.then(|| json::to_value(&self.route).unwrap()),
                deadline_at: "2099-01-01T00:00:00.000Z".into(),
            },
        )
        .unwrap()
    }

    fn claim(&self) -> SupervisorRequest {
        claim_next_supervisor_request(&self.database, &"runtime".into())
            .unwrap()
            .unwrap()
    }

    async fn evaluate(&self, request: SupervisorRequest, evaluation: SupervisorEvaluator) -> SupervisorRequest {
        let id = request.id;
        evaluate_and_complete_supervisor_request(&self.database, request, evaluation, &"supervisor".into())
            .await
            .unwrap();
        read_supervisor_request(&self.database, id).unwrap().unwrap()
    }

    fn assert_reply(&self, request_kind: &str, response: &JsValue) {
        let mailbox = list_runtime_mailbox_messages(&self.database).unwrap();
        assert_eq!(mailbox.len(), 1);
        let message = &mailbox[0];
        assert_eq!(message.kind, RuntimeMailboxMessageKind::Reply);
        assert_eq!(message.recipient.session_id, "asking-session");
        assert_eq!(message.recipient.agent_id, Some("agent-7".into()));
        assert_eq!(message.sender.session_id, "supervisor");
        assert_eq!(message.sender.agent_id, None);
        let mut expected = json!({"type":"supervisor_response","requestId":"request-1","requestKind":request_kind,"response":response});
        if let (Some(answered_by), JsValue::Object(reply)) = (response.get("answeredBy"), &mut expected) {
            reply.insert("answeredBy".into(), answered_by.clone());
        }
        assert_eq!(json::parse_lossless(&message.body).unwrap(), expected);
    }

    fn assert_no_reply(&self) {
        assert!(list_runtime_mailbox_messages(&self.database).unwrap().is_empty());
    }
}

fn evaluator(output: Result<JsValue, JsString>) -> SupervisorEvaluator {
    Arc::new(move |_, _| {
        let output = output.clone();
        Box::pin(async move { output })
    })
}

#[tokio::test(start_paused = true)]
async fn evaluator_failure_is_stored_as_typed_error_and_replied() {
    let fixture = Fixture::new();
    let id = fixture.post(SupervisorRequestKind::GoalIdleReview, true);
    let request = fixture.claim();
    assert_eq!(request.id, id);
    let stored = fixture
        .evaluate(request, evaluator(Err("fixture evaluation failed".into())))
        .await;
    let expected = json!({"kind":"error","reason":"fixture evaluation failed"});
    assert_eq!(stored.status, SupervisorRequestStatus::Completed);
    assert_eq!(stored.response, Some(expected.clone()));
    fixture.assert_reply("goal_idle_review", &expected);
}

#[tokio::test(start_paused = true)]
async fn completed_requests_reply_only_when_a_route_exists() {
    for has_route in [true, false] {
        let fixture = Fixture::new();
        fixture.post(SupervisorRequestKind::GoalIdleReview, has_route);
        let expected = json!({"kind":"continue","instructions":GENERIC_GOAL_CONTINUATION,"reason":"missing proof"});
        let stored = fixture.evaluate(fixture.claim(), evaluator(Ok(expected.clone()))).await;
        assert_eq!(stored.status, SupervisorRequestStatus::Completed);
        assert_eq!(stored.response, Some(expected.clone()));
        if has_route {
            fixture.assert_reply("goal_idle_review", &expected);
        } else {
            fixture.assert_no_reply();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn question_answers_are_attributed_and_escalated_questions_still_reply() {
    let answer = json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"The repo uses it."}}});
    let expected_answer = json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"The repo uses it."}},"answeredBy":"supervisor"});
    let escalation = json!({"kind":"escalate","reason":"Only the user knows."});
    for (raw, expected, status) in [
        (answer, expected_answer, SupervisorRequestStatus::Completed),
        (escalation.clone(), escalation, SupervisorRequestStatus::Escalated),
    ] {
        let fixture = Fixture::new();
        fixture.post(SupervisorRequestKind::Question, true);
        let stored = fixture.evaluate(fixture.claim(), evaluator(Ok(raw))).await;
        assert_eq!(stored.status, status);
        assert_eq!(stored.response, Some(expected.clone()));
        fixture.assert_reply("question", &expected);
    }
}

#[tokio::test(start_paused = true)]
async fn cancelled_and_preempted_requests_do_not_reply() {
    let raw = json!({"kind":"continue","instructions":GENERIC_GOAL_CONTINUATION,"reason":"missing proof"});
    let fixture = Fixture::new();
    fixture.post(SupervisorRequestKind::GoalIdleReview, true);
    let request = fixture.claim();
    cancel_supervisor_request_by_route(
        &fixture.database,
        &fixture.route,
        &"fixture cancellation".into(),
        None,
        &[],
    )
    .unwrap();
    let stored = fixture.evaluate(request, evaluator(Ok(raw.clone()))).await;
    assert_eq!(stored.status, SupervisorRequestStatus::Cancelled);
    fixture.assert_no_reply();

    let fixture = Fixture::new();
    fixture.post(SupervisorRequestKind::GoalIdleReview, true);
    let request = fixture.claim();
    fixture.post(SupervisorRequestKind::ApprovalReview, false);
    let stored = fixture.evaluate(request, evaluator(Ok(raw))).await;
    assert_eq!(stored.status, SupervisorRequestStatus::Pending);
    assert_eq!(stored.response, None);
    fixture.assert_no_reply();
}
