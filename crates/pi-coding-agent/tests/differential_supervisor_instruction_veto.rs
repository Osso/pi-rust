use crate::shared_oracle as oracle;
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequest, SupervisorRequestKind,
    SupervisorRequestStatus, cancel_supervisor_request_by_route, claim_next_supervisor_request, get_control_db_path,
    list_runtime_mailbox_messages, post_supervisor_request, read_supervisor_request,
};
use pi_coding_agent::supervisor::request_evaluation::{
    SupervisorFeedbackSender, SupervisorInstructionEvaluator, apply_supervisor_instruction_veto,
    create_supervisor_instruction_reviewer, evaluate_and_complete_supervisor_request,
};
use pi_coding_agent::supervisor::service::SupervisorEvaluator;
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct VetoCase {
    kind: SupervisorRequestKind,
    kind_name: &'static str,
    raw_response: JsValue,
    decision: Option<&'static str>,
    review_error: Option<&'static str>,
    feedback_error: bool,
    abort_during_review: bool,
    aborted: bool,
    no_feedback_method: bool,
}

fn supervisor_request(kind: SupervisorRequestKind) -> SupervisorRequest {
    SupervisorRequest {
        id: 1,
        sender_session_id: "asking-session".into(),
        project_id: "pi".into(),
        kind,
        payload: JsObject::new(),
        deadline_at: "2099-01-01T00:00:00.000Z".into(),
        status: SupervisorRequestStatus::Claimed,
        created_at: "2026-11-24T00:00:00.000Z".into(),
        claimed_at: None,
        claim_token: None,
        completed_at: None,
        response: None,
        reply_to: None,
    }
}

fn goal_response(instructions: &str) -> JsValue {
    JsValue::object([
        ("kind", JsValue::String("continue".into())),
        ("reason", JsValue::String("local gap".into())),
        ("instructions", JsValue::String(instructions.into())),
    ])
}

async fn compare_case(case: VetoCase) {
    let case_label = case.kind_name;
    let review_error = case.review_error;
    let feedback_error = case.feedback_error;
    let abort_during_review = case.abort_during_review;
    let no_feedback_method = case.no_feedback_method;
    let decision = case.decision;
    let mut source = oracle::TsOracle::spawn(
        "supervisor-request-evaluation-oracle.ts",
        "packages/coding-agent/src/supervisor/request-evaluation.ts",
    );
    let expected = source.request(&pi_js_compat::js_json!({
        "id": 1,
        "operation": "applyInstructionVeto",
        "kind": case.kind_name,
        "rawResponse": case.raw_response.clone(),
        "decision": case.decision,
        "reviewError": case.review_error,
        "feedbackError": case.feedback_error,
        "abortDuringReview": case.abort_during_review,
        "aborted": case.aborted,
        "noFeedbackMethod": case.no_feedback_method,
    }));
    assert_eq!(expected["ok"], pi_js_compat::js_json!(true), "{expected:?}");

    let controller = AbortController::new();
    if case.aborted {
        controller.abort(None);
    }
    let reviewed = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let evaluator: SupervisorInstructionEvaluator = {
        let reviewed = reviewed.clone();
        let controller = controller.clone();
        Arc::new(move |instructions, _signal| {
            reviewed.lock().unwrap().push(instructions);
            let controller = controller.clone();
            Box::pin(async move {
                if abort_during_review {
                    controller.abort(None);
                    return Err("review cancelled".into());
                }
                if let Some(error) = review_error {
                    return Err(error.into());
                }
                Ok(decision.map(JsString::from).map(JsValue::String))
            }) as BoxFuture<'static, Result<Option<JsValue>, JsString>>
        })
    };
    let reviewer = create_supervisor_instruction_reviewer(evaluator);
    let feedback = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let send_feedback: SupervisorFeedbackSender = {
        let feedback = feedback.clone();
        Arc::new(move |message| {
            if no_feedback_method {
                return None;
            }
            feedback
                .lock()
                .unwrap()
                .push(js_json::to_value(&message).expect("feedback payload must serialize"));
            let should_fail = feedback_error;
            Some(Box::pin(async move {
                if should_fail {
                    Err("feedback failed".into())
                } else {
                    Ok(())
                }
            }))
        })
    };
    let result = apply_supervisor_instruction_veto(
        &supervisor_request(case.kind),
        case.raw_response,
        &send_feedback,
        &reviewer,
        controller.signal(),
    )
    .await;
    let (result, error) = match result {
        Ok(result) => (Some(result), None),
        Err(error) => (None, Some(error)),
    };
    let actual = pi_js_compat::js_json!({
        "result": result,
        "error": error,
        "reviewed": reviewed.lock().unwrap().clone(),
        "feedback": feedback.lock().unwrap().clone(),
    });
    assert_eq!(actual, expected["output"], "case: {case_label}");
}

#[tokio::test]
async fn instruction_veto_matches_current_typescript_contract() {
    let rejected = "Implement the parser tests next.";
    let accepted = "The current evidence shows an unresolved completion gap.";
    let generic = "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.";
    let reviewable = || goal_response(rejected);
    let mut cases = reviewed_goal_cases(accepted, &reviewable);
    cases.extend(feedback_and_non_review_cases(generic, rejected, &reviewable));
    for reason in [
        "REJECT_IMPLEMENTATION_PRESCRIPTION",
        "REJECT_SEQUENCING_INSTRUCTION",
        "REJECT_AGENT_OR_TOOL_DIRECTION",
        "REJECT_PLAN_OVERRIDE",
    ] {
        cases.push(VetoCase {
            kind: SupervisorRequestKind::GoalCompletionReview,
            kind_name: "goal_completion_review",
            raw_response: reviewable(),
            decision: Some(reason),
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        });
    }
    for case in cases {
        compare_case(case).await;
    }
}

fn reviewed_goal_cases(accepted: &str, reviewable: &impl Fn() -> JsValue) -> Vec<VetoCase> {
    vec![
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: goal_response(accepted),
            decision: Some("ACCEPT"),
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: reviewable(),
            decision: Some("REJECT_TASK_ASSIGNMENT"),
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: reviewable(),
            decision: None,
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::GoalCompletionReview,
            kind_name: "goal_completion_review",
            raw_response: reviewable(),
            decision: None,
            review_error: Some("veto unavailable"),
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: reviewable(),
            decision: None,
            review_error: None,
            feedback_error: false,
            abort_during_review: true,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: reviewable(),
            decision: None,
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: true,
            no_feedback_method: false,
        },
    ]
}

fn feedback_and_non_review_cases(generic: &str, rejected: &str, reviewable: &impl Fn() -> JsValue) -> Vec<VetoCase> {
    vec![
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: goal_response(generic),
            decision: Some("REJECT_TASK_ASSIGNMENT"),
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::SupervisorAdvisory,
            kind_name: "supervisor_advisory",
            raw_response: pi_js_compat::js_json!({"kind":"advisory","answer":rejected}),
            decision: Some("REJECT_TASK_ASSIGNMENT"),
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: reviewable(),
            decision: Some("REJECT_TASK_ASSIGNMENT"),
            review_error: None,
            feedback_error: true,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: false,
        },
        VetoCase {
            kind: SupervisorRequestKind::GoalIdleReview,
            kind_name: "goal_idle_review",
            raw_response: reviewable(),
            decision: Some("REJECT_TASK_ASSIGNMENT"),
            review_error: None,
            feedback_error: false,
            abort_during_review: false,
            aborted: false,
            no_feedback_method: true,
        },
    ]
}

struct CompletionCase {
    kind: SupervisorRequestKind,
    payload: JsValue,
    response: JsValue,
    evaluation_error: Option<&'static str>,
    cancel_before_evaluation: bool,
    include_reply_route: bool,
}

impl CompletionCase {
    fn goal_idle(response: JsValue) -> Self {
        Self {
            kind: SupervisorRequestKind::GoalIdleReview,
            payload: pi_js_compat::js_json!({}),
            response,
            evaluation_error: None,
            cancel_before_evaluation: false,
            include_reply_route: true,
        }
    }

    fn question(response: JsValue) -> Self {
        Self {
            kind: SupervisorRequestKind::Question,
            payload: pi_js_compat::js_json!({"questions": [{"question": "Which runner?"}]}),
            ..Self::goal_idle(response)
        }
    }
}

/// The stored request status and response plus the reply mailbox, in the oracle's shape.
fn stored_completion_outcome(control_db_path: &JsString, request_id: i64) -> JsValue {
    let completed = read_supervisor_request(control_db_path, request_id)
        .unwrap()
        .expect("request must remain in the database");
    let mailbox = list_runtime_mailbox_messages(control_db_path).unwrap();
    let mailbox = mailbox
        .iter()
        .map(|message| {
            JsValue::object([
                ("kind", js_json::to_value(&message.kind).unwrap()),
                ("body", JsValue::String(message.body.clone())),
                ("recipient", js_json::to_value(&message.recipient).unwrap()),
                ("sender", js_json::to_value(&message.sender).unwrap()),
                ("storeRef", js_json::to_value(&message.store_ref).unwrap()),
            ])
        })
        .collect();
    JsValue::object([
        ("status", js_json::to_value(&completed.status).unwrap()),
        ("response", completed.response.unwrap_or(JsValue::Null)),
        ("mailbox", JsValue::Array(mailbox)),
    ])
}

async fn compare_completion_case(source: &mut oracle::TsOracle, case: CompletionCase) {
    let CompletionCase {
        kind,
        payload,
        response,
        evaluation_error,
        cancel_before_evaluation,
        include_reply_route,
    } = case;
    let deadline =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000);
    let expected_kind = if evaluation_error.is_some() {
        pi_js_compat::js_json!("error")
    } else {
        response["kind"].clone()
    };
    let expected = source.request(&pi_js_compat::js_json!({
        "id": 1,
        "operation": "evaluateAndComplete",
        "requestKind": js_json::to_value(&kind).unwrap(),
        "payload": payload.clone(),
        "response": response.clone(),
        "evaluateError": evaluation_error,
        "cancelBeforeEvaluation": cancel_before_evaluation,
        "noReplyRoute": !include_reply_route,
        "deadline": deadline.clone(),
    }));
    assert_eq!(expected["ok"], pi_js_compat::js_json!(true), "{expected:?}");

    let directory = tempfile::tempdir().unwrap();
    let control_db_path = get_control_db_path(JsString::from(directory.path().to_str().unwrap()));
    let route = SupervisorReplyRoute {
        session_id: "asking-session".into(),
        agent_id: Some("agent-7".into()),
        request_id: "request-1".into(),
        host: None,
    };
    let input = PostSupervisorRequestInput {
        sender_session_id: "asking-session".into(),
        project_id: "pi".into(),
        kind,
        payload: payload.as_object().expect("request payload").clone(),
        reply_to: include_reply_route.then(|| js_json::to_value(&route).unwrap()),
        deadline_at: deadline,
    };
    let request_id = post_supervisor_request(&control_db_path, &input).unwrap();
    let request = claim_next_supervisor_request(&control_db_path, &"runtime".into())
        .unwrap()
        .expect("request must be claimed");
    if cancel_before_evaluation {
        cancel_supervisor_request_by_route(&control_db_path, &route, &"fixture cancellation".into(), None).unwrap();
    }
    let evaluate: SupervisorEvaluator = Arc::new(move |_, signal| {
        let response = response.clone();
        let evaluation_error = evaluation_error.map(JsString::from);
        Box::pin(async move {
            if cancel_before_evaluation {
                signal.wait().await;
                return Err("fixture cancellation".into());
            }
            if let Some(error) = evaluation_error {
                Err(error)
            } else {
                Ok(response)
            }
        })
    });
    evaluate_and_complete_supervisor_request(&control_db_path, request, evaluate, &"supervisor".into())
        .await
        .unwrap();

    let actual = stored_completion_outcome(&control_db_path, request_id);
    assert_eq!(actual, expected["output"]);
    if cancel_before_evaluation {
        assert_eq!(actual["status"], pi_js_compat::js_json!("cancelled"));
        assert!(actual["mailbox"].as_array().unwrap().is_empty());
    } else {
        let is_answer = expected_kind == pi_js_compat::js_json!("answer");
        let escalated = kind == SupervisorRequestKind::Question && !is_answer;
        let expected_status = if escalated { "escalated" } else { "completed" };
        assert_eq!(actual["status"], pi_js_compat::js_json!(expected_status));
        assert_eq!(actual["response"]["kind"], expected_kind);
        if is_answer {
            assert_eq!(actual["response"]["answeredBy"], pi_js_compat::js_json!("supervisor"));
        }
        if let Some(error) = evaluation_error {
            assert_eq!(actual["response"]["reason"], pi_js_compat::js_json!(error));
        }
        assert_eq!(
            actual["mailbox"].as_array().unwrap().len(),
            usize::from(include_reply_route)
        );
    }
}

#[tokio::test]
async fn request_evaluation_completes_and_routes_replies_like_current_typescript() {
    let mut source = oracle::TsOracle::spawn(
        "supervisor-request-evaluation-oracle.ts",
        "packages/coding-agent/src/supervisor/request-evaluation.ts",
    );
    let response = pi_js_compat::js_json!({
        "kind": "continue",
        "instructions": "The evidence shows one gap.",
        "reason": "missing proof",
    });
    compare_completion_case(&mut source, CompletionCase::goal_idle(response.clone())).await;
    compare_completion_case(
        &mut source,
        CompletionCase {
            evaluation_error: Some("fixture evaluation failed"),
            ..CompletionCase::goal_idle(JsValue::Null)
        },
    )
    .await;
    compare_completion_case(
        &mut source,
        CompletionCase {
            include_reply_route: false,
            ..CompletionCase::goal_idle(response.clone())
        },
    )
    .await;
    compare_completion_case(
        &mut source,
        CompletionCase {
            cancel_before_evaluation: true,
            ..CompletionCase::goal_idle(response)
        },
    )
    .await;
    // A model answer is completed and marked answeredBy supervisor; an escalation stays open
    // as `escalated` and still replies to the asking runtime.
    let answer = pi_js_compat::js_json!({
        "kind": "answer",
        "answers": {"Which runner?": {"answer": "vitest", "reason": "The repo uses it."}},
    });
    compare_completion_case(&mut source, CompletionCase::question(answer)).await;
    let escalate = pi_js_compat::js_json!({"kind": "escalate", "reason": "Only the user knows."});
    compare_completion_case(&mut source, CompletionCase::question(escalate)).await;
}
