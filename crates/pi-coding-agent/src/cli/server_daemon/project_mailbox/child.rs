//! Scoped mail enters the same host outbox as explicit project mail.
use super::*;
use crate::core::host_relay_store::PROJECT_CHILD_RELAY_AGENT;
use crate::core::session_control_db::remote_question_answer_id;
use pi_js_compat::js_format;

pub(super) async fn send(state: &ServerState, sender: JsString, payload: &JsValue) -> io::Result<JsValue> {
    let host = remote_host(&payload["toHost"])?;
    let recipient = text(payload, "recipientSessionId")?;
    let input = prepare_child_outbox_entry(host.clone(), sender, recipient, &payload["childMessage"])?;
    if input.kind != RuntimeMailboxMessageKind::Reply {
        crate::cli::server_relay::check_remote_session(state, &host, &input.recipient.session_id, false).await?;
    }
    enqueue_stored_runtime_mailbox_message(control_db_path().map_err(io::Error::other)?, &input)
        .map_err(io::Error::other)?;
    Ok(JsValue::Null)
}

fn prepare_child_outbox_entry(
    host: JsString,
    sender: JsString,
    recipient: JsString,
    message: &JsValue,
) -> io::Result<EnqueueStoredRuntimeMailboxMessageInput> {
    let (kind, message_id, data) = validate_child_message(message)?;
    let store_ref = RuntimeMailboxStoreRef {
        session_path: js_format!("project-child:{}/{}", sender, recipient),
        message_id,
    };
    Ok(EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(host),
        recipient: RuntimeMailboxAddress {
            agent_id: Some(PROJECT_CHILD_RELAY_AGENT.into()),
            session_id: recipient,
        },
        sender: RuntimeMailboxAddress {
            agent_id: None,
            session_id: sender,
        },
        kind,
        store_ref,
        message: data,
        updated_at: None,
    })
}

fn validate_child_message(message: &JsValue) -> io::Result<(RuntimeMailboxMessageKind, JsString, JsValue)> {
    let kind: RuntimeMailboxMessageKind = js_json::from_value(&message["kind"]).map_err(io::Error::other)?;
    let from = text(message, "fromAgentId")?;
    let to = text(message, "toAgentId")?;
    let body = text(message, "body")?;
    let id = text(message, "id")?;
    let message_id = match kind {
        RuntimeMailboxMessageKind::Reply => {
            validate_answer(&to, &id, &body)?;
            id
        }
        RuntimeMailboxMessageKind::Message | RuntimeMailboxMessageKind::Steer => js_format!("project-child:{}", id),
        _ => return Err(io::Error::other("Unsupported remote child mailbox kind")),
    };
    if !message["fileRefs"].is_null() && !message["fileRefs"].as_array().is_some_and(Vec::is_empty) {
        return Err(io::Error::other("Project mailbox messages cannot include files."));
    }
    // Do not copy routing fields or protocol metadata supplied by the project.
    let mut data = pi_js_compat::js_json!({
        "id":message_id,"kind":kind,"status":"pending","fromAgentId":from,"toAgentId":to,"body":body,
    });
    for field in ["threadId", "targetCheckpoint"] {
        if let Some(value) = message[field].as_string() {
            data[field] = JsValue::String(value.clone());
        }
    }
    Ok((kind, message_id, data))
}

fn validate_answer(agent: &JsString, id: &JsString, body: &JsString) -> io::Result<()> {
    let answer = js_json::parse_lossless(body).map_err(io::Error::other)?;
    let request = text(&answer, "requestId")?;
    let question_id = js_format!("ask_questions:{}:{}", agent, request);
    let expected_ids = [true, false].map(|blocking| remote_question_answer_id(&question_id, blocking));
    if answer["type"]
        .as_string()
        .is_none_or(|tag| tag != "ask_questions_answer")
        || !expected_ids.contains(id)
    {
        return Err(io::Error::other("Invalid remote child answer"));
    }
    Ok(())
}

fn text(value: &JsValue, field: &str) -> io::Result<JsString> {
    value[field]
        .as_string()
        .filter(|text| !text.trim().is_empty())
        .cloned()
        .ok_or_else(|| io::Error::other(format!("Missing {field}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::host_relay_store::{ack_relay_mailbox, import_relay_mailbox, next_relay_mailbox};
    use crate::core::session_control_db::{
        WritableSessionMetadata, list_runtime_mailbox_messages, write_session_metadata,
    };
    use pi_js_compat::js_json;

    fn seed_child(db: &JsString) {
        let now = crate::utils::iso_time::now_iso_string();
        let metadata: WritableSessionMetadata = js_json::from_value(&js_json!({
            "sessionPath":"/child.jsonl","id":"child","cwd":"/work","parentSessionPath":"pi-host://origin/owner/agent_1",
            "isSubagent":true,"createdAt":now,"modifiedAt":now,"messageCount":2,"firstMessage":"start",
        })).unwrap();
        write_session_metadata(db, &metadata).unwrap();
    }

    #[test]
    fn project_cannot_steer_another_sessions_remote_child() {
        let dir = tempfile::tempdir().unwrap();
        let origin: JsString = dir.path().join("origin.sqlite").to_str().unwrap().into();
        let target: JsString = dir.path().join("target.sqlite").to_str().unwrap().into();
        seed_child(&target);
        let data = js_json!({"id":"steer-1","kind":"steer","fromAgentId":"supervisor","toAgentId":"agent_1",
            "body":"unrelated steering","senderSessionId":"owner","senderHost":"origin"});
        let input = prepare_child_outbox_entry("target".into(), "other-project".into(), "child".into(), &data).unwrap();
        enqueue_stored_runtime_mailbox_message(&origin, &input).unwrap();
        let relay = next_relay_mailbox(&origin, &"target".into(), None).unwrap().unwrap();
        import_relay_mailbox(&target, &"origin".into(), &relay, &"target".into()).unwrap();
        let rows = list_runtime_mailbox_messages(target).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].recipient.session_id, "other-project");
        assert!(rows[0].body.contains("is not a remote child"));
    }

    #[test]
    fn answer_retry_after_relay_ack_does_not_redeliver() {
        let dir = tempfile::tempdir().unwrap();
        let origin: JsString = dir.path().join("origin.sqlite").to_str().unwrap().into();
        let target: JsString = dir.path().join("target.sqlite").to_str().unwrap().into();
        let hub: JsString = dir.path().join("hub.sqlite").to_str().unwrap().into();
        let (origin_id, hub_id, target_id) = ("origin".into(), "hub".into(), JsString::from("target"));
        seed_child(&target);
        let answer = js_json!({"type":"ask_questions_answer","requestId":"q1","answers":{"Q":"A"}});
        let id = remote_question_answer_id(&"ask_questions:agent_1:q1".into(), true);
        let data = js_json!({"id":id,"kind":"reply","fromAgentId":"agent_2","toAgentId":"agent_1",
            "body":js_json::stringify_lossless(&answer)});
        let input = prepare_child_outbox_entry(target_id.clone(), "owner".into(), "child".into(), &data).unwrap();
        let row = enqueue_stored_runtime_mailbox_message(&origin, &input).unwrap();
        let relay = next_relay_mailbox(&origin, &hub_id, Some(&origin_id)).unwrap().unwrap();
        assert_eq!(enqueue_stored_runtime_mailbox_message(&origin, &input).unwrap(), row);
        import_relay_mailbox(&hub, &origin_id, &relay, &hub_id).unwrap();
        ack_relay_mailbox(&origin, &relay).unwrap();
        let forwarded = next_relay_mailbox(&hub, &target_id, None).unwrap().unwrap();
        import_relay_mailbox(&target, &hub_id, &forwarded, &target_id).unwrap();
        // The private question can still be open if the project died before the pipe response.
        assert_eq!(enqueue_stored_runtime_mailbox_message(&origin, &input).unwrap(), row);
        assert!(
            next_relay_mailbox(&origin, &hub_id, Some(&origin_id))
                .unwrap()
                .is_none()
        );
        let received = list_runtime_mailbox_messages(target).unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].recipient.agent_id, None);
        assert_eq!(received[0].store_ref.message_id, id);
    }
}
