//! The relay commits to the host inbox first. Drain it once at registration and on each import.
use super::*;
use crate::cli::server_command::SharedWorker;
use crate::core::host_relay_store::{RelayedMail, queue_parent_request_refusal};
use crate::core::session_control_db::{
    consume_runtime_mailbox_message_by_store_ref, enqueue_project_parent_request, is_relay_parent_request,
    is_remote_job_notice, read_pending_relay_text, route_remote_parent_request,
};
use tokio::sync::mpsc;

pub(crate) fn start_inbox_at(target: &SharedWorker, id: &JsString, db: JsString) {
    let mut worker = target.lock().expect("worker lock");
    let (wake, mut wakes) = mpsc::channel(1);
    worker.project_inbox = Some(wake);
    let weak = Arc::downgrade(target);
    let id = id.clone();
    tokio::spawn(async move {
        loop {
            let Some(target) = weak.upgrade() else { break };
            if let Err(error) = drain(&target, &id, &db).await {
                eprintln!("Project inbox {}: {error}", id.to_utf8_lossy());
            }
            drop(target);
            if wakes.recv().await.is_none() {
                break;
            }
        }
    });
}

pub(crate) fn wake_inbox(state: &ServerState, id: &JsString) -> bool {
    let workers = state.workers.lock().expect("workers lock");
    let Some(target) = workers.get(id) else { return false };
    let worker = target.lock().expect("worker lock");
    let Some(wake) = &worker.project_inbox else {
        return false;
    };
    // One outstanding wake covers every pending row for this main.
    live_main(&worker, id) && !matches!(wake.try_send(()), Err(mpsc::error::TrySendError::Closed(())))
}

async fn drain(target: &SharedWorker, id: &JsString, db: &JsString) -> io::Result<()> {
    for input in read_pending_relay_text(db, id).map_err(io::Error::other)? {
        // A failed delivery keeps the row for the next drain; only the worker's routing can refuse it.
        if let Some(reason) = host::deliver(target, pi_js_compat::js_json!({"relayed": &input})).await? {
            refuse_parent_request(db, &input, &reason)?;
        }
        consume_runtime_mailbox_message_by_store_ref(db, &input.store_ref).map_err(io::Error::other)?;
    }
    Ok(())
}

/// A parent request the project worker cannot route is dropped, and its remote sender is told why.
fn refuse_parent_request(
    db: &JsString,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
    reason: &JsString,
) -> io::Result<()> {
    let sender_host = input.message["senderHost"].as_string().cloned().unwrap_or_default();
    let mail = RelayedMail {
        sender_host: &sender_host,
        store_ref: &input.store_ref,
        recipient: &input.recipient,
        sender: &input.sender,
    };
    let host = pi_coding_agent_base::server_wire::server_host_id();
    queue_parent_request_refusal(db, &host, &mail, &input.message, reason).map_err(io::Error::other)
}

/// A sub-agent of the project gets only the results of its own remote calls from the host.
fn is_mail_for_project(id: &JsString, input: &EnqueueStoredRuntimeMailboxMessageInput) -> bool {
    input.recipient.session_id == *id
        && input.recipient_host.is_none()
        && (input.recipient.agent_id.is_none() || is_remote_job_notice(&input.message))
}

pub(super) fn receive(
    id: &JsString,
    value: &JsValue,
    is_accepted: &RuntimeMailboxAcceptanceCheck,
) -> io::Result<Option<JsString>> {
    let mut input: EnqueueStoredRuntimeMailboxMessageInput = js_json::from_value(value).map_err(io::Error::other)?;
    if !is_mail_for_project(id, &input) {
        return Err(io::Error::other("Wrong project mailbox address"));
    }
    // The host sends a message again when it could not delete its own copy after the first transfer.
    if is_accepted(&input.store_ref).map_err(io::Error::other)? {
        return Ok(None);
    }
    let db = control_db_path().map_err(io::Error::other)?;
    if !is_relay_parent_request(&input.message) {
        enqueue_stored_runtime_mailbox_message(db, &input).map_err(io::Error::other)?;
        return Ok(None);
    }
    let routed = route_remote_parent_request(&db, &mut input.recipient, &input.sender, &mut input.message)
        .map_err(io::Error::other)?;
    match routed {
        Ok(parent_store) => {
            enqueue_project_parent_request(&db, &parent_store, &input).map_err(io::Error::other)?;
            Ok(None)
        }
        Err(reason) => Ok(Some(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(agent: Option<&str>, id: &str, kind: RuntimeMailboxMessageKind) -> EnqueueStoredRuntimeMailboxMessageInput {
        EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: RuntimeMailboxAddress {
                session_id: "pilot".into(),
                agent_id: agent.map(Into::into),
            },
            sender: RuntimeMailboxAddress {
                session_id: "peer".into(),
                agent_id: None,
            },
            kind,
            store_ref: crate::core::session_control_db::RuntimeMailboxStoreRef {
                session_path: "/job.jsonl".into(),
                message_id: id.into(),
            },
            message: pi_js_compat::js_json!({"id": id, "kind": kind}),
            updated_at: None,
        }
    }

    #[test]
    fn a_sub_agent_of_the_project_gets_only_its_remote_job_notices() {
        use RuntimeMailboxMessageKind::{Message, System};
        let project = "pilot".into();
        let job = "remote-job:target:job:1:completed";
        assert!(is_mail_for_project(&project, &mail(None, "message_1", Message)));
        assert!(is_mail_for_project(&project, &mail(Some("agent_7"), job, System)));
        assert!(!is_mail_for_project(
            &project,
            &mail(Some("agent_7"), "message_1", Message)
        ));
        assert!(!is_mail_for_project(
            &"other".into(),
            &mail(Some("agent_7"), job, System)
        ));
    }
}
