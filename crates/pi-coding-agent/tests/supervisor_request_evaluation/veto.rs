use super::supervisor_request;
use pi_coding_agent_tools::core::session_control_db::SupervisorRequestKind;
use pi_coding_agent_tools::supervisor::request_evaluation::{
    SupervisorFeedbackSender, SupervisorInstructionEvaluator, apply_supervisor_instruction_veto,
    create_supervisor_instruction_reviewer,
};
use pi_js_compat::{
    abort::AbortController,
    js_json as json,
    js_json::{JsString, JsValue},
};
use std::sync::{Arc, Mutex};

const GENERIC: &str =
    "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.";
const INSTRUCTION: &str = "A remaining evidence gap needs review.";

fn continuation(instructions: &str) -> JsValue {
    json!({"kind":"continue","instructions":instructions,"reason":"local gap"})
}

struct VetoOutcome {
    response: Result<JsValue, JsString>,
    reviewed: Vec<JsString>,
    feedback: Vec<JsValue>,
}

async fn run_veto(
    kind: SupervisorRequestKind,
    response: JsValue,
    decision: Result<Option<JsValue>, JsString>,
    abort: bool,
    feedback_fails: bool,
) -> VetoOutcome {
    let controller = AbortController::new();
    let reviewed = Arc::new(Mutex::new(Vec::new()));
    let evaluator: SupervisorInstructionEvaluator = {
        let reviewed = reviewed.clone();
        let controller = controller.clone();
        Arc::new(move |instructions, _| {
            reviewed.lock().unwrap().push(instructions);
            let decision = decision.clone();
            let controller = controller.clone();
            Box::pin(async move {
                if abort {
                    controller.abort(None);
                }
                decision
            })
        })
    };
    let feedback = Arc::new(Mutex::new(Vec::new()));
    let sender: SupervisorFeedbackSender = {
        let feedback = feedback.clone();
        Arc::new(move |message| {
            feedback.lock().unwrap().push(json::to_value(&message).unwrap());
            Some(Box::pin(async move {
                if feedback_fails {
                    Err("feedback failed".into())
                } else {
                    Ok(())
                }
            }))
        })
    };
    let result = apply_supervisor_instruction_veto(
        &supervisor_request(kind),
        response,
        &sender,
        &create_supervisor_instruction_reviewer(evaluator),
        controller.signal(),
    )
    .await;
    let reviewed = reviewed.lock().unwrap().clone();
    let feedback = feedback.lock().unwrap().clone();
    VetoOutcome {
        response: result,
        reviewed,
        feedback,
    }
}

#[tokio::test]
async fn veto_checks_only_nongeneric_goal_continuations() {
    use SupervisorRequestKind::*;
    for kind in [GoalIdleReview, GoalCompletionReview] {
        let outcome = run_veto(kind, continuation(INSTRUCTION), Ok(Some(json!("ACCEPT"))), false, false).await;
        assert_eq!(outcome.response.unwrap(), continuation(INSTRUCTION));
        assert_eq!(outcome.reviewed, vec![JsString::from(INSTRUCTION)]);
        assert!(outcome.feedback.is_empty());
        for raw in [
            continuation(GENERIC),
            json!({"kind":"complete","reason":"finished"}),
            json!({"kind":"wait","reason":"pending"}),
            json!({"kind":"pause","reason":"blocked"}),
        ] {
            let outcome = run_veto(
                kind,
                raw.clone(),
                Ok(Some(json!("REJECT_TASK_ASSIGNMENT"))),
                false,
                false,
            )
            .await;
            assert_eq!(outcome.response.unwrap(), raw);
            assert!(outcome.reviewed.is_empty());
            assert!(outcome.feedback.is_empty());
        }
    }
    for kind in [GoalSetReview, SupervisorAdvisory, Question, ApprovalReview] {
        let raw = continuation(INSTRUCTION);
        let outcome = run_veto(
            kind,
            raw.clone(),
            Ok(Some(json!("REJECT_TASK_ASSIGNMENT"))),
            false,
            false,
        )
        .await;
        assert_eq!(outcome.response.unwrap(), raw);
        assert!(outcome.reviewed.is_empty());
        assert!(outcome.feedback.is_empty());
    }
}

#[tokio::test]
async fn veto_replaces_rejected_invalid_and_failed_reviews_with_generic_instruction() {
    use SupervisorRequestKind::GoalCompletionReview;
    let cases = [
        (
            Ok(Some(json!("REJECT_TASK_ASSIGNMENT"))),
            "Policy rejection: task_assignment. Automatic goal reviews must not assign a tactical task.",
            json!({"reason":"reject_task_assignment"}),
        ),
        (
            Ok(Some(json!(" ACCEPT"))),
            "Policy gate failure: invalid_response. Non-generic instructions were suppressed.",
            json!({"failure":"invalid_response"}),
        ),
        (
            Err("private provider failure".into()),
            "Policy gate failure: evaluation_error. Non-generic instructions were suppressed.",
            json!({"failure":"evaluation_error"}),
        ),
    ];
    for (decision, content, details) in cases {
        let outcome = run_veto(GoalCompletionReview, continuation(INSTRUCTION), decision, false, false).await;
        assert_eq!(outcome.response.unwrap(), continuation(GENERIC));
        assert_eq!(outcome.reviewed, vec![JsString::from(INSTRUCTION)]);
        assert_eq!(
            outcome.feedback,
            vec![
                json!({"customType":"supervisor_policy_feedback","content":content,"display":false,"details":details})
            ]
        );
    }
}

#[tokio::test]
async fn veto_propagates_abort_and_feedback_errors_without_retrying() {
    use SupervisorRequestKind::GoalIdleReview;
    for (decision, expected) in [
        (Err("review cancelled".into()), "review cancelled"),
        (Ok(Some(json!("ACCEPT"))), "Supervisor instruction review aborted"),
    ] {
        let outcome = run_veto(GoalIdleReview, continuation(INSTRUCTION), decision, true, false).await;
        assert_eq!(outcome.response.unwrap_err(), expected);
        assert_eq!(outcome.reviewed, vec![JsString::from(INSTRUCTION)]);
        assert!(outcome.feedback.is_empty());
    }
    let outcome = run_veto(
        GoalIdleReview,
        continuation(INSTRUCTION),
        Ok(Some(json!("REJECT_TASK_ASSIGNMENT"))),
        false,
        true,
    )
    .await;
    assert_eq!(outcome.response.unwrap_err(), "feedback failed");
    assert_eq!(outcome.reviewed, vec![JsString::from(INSTRUCTION)]);
    assert_eq!(outcome.feedback.len(), 1);
}
