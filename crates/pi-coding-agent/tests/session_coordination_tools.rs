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

#[tokio::test]
async fn returns_only_active_and_ended_non_archived_main_sessions_with_include_ended_true() {
    let temp_dir = TempDir::new().expect("temp dir");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    for (id, path, modified_at, subagent) in [
        (
            "active-main",
            "/sessions/active-main.jsonl",
            "2026-01-01T00:40:00.000Z",
            false,
        ),
        (
            "ended-main",
            "/sessions/ended-main.jsonl",
            "2026-01-01T00:30:00.000Z",
            false,
        ),
        (
            "archived-main",
            "/sessions/archived-main.jsonl",
            "2026-01-01T00:20:00.000Z",
            false,
        ),
        (
            "archived-main-child",
            "/sessions/archived-main-child.jsonl",
            "2026-01-01T00:10:00.000Z",
            true,
        ),
        (
            "historical-child",
            "/sessions/historical-child.jsonl",
            "2026-01-01T00:00:00.000Z",
            true,
        ),
    ] {
        write_metadata(&control_db_path, id, path, modified_at, subagent);
    }
    archive_session(&control_db_path, "/sessions/archived-main.jsonl").expect("archive");
    let mut health = empty_session_health("ended-main", "2026-01-01T00:00:00.000Z");
    health.agent_generation = 1;
    health.check_status = SessionCheckStatus::Dead;
    health.checked_generation = Some(1);
    write_session_health(&control_db_path, &health).expect("write health");
    register_listener(&control_db_path, "active-main", Some("/sessions/active-main.jsonl"));

    let result = execute(
        &ListSessionsTool::new(),
        json!({ "include_ended": true }),
        context(&control_db_path, "current", false).await,
    )
    .await
    .expect("list sessions");

    let details = result.details.as_ref().expect("details");
    let ids: Vec<JsString> = details["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|session| session["sessionId"].as_string().expect("session id").clone())
        .collect();
    assert_eq!(ids, vec![JsString::from("active-main"), JsString::from("ended-main")]);
    assert_eq!(details["sessions"][0]["status"], json!("running"));
    assert_eq!(details["sessions"][1]["status"], json!("ended"));
    let content = js_json::to_value(&&result.content).expect("content");
    let text = content[0]["text"].as_string().expect("text");
    assert!(text.contains("active-main"));
    assert!(text.contains("ended-main"));
    assert!(!text.contains("archived-main"));
    assert!(!text.contains("archived-main-child"));
    assert!(!text.contains("historical-child"));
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

#[tokio::test]
async fn send_agent_message_rejects_archived_local_session_and_queues_stopped_session() {
    for archived in [false, true] {
        let dir = TempDir::new().unwrap();
        let db = get_control_db_path(dir.path().to_str().unwrap());
        let sender = persist_mailbox_session(&dir, &db, "sender");
        let target = persist_mailbox_session(&dir, &db, "target");
        let target_path = target.lock().unwrap().get_session_file().unwrap().to_owned();
        drop(target);
        let target_path = if archived {
            let archive = archive_persisted_session(&db, &target_path).unwrap();
            assert!(!pi_js_compat::node_fs::exists_sync(&target_path));
            assert!(pi_js_compat::node_fs::exists_sync(&archive));
            archive
        } else {
            target_path
        };
        let metadata = read_session_metadata(&db, &target_path).unwrap().unwrap();
        assert_eq!(metadata.is_archived, Some(archived));
        assert_eq!(metadata.message_count, 1);

        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        store.set_persistence_session_manager(Some(&*sender.lock().unwrap()));
        let (_runner, ctx) = tool_context::TestContextBuilder::new(dir.path().to_str().unwrap(), sender)
            .control_db_path(db.clone())
            .build()
            .await;
        let result = send_agent_message(
            &store,
            &SendAgentMessageParams {
                file_refs: None,
                message: "hello stopped session".into(),
                thread_id: None,
                to_agent_id: "main".into(),
                to_session_id: Some("target".into()),
                to_host: None,
            },
            Some(&ctx),
            None,
        )
        .unwrap();
        let rows = list_runtime_mailbox_messages(&db).unwrap();
        let messages = store.list_mailbox_messages().unwrap();
        if archived {
            assert_eq!(result.is_error, Some(true));
            let content = js_json::to_value(&result.content).unwrap();
            assert_eq!(
                content[0]["text"],
                json!(
                    "Could not send agent message to main in session target: Session target is archived; resume it with `pi --session target` (or /resume) before sending messages."
                )
            );
            assert!(rows.is_empty());
            assert!(messages.is_empty());
        } else {
            assert_eq!(result.is_error, None);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].recipient.session_id, "target");
            assert_eq!(rows[0].recipient.agent_id, None);
            assert_eq!(rows[0].status, RuntimeMailboxMessageStatus::Pending);
            assert_eq!(rows[0].body, "hello stopped session");
            assert_eq!(messages.len(), 1);
        }
    }
}

#[tokio::test]
async fn excludes_ended_rows_when_include_ended_is_false() {
    let temp_dir = TempDir::new().expect("temp dir");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    write_metadata(
        &control_db_path,
        "ended",
        "/sessions/ended.jsonl",
        "2026-01-01T00:10:00.000Z",
        false,
    );
    let mut health = empty_session_health("ended", "2026-01-01T00:00:00.000Z");
    health.agent_generation = 1;
    health.check_status = SessionCheckStatus::Dead;
    health.checked_generation = Some(1);
    write_session_health(&control_db_path, &health).expect("write health");

    let result = execute(
        &ListSessionsTool::new(),
        json!({ "include_ended": false }),
        context(&control_db_path, "current", false).await,
    )
    .await
    .expect("list sessions");

    assert_eq!(result.details.as_ref().expect("details")["sessions"], json!([]));
    assert_eq!(
        js_json::to_value(&&result.content).expect("content"),
        json!([{ "type": "text", "text": "No sessions found." }])
    );
}

#[tokio::test]
async fn rejects_channel_post_from_subagent_contexts() {
    let error = execute(
        &ChannelPostTool::new(),
        json!({ "message": "hello" }),
        subagent_context("/unused", "child-session", "agent_1").await,
    )
    .await
    .expect_err("subagent channel post must fail");
    assert_eq!(error.to_string(), "channel_post is only available from main sessions");
}

#[tokio::test]
async fn channel_post_posts_the_message_without_creating_a_sender_cursor() {
    let temp_dir = TempDir::new().expect("temp dir");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");

    let result = execute(
        &ChannelPostTool::new(),
        json!({ "message": "  hello  " }),
        context(&control_db_path, "main-session", false).await,
    )
    .await
    .expect("channel post");

    assert_eq!(
        js_json::to_value(&&result.content).expect("content"),
        json!([{ "type": "text", "text": "Posted shared channel message 1." }])
    );
    assert_eq!(result.details.as_ref().expect("details"), &json!({ "messageId": 1 }));
    let messages = list_shared_channel_messages_after(&control_db_path, 0, 10, i64::MAX).expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].body, "hello");
    assert_eq!(messages[0].sender.session_id, "main-session");
    let cursor = read_shared_channel_cursor(
        &control_db_path,
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: "main-session".to_owned().into(),
        },
    )
    .expect("cursor");
    assert_eq!(cursor, None);
}

#[tokio::test]
async fn repin5_channel_post_retains_unread_peer_messages() {
    let dir = TempDir::new().unwrap();
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()))
        .to_utf8()
        .unwrap();
    let poster = RuntimeMailboxAddress {
        agent_id: None,
        session_id: "main-session".into(),
    };
    advance_shared_channel_cursor(&db, &poster, 0).unwrap();
    let other = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            body: "Other work pending".into(),
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: "other-session".into(),
            },
        },
    )
    .unwrap();
    execute(
        &ChannelPostTool::new(),
        json!({"message":"Pause edits to /shared/project."}),
        context(&db, "main-session", false).await,
    )
    .await
    .unwrap();
    assert!(has_pending_runtime_coordination_message(&db, &poster).unwrap());
    let cursor = read_shared_channel_cursor(&db, &poster).unwrap().unwrap_or(0);
    assert_eq!(cursor, 0);
    assert!(
        list_shared_channel_messages_after(&db, cursor, 10, i64::MAX)
            .unwrap()
            .iter()
            .any(|entry| entry.id == other)
    );
}

#[tokio::test]
async fn channel_post_rejects_an_empty_message() {
    let temp_dir = TempDir::new().expect("temp dir");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let error = execute(
        &ChannelPostTool::new(),
        json!({ "message": "   " }),
        context(&control_db_path, "main-session", false).await,
    )
    .await
    .expect_err("empty message must fail");
    assert_eq!(error.to_string(), "channel_post requires a non-empty message");
}

#[tokio::test]
async fn ask_architect_persists_the_canonical_project_path() {
    let temp_dir = TempDir::new().expect("temp dir");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let project_path = temp_dir.path().join("project-worktree");
    std::fs::create_dir_all(&project_path).expect("project dir");
    let project_link = temp_dir.path().join("active-worktree");
    std::os::unix::fs::symlink(&project_path, &project_link).expect("symlink");

    let result = execute(
        &AskArchitectTool::new(),
        json!({ "message": "inspect this", "project_path": project_link }),
        context(&control_db_path, "main-session", false).await,
    )
    .await
    .expect("ask architect");

    assert_eq!(
        result.details.as_ref().expect("details")["senderSessionId"],
        json!("main-session")
    );
    let requests = list_pending_architect_requests(&control_db_path, 10).expect("requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].project_cwd.as_ref(),
        Some(&JsString::from(project_path.to_str().expect("utf-8 test path")))
    );
}

#[tokio::test]
async fn ask_architect_defaults_the_project_context_to_the_session_cwd() {
    let temp_dir = TempDir::new().expect("temp dir");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    execute(
        &AskArchitectTool::new(),
        json!({ "message": "inspect this" }),
        context(&control_db_path, "main-session", false).await,
    )
    .await
    .expect("ask architect");

    let requests = list_pending_architect_requests(&control_db_path, 10).expect("requests");
    assert_eq!(requests[0].project_cwd.as_ref(), Some(&JsString::from("/repo")));
}

#[tokio::test]
async fn ask_architect_rejects_invalid_explicit_project_paths() {
    let temp_dir = TempDir::new().expect("temp dir");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let file_path = temp_dir.path().join("file.txt");
    std::fs::write(&file_path, "not a directory").expect("write file");

    for project_path in ["", "../worktree"] {
        let error = execute(
            &AskArchitectTool::new(),
            json!({ "message": "inspect this", "project_path": project_path }),
            context(&control_db_path, "main-session", false).await,
        )
        .await
        .expect_err("invalid path must fail");
        assert_eq!(
            error.to_string(),
            "ask_architect project_path must be a non-empty absolute path"
        );
    }

    let error = execute(
        &AskArchitectTool::new(),
        json!({ "message": "inspect this", "project_path": temp_dir.path().join("missing") }),
        context(&control_db_path, "main-session", false).await,
    )
    .await
    .expect_err("missing path must fail");
    assert_eq!(
        error.to_string(),
        "ask_architect project_path must reference an existing directory"
    );

    let error = execute(
        &AskArchitectTool::new(),
        json!({ "message": "inspect this", "project_path": file_path }),
        context(&control_db_path, "main-session", false).await,
    )
    .await
    .expect_err("file path must fail");
    assert_eq!(
        error.to_string(),
        "ask_architect project_path must reference a directory"
    );
}

#[tokio::test]
async fn ask_architect_rejects_subagent_runtimes() {
    let error = execute(
        &AskArchitectTool::new(),
        json!({ "message": "inspect this" }),
        subagent_context("/unused", "child-session", "agent_1").await,
    )
    .await
    .expect_err("subagent architect request must fail");
    assert_eq!(error.to_string(), "ask_architect is only available from main sessions");
}

#[test]
fn ask_supervisor_bounds_advisory_input() {
    let schema = ask_supervisor_parameters();
    assert_eq!(schema["properties"]["question"]["maxLength"], 4_000);
    assert_eq!(schema["properties"]["context"]["maxLength"], 8_000);
}

#[tokio::test]
async fn ask_supervisor_rejects_subagent_runtimes() {
    let error = execute(
        &AskSupervisorTool::new(),
        json!({ "question": "Is this complete?" }),
        subagent_context("/unused", "child-session", "agent_1").await,
    )
    .await
    .expect_err("subagent advisory must fail");
    assert_eq!(error.to_string(), "ask_supervisor is only available from main sessions");
}

#[tokio::test]
async fn list_sessions_requires_a_control_database_path() {
    let error = ListSessionsTool::new()
        .execute(
            "tool-call".to_owned(),
            json!(json!({})),
            None,
            None,
            Some(
                tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
                    .build()
                    .await
                    .1,
            ),
            None,
        )
        .await
        .expect_err("missing control db must fail");
    assert_eq!(error.to_string(), "list_sessions requires a control database path");
}

#[test]
fn coordination_tools_expose_their_source_metadata() {
    assert_eq!(ListSessionsTool::new().name(), "list_sessions");
    assert!(ListSessionsTool::new().description().contains("sticky liveness"));
    assert!(ChannelPostTool::new().description().contains("shared channel"));
    assert_eq!(AskSupervisorTool::new().name(), "ask_supervisor");
    assert_eq!(AskArchitectTool::new().name(), "ask_architect");
}

#[path = "support/tool_context.rs"]
pub mod shared_tool_context;

#[tokio::test]
async fn gap_ask_supervisor_loaded_empty_session_id() {
    use pi_coding_agent::core::session_manager::SessionManager;
    use std::sync::{Arc, Mutex};
    let root = tempfile::tempdir().unwrap();
    let cwd = pi_js_compat::node_fs::decode_node_path(root.path().as_os_str());
    let file = cwd.clone() + "/empty-id.jsonl";
    let header = json!({"type":"session","version":3,"id":"","timestamp":"2026-01-01T00:00:00.000Z","cwd":cwd});
    std::fs::write(
        pi_js_compat::js_json::encode_node_utf8(&file),
        pi_js_compat::js_json::stringify_lossless(&header) + "\n",
    )
    .unwrap();
    for (path, message) in [
        (
            cwd.clone() + "/unused.sqlite",
            "ask_supervisor requires a persisted session id",
        ),
        ("".into(), "ask_supervisor requires a control database path"),
    ] {
        let manager = SessionManager::open(&file, Some(&cwd), None).unwrap();
        assert!(
            manager.get_session_id().is_empty(),
            "loaded native header must reach the sender guard"
        );
        let (_runner, context) = tool_context::TestContextBuilder::new(cwd.clone(), Arc::new(Mutex::new(manager)))
            .control_db_path(path)
            .build()
            .await;
        let error = AskSupervisorTool::new()
            .execute(
                "guard".into(),
                json!({"question":"ignored"}),
                None,
                None,
                Some(context),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.message, message);
    }
    assert!(!root.path().join("unused.sqlite").exists());
}

#[tokio::test]
async fn gap_ask_supervisor_early_guards() {
    let root = tempfile::tempdir().unwrap();
    let cases = [
        (
            "standalone",
            true,
            Some("worker"),
            false,
            "Supervisor advisory is unavailable in standalone worker mode",
        ),
        (
            "child",
            false,
            Some("worker"),
            false,
            "ask_supervisor is only available from main sessions",
        ),
        (
            "required",
            false,
            None,
            true,
            "ask_supervisor is only available from main sessions",
        ),
        (
            "empty-agent",
            false,
            Some(""),
            false,
            "ask_supervisor is only available from main sessions",
        ),
        (
            "missing-db",
            false,
            None,
            false,
            "ask_supervisor requires a control database path",
        ),
    ];
    for (name, disabled, agent, required, message) in cases {
        let session = tool_context::in_memory_session("/repo", "main");
        let mut builder = tool_context::TestContextBuilder::new("/repo", session)
            .no_supervisor(disabled)
            .requires_agent_id(required);
        if let Some(agent) = agent {
            builder = builder.agent_id(agent);
        }
        let (_runner, context) = builder.build().await;
        let result = AskSupervisorTool::new()
            .execute(
                "guard".into(),
                json!({"question": "ignored"}),
                None,
                None,
                Some(context),
                None,
            )
            .await;
        assert_eq!(result.unwrap_err().message, message, "{name}");
    }
    assert!(
        !root.path().join("unused.sqlite").exists(),
        "guard failures must not open the DB"
    );
}

#[path = "support/advisory_fixture.rs"]
mod advisory_fixture;

#[test]
fn gap_ask_supervisor_durable_advisory() {
    use pi_coding_agent::core::tools::ask_supervisor::create_ask_supervisor_tool_definition;
    assert_eq!(
        create_ask_supervisor_tool_definition().prompt_guidelines.unwrap()[2],
        "Requests are durable and wait up to three minutes for a response."
    );
    advisory_fixture::run_isolated();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "private KB namespace probe invoked by the outer behavioral test"]
async fn gap_ask_supervisor_isolated_advisory_probe() {
    advisory_fixture::run_probe().await;
}

#[test]
fn gap_ask_supervisor_render_text_and_component_errors() {
    use pi_coding_agent::core::extensions::types::{ToolRenderContext, ToolRenderResultOptions, ToolRenderState};
    use pi_coding_agent::core::tools::ask_supervisor::{render_call, render_result};
    use pi_coding_agent::modes::interactive::theme::{ColorMode, load_theme_from_path};
    use pi_coding_agent::utils::ansi::strip_ansi;
    use pi_tui::{
        Text,
        tui::{Component, ComponentRef},
    };
    use std::{cell::RefCell, error::Error, rc::Rc, sync::Arc};
    struct Foreign;
    impl Component for Foreign {
        fn render(&mut self, _: usize) -> Vec<JsString> {
            vec!["foreign".into()]
        }
    }
    let theme_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    let theme = load_theme_from_path(&theme_path.to_str().unwrap().into(), Some(ColorMode::Truecolor)).unwrap();
    let mut context = ToolRenderContext {
        args: json!({"question":"Check?"}),
        tool_call_id: "fixture".into(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: "/repo".into(),
        execution_started: true,
        args_complete: true,
        is_partial: false,
        expanded: true,
        show_images: false,
        is_error: false,
    };
    let retained: ComponentRef = Rc::new(RefCell::new(Text::new("old text", 0, 0)));
    context.last_component = Some(retained.clone());
    let call = render_call(&context.args, &theme, &context).unwrap();
    let render = |component: &ComponentRef| {
        JsString::join(
            component
                .borrow_mut()
                .render(80)
                .iter()
                .map(|line| strip_ansi(line).trim_end()),
            "\n",
        )
    };
    assert!(Rc::ptr_eq(&call, &retained));
    assert_eq!(render(&call), "ask_supervisor");
    let result=pi_js_compat::js_json::from_value(&json!({"content":[{"type":"text","text":"first"},{"type":"image","data":"YQ==","mimeType":"image/png"},{"type":"text","text":"second"}]})).unwrap();
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let output = render_result(&result, &options, &theme, &context).unwrap();
    assert!(Rc::ptr_eq(&output, &retained));
    assert_eq!(render(&output), "\nfirst\nsecond");
    context.last_component = Some(Rc::new(RefCell::new(Foreign)));
    for error in [
        render_call(&context.args, &theme, &context).err().unwrap(),
        render_result(&result, &options, &theme, &context).err().unwrap(),
    ] {
        let native = error
            .source()
            .unwrap()
            .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
            .unwrap();
        assert_eq!(native.name, "TypeError");
        assert_eq!(native.message, "text.setText is not a function");
    }
}

#[test]
fn mailbox_format_preserves_utf16_units_and_rejects_invalid_refs() {
    use pi_coding_agent::core::runtime_coordination_format::format_runtime_mailbox_prompt;
    use pi_coding_agent::core::session_control_db::RuntimeMailboxMessage;
    use pi_js_compat::js_json::{self, JsString, JsValue};
    let raw = js_json::parse_lossless(r#"{"id":1,"recipient":{"sessionId":"s\ud800","agentId":null},"sender":{"sessionId":"s\ud800","agentId":"a\udfff"},"senderHost":"h\ud800","kind":"message","body":"  \ud800  ","fileRefs":[{"path":"p\ud800","label":"l\udfff"}],"storeRef":{"messageId":"m","sessionPath":"/tmp/source.jsonl"},"status":"claimed","createdAt":"2026-10-21T00:00:00Z","updatedAt":"2026-10-21T00:00:00Z"}"#).unwrap();
    let message: RuntimeMailboxMessage = js_json::from_value(&raw).unwrap();
    let expected = js_json::parse_lossless(r#""From:\n- host: h\ud800 (reply with toHost and toSessionId)\n- session: s\ud800\n- agent: a\udfff\n\nMessage:\n  \ud800  \nAttached files:\n- l\udfff — p\ud800""#).unwrap();
    assert_eq!(
        JsValue::String(format_runtime_mailbox_prompt(&message, JsString::from_utf16(vec![0x73, 0xd800])).unwrap()),
        expected
    );
    for (refs, expected) in [
        ("{}", "message.fileRefs?.map is not a function"),
        ("[null]", "Cannot read properties of null (reading 'label')"),
    ] {
        let mut malformed = raw.clone();
        malformed["fileRefs"] = js_json::parse_lossless(refs).unwrap();
        let message: RuntimeMailboxMessage = js_json::from_value(&malformed).unwrap();
        assert_eq!(
            format_runtime_mailbox_prompt(&message, "recipient").unwrap_err(),
            expected
        );
    }
}
