//! Port of `packages/coding-agent/test/list-sessions-broadcast-tools.test.ts`.

use crate::shared_tool_context as tool_context;

use std::sync::Arc;

use pi_agent_core::AgentMessage;
use pi_ai::types::{UserContent, UserMessage, UserRole};
use pi_coding_agent::bundled_extensions::agents_core::mailbox_runtime::{SendAgentMessageParams, send_agent_message};
use pi_coding_agent::core::extensions::ExtensionContext;
use pi_coding_agent::core::extensions::types::ContextTool;
use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
use pi_coding_agent::core::session_control_db::{
    PostSharedChannelMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageStatus, WritableSessionMetadata,
    advance_shared_channel_cursor, archive_session, get_control_db_path, has_pending_runtime_coordination_message,
    list_pending_architect_requests, list_runtime_mailbox_messages, list_shared_channel_messages_after,
    post_shared_channel_message, read_session_metadata, read_shared_channel_cursor, register_runtime_mailbox_listener,
    write_session_health, write_session_metadata,
};
use pi_coding_agent::core::session_health::{SessionCheckStatus, empty_session_health};
use pi_coding_agent::core::session_manager::{SetMetadataControlDbPathOptions, SharedSessionManager};
use pi_coding_agent::core::tools::ask_architect::AskArchitectTool;
use pi_coding_agent::core::tools::ask_supervisor::{AskSupervisorTool, parameters as ask_supervisor_parameters};
use pi_coding_agent::core::tools::channel_post::ChannelPostTool;
use pi_coding_agent::core::tools::list_sessions::ListSessionsTool;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::{js_json, js_json as json};
use tempfile::TempDir;

fn write_metadata(control_db_path: &str, id: &str, session_path: &str, modified_at: &str, subagent: bool) {
    write_session_metadata(
        control_db_path,
        &WritableSessionMetadata {
            session_path: session_path.to_owned().into(),
            id: id.to_owned().into(),
            cwd: format!("/repo/{id}").into(),
            name: None,
            parent_session_path: None,
            archived_at: None,
            is_archived: None,
            is_subagent: subagent.then_some(true),
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: "2026-01-01T00:00:00.000Z".to_owned().into(),
            modified_at: modified_at.to_owned().into(),
            message_count: 1,
            first_message: "hello".to_owned().into(),
        },
    )
    .expect("write metadata");
}

fn register_listener(control_db_path: &str, session_id: &str, session_path: Option<&str>) {
    register_runtime_mailbox_listener(
        control_db_path,
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: session_id.to_owned().into(),
        },
        std::process::id(),
        session_path.map(JsString::from).as_ref(),
        Default::default(),
    )
    .expect("register listener");
}

async fn context(control_db_path: &str, session_id: &str, persisted: bool) -> ExtensionContext {
    let session = if persisted {
        let dir = tempfile::tempdir().expect("session dir");
        tool_context::persisted_session(
            "/repo",
            dir.path()
                .join("sessions")
                .to_str()
                .expect("utf-8 test path")
                .to_owned(),
            session_id,
        )
    } else {
        tool_context::in_memory_session("/repo", session_id)
    };
    tool_context::TestContextBuilder::new("/repo", session)
        .control_db_path(control_db_path)
        .build()
        .await
        .1
}

async fn subagent_context(control_db_path: &str, session_id: &str, agent_id: &str) -> ExtensionContext {
    tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", session_id))
        .control_db_path(control_db_path)
        .agent_id(agent_id)
        .build()
        .await
        .1
}

async fn execute<T: ContextTool<Option<ExtensionContext>>>(
    tool: &T,
    params: JsValue,
    context: ExtensionContext,
) -> Result<pi_agent_core::AgentToolResult, pi_agent_core::ToolError> {
    tool.execute("tool-call".to_owned(), json!(params), None, None, Some(context), None)
        .await
}

fn persist_mailbox_session(dir: &TempDir, db: &JsString, id: &str) -> SharedSessionManager {
    let session = tool_context::persisted_session(
        dir.path().to_str().unwrap(),
        dir.path().join("sessions").to_str().unwrap(),
        id,
    );
    {
        let mut manager = session.lock().unwrap();
        manager
            .append_message(AgentMessage::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Text("mailbox fixture".into()),
                input_source: None,
                provider_native: None,
                timestamp: pi_js_compat::date::js_now_millis(),
            }))
            .unwrap();
        manager.persist_for_recovery().unwrap();
        manager
            .set_metadata_control_db_path(Some(db), SetMetadataControlDbPathOptions::default())
            .unwrap();
    }
    session
}

#[path = "support/render_theme.rs"]
mod render_theme;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/tool_context.rs"]
pub mod shared_tool_context;

#[path = "support/advisory_fixture.rs"]
mod advisory_fixture;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "private KB namespace probe invoked by the outer behavioral test"]
async fn gap_ask_supervisor_isolated_advisory_probe() {
    advisory_fixture::run_probe().await;
}

#[cfg(target_os = "linux")]
#[path = "session_coordination_tools/managed_directory.rs"]
mod managed_directory;

#[path = "session_coordination_tools/part_1.rs"]
mod part_1;
