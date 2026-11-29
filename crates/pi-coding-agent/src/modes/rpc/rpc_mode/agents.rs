use std::path::Path;

use pi_ai::request::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};

use crate::core::multi_agent_store::AgentSnapshot;
use crate::core::session_manager::SessionManager;
use crate::core::session_transcript::read_session_transcript_path;

use super::{RpcAgentControls, input};

pub(super) async fn dispatch_agent_command(
    controls: Option<&RpcAgentControls>,
    session_id: &JsString,
    session_dir: &JsString,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    let Some(controls) = controls else {
        return Ok(Some(error_response(
            command,
            "Agents are unavailable in this session (started with --no-supervisor)".into(),
        )));
    };

    let response = match tag {
        "get_agents" => list_agents_response(command, controls)?,
        "get_agent_messages" => list_agent_messages_response(command, controls, session_dir)?,
        "steer_agent" => steer_agent(command, controls, session_id).await,
        _ => return Ok(None),
    };
    Ok(Some(response))
}

fn list_agents_response(command: &JsValue, controls: &RpcAgentControls) -> Result<JsValue, CallbackError> {
    let agents = serialize(&controls.store.list_agents())?;
    Ok(success_response(
        command,
        Some(pi_js_compat::js_json!({"agents":agents})),
    ))
}

fn list_agent_messages_response(
    command: &JsValue,
    controls: &RpcAgentControls,
    session_dir: &JsString,
) -> Result<JsValue, CallbackError> {
    let agent_id: JsString = super::input::core_field(command, "agentId", "get_agent_messages.agentId", "a string")?;
    let Some(agent) = controls.store.get_agent(&agent_id) else {
        return Ok(error_response(command, JsString::from("Unknown agent: ") + &agent_id));
    };
    let messages = read_agent_messages(&agent, session_dir)?;
    let messages = serialize(&messages)?;
    Ok(success_response(
        command,
        Some(pi_js_compat::js_json!({"messages":messages})),
    ))
}

async fn steer_agent(command: &JsValue, controls: &RpcAgentControls, session_id: &JsString) -> JsValue {
    let agent_id: JsString = match super::input::core_field(command, "agentId", "steer_agent.agentId", "a string") {
        Ok(agent_id) => agent_id,
        Err(error) => return error_response(command, error.message.clone()),
    };
    let message = match command.get("message") {
        Some(JsValue::String(message)) if !message.trim().is_empty() => message,
        _ => return error_response(command, "message must be a non-empty string".into()),
    };
    let Some(steer) = controls.steer_multi_agent.as_ref() else {
        return error_response(command, "Agent steering is unavailable".into());
    };
    match steer(agent_id, message.clone(), session_id.clone()).await {
        Ok(()) => success_response(command, None),
        Err(error) => error_response(command, error),
    }
}

fn success_response(command: &JsValue, data: Option<JsValue>) -> JsValue {
    input::response(
        command.get("id").cloned(),
        command.get("type").cloned(),
        true,
        data.map(|data| ("data", data)),
    )
}

fn error_response(command: &JsValue, message: JsString) -> JsValue {
    input::response(
        command.get("id").cloned(),
        command.get("type").cloned(),
        false,
        Some(("error", JsValue::String(message))),
    )
}

fn serialize(value: &impl serde::Serialize) -> Result<JsValue, CallbackError> {
    pi_js_compat::js_json::to_value(value).map_err(|error| CallbackError::from(error.to_string()))
}

fn read_agent_messages(
    agent: &AgentSnapshot,
    session_dir: &JsString,
) -> Result<Vec<pi_agent_core::agent::AgentMessage>, CallbackError> {
    let Some(path) = agent
        .transcript
        .as_ref()
        .and_then(|transcript| transcript.path.as_ref())
    else {
        return Ok(Vec::new());
    };
    let path = read_session_transcript_path(path);
    if !Path::new(&encode_node_utf8(&path)).exists() {
        return Ok(Vec::new());
    }
    let manager = SessionManager::open_read_only(&path, Some(session_dir))?;
    Ok(manager.build_session_context().messages)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pi_js_compat::js_json::JsObject;

    use super::*;
    use crate::core::multi_agent_store::{AgentLifecycle, AgentPermission, AgentTranscriptMetadata, MultiAgentStore};
    use crate::modes::interactive::interactive_mode::SteerMultiAgent;

    fn agent_snapshot(id: JsString) -> AgentSnapshot {
        AgentSnapshot {
            key_order: Vec::new(),
            copy_extras: Vec::new(),
            id,
            parent_id: Some("root".into()),
            display_name: "helper".into(),
            agent_type: "helper".into(),
            origin: None,
            lifecycle: AgentLifecycle::Running,
            revision: 1,
            created_at: "2026-11-27T00:00:00.000Z".into(),
            updated_at: "2026-11-27T00:00:00.000Z".into(),
            cwd: "/repo".into(),
            worktree: None,
            model: None,
            account: None,
            permission: AgentPermission {
                policy: "on-request".into(),
                inherited_from: None,
                narrowed: true,
            },
            slot: None,
            transcript: None,
            event_stream: None,
            worker: None,
            detached: None,
            current_activity: None,
            last_activity: None,
            result: None,
            error: None,
            extra: JsObject::new(),
        }
    }

    #[tokio::test]
    async fn agent_commands_list_transcripts_and_route_steering() {
        let root = tempfile::tempdir().expect("temporary root");
        let cwd = JsString::from(root.path().join("cwd").display().to_string());
        let session_dir = JsString::from(root.path().join("sessions").display().to_string());
        let transcript_path = write_child_transcript(&cwd, &session_dir);

        let store = Arc::new(MultiAgentStore::new(Default::default()));
        let id = store
            .allocate_agent_id_for_lifecycle_coordinator("helper")
            .expect("agent id");
        store
            .publish_lifecycle_coordinator_snapshot(&agent_snapshot(id.clone()))
            .expect("publish snapshot");
        store
            .update_agent_transcript(
                &id,
                &AgentTranscriptMetadata {
                    path: Some(transcript_path),
                    session_id: "child-session".into(),
                    host: None,
                },
            )
            .expect("set child transcript");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&calls);
        let steer: SteerMultiAgent = Arc::new(move |agent_id, message, session_id| {
            let observed = Arc::clone(&observed);
            Box::pin(async move {
                observed.lock().unwrap().push((agent_id, message, session_id));
                Ok(())
            })
        });
        let controls = RpcAgentControls {
            store,
            steer_multi_agent: Some(steer),
            wake_wait_agents_after_steering: None,
        };
        let session_id = JsString::from("main-session");

        let listed = dispatch_agent_command(
            Some(&controls),
            &session_id,
            &session_dir,
            &pi_js_compat::js_json!({"id":"list","type":"get_agents"}),
            "get_agents",
        )
        .await
        .expect("list command")
        .expect("response");
        assert_eq!(listed["success"], JsValue::Bool(true));
        assert_eq!(listed["data"]["agents"][0]["id"], JsValue::String(id.clone()));
        assert_eq!(
            listed["data"]["agents"][0]["displayName"],
            JsValue::String("helper".into())
        );

        let messages = dispatch_agent_command(
            Some(&controls),
            &session_id,
            &session_dir,
            &pi_js_compat::js_json!({"id":"messages","type":"get_agent_messages","agentId":id.clone()}),
            "get_agent_messages",
        )
        .await
        .expect("messages command")
        .expect("response");
        assert_eq!(messages["success"], JsValue::Bool(true));
        assert_eq!(messages["data"]["messages"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            messages["data"]["messages"][0]["content"],
            JsValue::String("Read the child transcript".into())
        );

        let steered = dispatch_agent_command(
            Some(&controls),
            &session_id,
            &session_dir,
            &pi_js_compat::js_json!({"id":"steer","type":"steer_agent","agentId":id.clone(),"message":"  hello  "}),
            "steer_agent",
        )
        .await
        .expect("steer command")
        .expect("response");
        assert_eq!(steered["success"], JsValue::Bool(true));
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(id.clone(), JsString::from("  hello  "), session_id)]
        );

        let missing = dispatch_agent_command(
            Some(&controls),
            &"main-session".into(),
            &session_dir,
            &pi_js_compat::js_json!({"id":"missing","type":"get_agent_messages","agentId":"absent"}),
            "get_agent_messages",
        )
        .await
        .expect("missing command")
        .expect("response");
        assert_eq!(
            pi_js_compat::js_json::to_value(&missing).unwrap(),
            pi_js_compat::js_json!({"id":"missing","type":"response","command":"get_agent_messages","success":false,"error":"Unknown agent: absent"})
        );
    }
    fn write_child_transcript(cwd: &JsString, session_dir: &JsString) -> JsString {
        std::fs::create_dir_all(encode_node_utf8(cwd)).expect("cwd directory");
        std::fs::create_dir_all(encode_node_utf8(session_dir)).expect("session directory");
        let mut transcript = SessionManager::create(cwd, Some(session_dir), None).expect("child transcript");
        let message = serde_json::from_value(serde_json::json!({
            "role":"user",
            "content":"Read the child transcript",
            "timestamp":1
        }))
        .expect("user message");
        transcript.append_message(message).expect("append transcript message");
        transcript.persist_for_recovery().expect("persist transcript");
        transcript.get_session_file().expect("transcript path").clone()
    }
}
