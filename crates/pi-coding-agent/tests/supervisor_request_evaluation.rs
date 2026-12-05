use pi_coding_agent_tools::core::session_control_db::{
    SupervisorRequest, SupervisorRequestKind, SupervisorRequestStatus,
};
use pi_js_compat::js_json::JsObject;

#[path = "supervisor_request_evaluation/completion.rs"]
mod completion;
#[path = "supervisor_request_evaluation/provider.rs"]
mod provider;
#[path = "supervisor_request_evaluation/veto.rs"]
mod veto;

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
