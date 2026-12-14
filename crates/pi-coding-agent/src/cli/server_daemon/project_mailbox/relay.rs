//! The relay commits to the host inbox first. Drain it once at registration and on each import.
use super::*;
use crate::cli::server_command::SharedWorker;
use crate::core::session_control_db::{consume_runtime_mailbox_message_by_store_ref, read_pending_relay_text};
use tokio::sync::mpsc;

pub(crate) fn start_inbox(target: &SharedWorker, id: &JsString) {
    let mut worker = target.lock().expect("worker lock");
    if !worker.project_worker || worker.tool_session {
        return;
    }
    let (wake, mut wakes) = mpsc::channel(1);
    worker.project_inbox = Some(wake);
    let weak = Arc::downgrade(target);
    let id = id.clone();
    tokio::spawn(async move {
        loop {
            let Some(target) = weak.upgrade() else { break };
            if let Err(error) = drain(&target, &id).await {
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

async fn drain(target: &SharedWorker, id: &JsString) -> io::Result<()> {
    let db = control_db_path().map_err(io::Error::other)?;
    for input in read_pending_relay_text(&db, id).map_err(io::Error::other)? {
        host::deliver(target, pi_js_compat::js_json!({"relayed": &input})).await?;
        consume_runtime_mailbox_message_by_store_ref(&db, &input.store_ref).map_err(io::Error::other)?;
    }
    Ok(())
}

pub(super) fn receive(id: &JsString, value: &JsValue) -> io::Result<()> {
    let input: EnqueueStoredRuntimeMailboxMessageInput = js_json::from_value(value).map_err(io::Error::other)?;
    if input.recipient.session_id != *id || input.recipient.agent_id.is_some() || input.recipient_host.is_some() {
        return Err(io::Error::other("Wrong project mailbox address"));
    }
    let db = control_db_path().map_err(io::Error::other)?;
    enqueue_stored_runtime_mailbox_message(db, &input).map_err(io::Error::other)?;
    Ok(())
}
