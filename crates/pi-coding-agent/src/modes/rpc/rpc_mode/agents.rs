use pi_ai::request::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_fs::exists_sync;

use std::sync::Arc;

use crate::bundled_extensions::agents_core::shared::ChildAgentSession;
use crate::core::multi_agent_store::AgentSnapshot;
use crate::core::session_manager::SessionManager;
use crate::core::session_transcript::read_session_transcript_path;
use crate::core::tool_detach_registry::ToolCallDetach;

use super::RpcAgentControls;
use super::input::{self, error_response, serialize};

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
        "detach_agent_tool" => detach_agent_tool(command, controls)?,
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
    let mut data = pi_js_compat::js_json!({"messages":serialize(&messages)?});
    let fields = data.as_object_mut().expect("data is an object");
    if let Some(job) = super::background_job::background_job_value(&agent) {
        fields.insert("backgroundJob".into(), job);
    }
    // Both come from the child's live runtime in this process; absent for finished, remote or unknown children.
    if let Some(child) = live_child(controls, &agent_id) {
        if let Some(usage) = child.context_usage() {
            fields.insert("contextUsage".into(), serialize(&usage)?);
        }
        let detachable = child.detachable_tool_call_ids();
        if !detachable.is_empty() {
            fields.insert("detachableToolCallIds".into(), serialize(&detachable)?);
        }
    }
    Ok(success_response(command, Some(data)))
}

fn live_child(controls: &RpcAgentControls, agent_id: &JsString) -> Option<Arc<dyn ChildAgentSession>> {
    controls
        .child_sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(agent_id)
        .cloned()
}

/// Detach exactly one running tool call of a live child; never the parent's or another call.
fn detach_agent_tool(command: &JsValue, controls: &RpcAgentControls) -> Result<JsValue, CallbackError> {
    let agent_id: JsString = super::input::core_field(command, "agentId", "detach_agent_tool.agentId", "a string")?;
    let tool_call_id: JsString =
        super::input::core_field(command, "toolCallId", "detach_agent_tool.toolCallId", "a string")?;
    if controls.store.get_agent(&agent_id).is_none() {
        return Ok(error_response(command, JsString::from("Unknown agent: ") + &agent_id));
    }
    let Some(child) = live_child(controls, &agent_id) else {
        return Ok(error_response(
            command,
            JsString::from("Agent has no live runtime in this session: ") + &agent_id,
        ));
    };
    Ok(match child.detach_tool_call(&tool_call_id)? {
        ToolCallDetach::Detached => success_response(command, None),
        ToolCallDetach::NotActive => error_response(
            command,
            JsString::from("No active detachable tool call: ") + &tool_call_id,
        ),
        ToolCallDetach::Declined => {
            error_response(command, JsString::from("Tool call did not detach: ") + &tool_call_id)
        }
    })
}

async fn steer_agent(command: &JsValue, controls: &RpcAgentControls, session_id: &JsString) -> JsValue {
    let agent_id: JsString = match super::input::core_field(command, "agentId", "steer_agent.agentId", "a string") {
        Ok(agent_id) => agent_id,
        Err(error) => return error_response(command, error.message),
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
    if !exists_sync(&path) {
        return Ok(Vec::new());
    }
    let manager = SessionManager::open_read_only(&path, Some(session_dir))?;
    Ok(manager.build_session_context().messages)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pi_js_compat::js_json::{JsObject, encode_node_utf8};

    use super::*;
    use crate::core::multi_agent_store::{AgentLifecycle, AgentPermission, AgentTranscriptMetadata, MultiAgentStore};
    use crate::core::tool_detach_registry::{ToolDetachHandle, ToolDetachRegistry};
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
            network_access: None,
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

    /// A store with one helper agent whose transcript holds one user message.
    fn store_with_transcript_child(root: &std::path::Path) -> (Arc<MultiAgentStore>, JsString, JsString) {
        let cwd = JsString::from(root.join("cwd").display().to_string());
        let session_dir = JsString::from(root.join("sessions").display().to_string());
        let transcript_path = write_child_transcript(&cwd, &session_dir);
        let store = Arc::new(MultiAgentStore::new(Default::default()));
        let id = store
            .allocate_agent_id_for_lifecycle_coordinator("helper")
            .expect("agent id");
        store
            .publish_lifecycle_coordinator_snapshot(&agent_snapshot(id.clone()))
            .expect("publish snapshot");
        let transcript = AgentTranscriptMetadata {
            path: Some(transcript_path),
            session_id: "child-session".into(),
            host: None,
        };
        store
            .update_agent_transcript(&id, &transcript)
            .expect("set child transcript");
        (store, id, session_dir)
    }

    #[tokio::test]
    async fn agent_messages_report_context_usage_only_from_a_live_child_runtime() {
        let root = tempfile::tempdir().expect("temporary root");
        let (store, id, session_dir) = store_with_transcript_child(root.path());
        let controls = RpcAgentControls {
            store,
            child_sessions: super::super::ChildSessions::default(),
            steer_multi_agent: None,
            wake_wait_agents_after_steering: None,
        };
        let request = pi_js_compat::js_json!({"id":"m","type":"get_agent_messages","agentId":id.clone()});
        let messages = |controls: &RpcAgentControls| {
            let controls = controls.clone();
            let (request, session_dir) = (request.clone(), session_dir.clone());
            async move {
                dispatch_agent_command(
                    Some(&controls),
                    &"main".into(),
                    &session_dir,
                    &request,
                    "get_agent_messages",
                )
                .await
                .expect("messages command")
                .expect("response")
            }
        };

        let without_runtime = messages(&controls).await;
        assert_eq!(without_runtime["data"]["messages"].as_array().map(Vec::len), Some(1));
        assert!(without_runtime["data"].get("contextUsage").is_none());

        controls.child_sessions.lock().unwrap().insert(id, Arc::new(LiveChild));
        let live = messages(&controls).await;
        assert_eq!(
            pi_js_compat::js_json::to_value(&live["data"]["contextUsage"]).unwrap(),
            pi_js_compat::js_json!({"tokens":4200,"contextWindow":200000,"percent":2.1})
        );
        assert_eq!(live["data"]["messages"].as_array().map(Vec::len), Some(1));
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
            child_sessions: super::super::ChildSessions::default(),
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
    /// A live child whose runtime reports a fixed context usage.
    struct LiveChild;

    impl crate::bundled_extensions::agents_core::shared::ChildAgentSession for LiveChild {
        fn messages(&self) -> Vec<Arc<pi_agent_core::agent::AgentMessage>> {
            Vec::new()
        }
        fn prompt(&self, _text: JsString, _expand: bool) -> pi_ai::request::BoxFuture<'static, Result<(), JsString>> {
            Box::pin(async { Ok(()) })
        }
        fn transcript(&self) -> Option<AgentTranscriptMetadata> {
            None
        }
        fn context_usage(&self) -> Option<crate::core::agent_session::ContextUsage> {
            Some(crate::core::agent_session::ContextUsage {
                tokens: 4200.0,
                context_window: 200_000.0,
                percent: 2.1,
            })
        }
    }

    /// A live child whose runtime owns a real detach registry.
    struct DetachableChild(Arc<ToolDetachRegistry>);

    impl crate::bundled_extensions::agents_core::shared::ChildAgentSession for DetachableChild {
        fn messages(&self) -> Vec<Arc<pi_agent_core::agent::AgentMessage>> {
            Vec::new()
        }
        fn prompt(&self, _text: JsString, _expand: bool) -> pi_ai::request::BoxFuture<'static, Result<(), JsString>> {
            Box::pin(async { Ok(()) })
        }
        fn transcript(&self) -> Option<AgentTranscriptMetadata> {
            None
        }
        fn detachable_tool_call_ids(&self) -> Vec<JsString> {
            self.0.running_tool_call_ids()
        }
        fn detach_tool_call(&self, tool_call_id: &JsString) -> Result<ToolCallDetach, CallbackError> {
            self.0.detach_tool_call(tool_call_id)
        }
    }

    /// A running tool call that counts detach requests and answers with `accepts`.
    struct RunningCall {
        id: Option<JsString>,
        accepts: bool,
        detaches: std::sync::atomic::AtomicUsize,
    }

    impl RunningCall {
        fn new(id: Option<&str>, accepts: bool) -> Arc<Self> {
            Arc::new(Self {
                id: id.map(JsString::from),
                accepts,
                detaches: std::sync::atomic::AtomicUsize::new(0),
            })
        }
        fn detach_count(&self) -> usize {
            self.detaches.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl ToolDetachHandle for RunningCall {
        fn detach(&self) -> Result<bool, CallbackError> {
            self.detaches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.accepts)
        }
        fn tool_call_id(&self) -> Option<JsString> {
            self.id.clone()
        }
    }

    async fn send(controls: &RpcAgentControls, session_dir: &JsString, request: JsValue) -> JsValue {
        let tag = if request.get("toolCallId").is_some() {
            "detach_agent_tool"
        } else {
            "get_agent_messages"
        };
        dispatch_agent_command(Some(controls), &"main".into(), session_dir, &request, tag)
            .await
            .expect("agent command")
            .expect("response")
    }

    fn controls_for(store: Arc<MultiAgentStore>) -> RpcAgentControls {
        RpcAgentControls {
            store,
            child_sessions: super::super::ChildSessions::default(),
            steer_multi_agent: None,
            wake_wait_agents_after_steering: None,
        }
    }

    #[tokio::test]
    async fn agent_messages_advertise_only_the_live_child_s_running_detachable_calls() {
        let root = tempfile::tempdir().expect("temporary root");
        let (store, id, session_dir) = store_with_transcript_child(root.path());
        let controls = controls_for(store);
        let request = pi_js_compat::js_json!({"id":"m","type":"get_agent_messages","agentId":id.clone()});
        let advertised = |response: &JsValue| response["data"].get("detachableToolCallIds").cloned();

        assert_eq!(advertised(&send(&controls, &session_dir, request.clone()).await), None);

        let registry = Arc::new(ToolDetachRegistry::new());
        controls
            .child_sessions
            .lock()
            .unwrap()
            .insert(id, Arc::new(DetachableChild(Arc::clone(&registry))));
        assert_eq!(advertised(&send(&controls, &session_dir, request.clone()).await), None);

        let first = registry.register(RunningCall::new(Some("call-a"), true));
        let _unbound = registry.register(RunningCall::new(None, true));
        let _second = registry.register(RunningCall::new(Some("call-b"), true));
        assert_eq!(
            advertised(&send(&controls, &session_dir, request.clone()).await),
            Some(pi_js_compat::js_json!(["call-a", "call-b"]))
        );

        drop(first);
        assert_eq!(
            advertised(&send(&controls, &session_dir, request).await),
            Some(pi_js_compat::js_json!(["call-b"]))
        );
    }

    #[tokio::test]
    async fn detach_agent_tool_detaches_exactly_the_named_live_call() {
        let root = tempfile::tempdir().expect("temporary root");
        let (store, id, session_dir) = store_with_transcript_child(root.path());
        let controls = controls_for(store);
        let detach = |agent: &JsString, call: &str| pi_js_compat::js_json!({"id":"d","type":"detach_agent_tool","agentId":agent.clone(),"toolCallId":call});
        let error = |response: JsValue| {
            assert_eq!(response["success"], pi_js_compat::js_json!(false), "{response:?}");
            response["error"].as_string().expect("error text").clone()
        };

        let unknown = send(&controls, &session_dir, detach(&"absent".into(), "call-a")).await;
        assert_eq!(error(unknown), JsString::from("Unknown agent: absent"));
        let not_live = send(&controls, &session_dir, detach(&id, "call-a")).await;
        assert_eq!(
            error(not_live),
            JsString::from("Agent has no live runtime in this session: ") + &id
        );

        let registry = Arc::new(ToolDetachRegistry::new());
        controls
            .child_sessions
            .lock()
            .unwrap()
            .insert(id.clone(), Arc::new(DetachableChild(Arc::clone(&registry))));
        let (named, other, refusing) = (
            RunningCall::new(Some("call-a"), true),
            RunningCall::new(Some("call-b"), true),
            RunningCall::new(Some("call-c"), false),
        );
        let named_subscription = registry.register(Arc::clone(&named) as Arc<dyn ToolDetachHandle>);
        let _other = registry.register(Arc::clone(&other) as Arc<dyn ToolDetachHandle>);
        let _refusing = registry.register(Arc::clone(&refusing) as Arc<dyn ToolDetachHandle>);

        let unknown_call = send(&controls, &session_dir, detach(&id, "call-z")).await;
        assert_eq!(
            error(unknown_call),
            JsString::from("No active detachable tool call: call-z")
        );
        let detached = send(&controls, &session_dir, detach(&id, "call-a")).await;
        assert_eq!(
            detached,
            pi_js_compat::js_json!({"id":"d","type":"response","command":"detach_agent_tool","success":true})
        );
        assert_eq!((named.detach_count(), other.detach_count()), (1, 0));
        let declined = send(&controls, &session_dir, detach(&id, "call-c")).await;
        assert_eq!(error(declined), JsString::from("Tool call did not detach: call-c"));

        // The call completed and unregistered: a late request must not reach any handle.
        drop(named_subscription);
        let late = send(&controls, &session_dir, detach(&id, "call-a")).await;
        assert_eq!(error(late), JsString::from("No active detachable tool call: call-a"));
        assert_eq!((named.detach_count(), other.detach_count()), (1, 0));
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
