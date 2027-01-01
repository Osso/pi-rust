//! Completion mail for a detached job that a tool session ran for an agent on another host.

use super::*;
use crate::core::session_control_db::session_roots::RemoteAgentRef;
use pi_coding_agent_base::server_wire::server_host_id;

/// A system mail for `caller`'s host that names the job, its outcome and where its output is.
pub(super) fn build_remote_job_notice_input(
    notice: &DetachedJobTerminalNotice<'_>,
    caller: &RemoteAgentRef<'_>,
) -> EnqueueStoredRuntimeMailboxMessageInput {
    let host = server_host_id();
    // The id must not start with `terminal:`; that prefix marks local lifecycle notifications.
    let message_id = js_format!(
        "remote-job:{}:{}:{}:{}",
        host,
        notice.agent_id,
        notice.terminal_revision.to_string(),
        notice.event_kind
    );
    let message = pi_js_compat::js_json!({
        "body": remote_job_notice_body(notice, &host),
        "createdAt": notice.terminal_at,
        "fromAgentId": notice.agent_id,
        "id": message_id,
        "kind": "system",
        "status": "pending",
        "toAgentId": caller.agent,
        "updatedAt": notice.terminal_at,
    });
    EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(caller.host.into()),
        kind: RuntimeMailboxMessageKind::System,
        message,
        recipient: RuntimeMailboxAddress {
            agent_id: (caller.agent != "main").then(|| caller.agent.into()),
            session_id: caller.session.into(),
        },
        sender: RuntimeMailboxAddress {
            agent_id: Some(notice.agent_id.clone()),
            session_id: notice.owner.session_id.clone(),
        },
        store_ref: super::super::RuntimeMailboxStoreRef {
            message_id,
            session_path: notice.session_path.clone(),
        },
        updated_at: Some(encode_node_utf8(notice.terminal_at)),
    }
}

fn remote_job_notice_body(notice: &DetachedJobTerminalNotice<'_>, host: &JsString) -> JsString {
    let status = super::detached_job_status(notice.event_kind);
    let finished = js_format!("Background job {} on {} finished ({}).", notice.agent_id, host, status);
    let mut body = match notice.output_path() {
        Some(path) => js_format!("{} Output: {} on {}; read it with host={}.", finished, path, host, host),
        None => finished,
    };
    if let Some(notes) = notice.refusal_notes {
        body.push_str(notes);
    }
    body
}
