//! Behavioral port of the architect observer, prompt, project-spec, and main helpers.

use pi_js_compat::js_json::JsString;
use std::sync::{Arc, Mutex};

use pi_coding_agent::architect::main::{
    ARCHITECT_EXCLUDED_TOOL_NAMES, ArchitectConsolePromptQueue, REQUEST_CLAIM_RENEW_INTERVAL_MS, SentArchitectMessage,
    block_architect_restricted_tool, complete_sent_architect_request, create_architect_console_snapshot,
    create_architect_settings_manager, run_architect_cycle,
};
use pi_coding_agent::architect::observer::{
    ArchitectObservation, ArchitectObservationReason, ArchitectObserver, ArchitectSessionSnapshot,
    create_architect_observation, read_architect_snapshot,
};
use pi_coding_agent::architect::project_spec::read_project_spec;
use pi_coding_agent::architect::prompt::{ARCHITECT_SYSTEM_PROMPT, build_architect_prompt};
use pi_coding_agent::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions, ResourceLoader};
use pi_coding_agent::core::session_control_db::{ArchitectRequest, ArchitectRequestStatus};
use pi_coding_agent::core::sqlite::create_sqlite_database;
use tempfile::TempDir;

fn session() -> ArchitectSessionSnapshot {
    ArchitectSessionSnapshot {
        cwd: "/repo".to_owned().into(),
        goal_json: Some(r#"{"objective":"Keep tests green"}"#.to_owned().into()),
        id: "main-session".to_owned().into(),
        is_subagent: false,
        name: Some("main".to_owned().into()),
    }
}

fn request(id: i64) -> ArchitectRequest {
    ArchitectRequest {
        id,
        sender_session_id: "main".to_owned().into(),
        project_cwd: None,
        body: "Architect: assess goal drift".to_owned().into(),
        status: ArchitectRequestStatus::Pending,
        created_at: "2026-07-10T00:00:00.000Z".to_owned(),
        claimed_at: None,
        claim_token: None,
        completed_at: None,
    }
}

fn seed_architect_tables(db: &rusqlite::Connection) {
    db.execute_batch(
        "CREATE TABLE session_metadata (
            session_path TEXT NOT NULL, id TEXT NOT NULL, cwd TEXT NOT NULL, name TEXT, goal_json TEXT,
            is_subagent INTEGER NOT NULL, modified_at TEXT NOT NULL, updated_at TEXT NOT NULL
        );
        CREATE TABLE session_health (
            session_id TEXT NOT NULL, pid INTEGER, check_status TEXT NOT NULL,
            agent_generation INTEGER NOT NULL, checked_generation INTEGER, last_active_at TEXT
        );
        CREATE TABLE runtime_mailbox_listeners (
            recipient_session_id TEXT NOT NULL, recipient_agent_id_key TEXT NOT NULL,
            pid INTEGER NOT NULL, updated_at TEXT NOT NULL, runtime_instance_id TEXT
        );",
    )
    .unwrap();
}

fn futures_block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

struct CountingCompleter {
    completed: Mutex<Vec<(i64, JsString)>>,
}

impl pi_coding_agent::architect::main::ArchitectRequestCompleter for CountingCompleter {
    fn complete_request(&self, request_id: i64, sender_session_id: &JsString) -> Result<(), JsString> {
        self.completed
            .lock()
            .unwrap()
            .push((request_id, sender_session_id.to_owned()));
        Ok(())
    }
}

struct FixedObserver {
    observations: Mutex<Vec<Option<ArchitectObservation>>>,
    renewed: Mutex<Vec<Vec<i64>>>,
}

impl pi_coding_agent::architect::main::ArchitectCycleObserver for FixedObserver {
    fn observe(&self) -> Result<Option<ArchitectObservation>, JsString> {
        Ok(self.observations.lock().unwrap().remove(0))
    }

    fn renew_requests(&self, request_ids: &[i64]) -> Result<(), JsString> {
        self.renewed.lock().unwrap().push(request_ids.to_vec());
        Ok(())
    }
}

struct FailingRenewalObserver;

impl pi_coding_agent::architect::main::ArchitectCycleObserver for FailingRenewalObserver {
    fn observe(&self) -> Result<Option<ArchitectObservation>, JsString> {
        Ok(Some(ArchitectObservation {
            requests: vec![request(4)],
            reason: ArchitectObservationReason::ArchitectRequest,
            sessions: vec![session()],
        }))
    }

    fn renew_requests(&self, request_ids: &[i64]) -> Result<(), JsString> {
        assert_eq!(request_ids, &[4]);
        Err(JsString::from("renewal failed-") + JsString::from_utf16(vec![0xd800]))
    }
}

async fn assert_project_spec_tool_execution(
    execute: pi_coding_agent::core::extensions::types::ToolExecute,
    project: &TempDir,
    context: pi_coding_agent::core::extensions::types::ExtensionContext,
) {
    use pi_agent_core::AgentToolResult;
    use pi_ai::types::{TextContent, TextOrImageContent};
    use pi_js_compat::js_json as json;

    let result: AgentToolResult = execute(
        "call".to_owned(),
        json!({"project_cwd": project.path().display().to_string(), "spec_path": "feature.md"}),
        None,
        None,
        Some(context.clone()),
    )
    .await
    .expect("tool result");
    assert_eq!(
        result.content,
        vec![TextOrImageContent::Text(TextContent::new("feature contract"))]
    );
    assert_eq!(result.details, Some(json!({"path": "feature.md"})));

    let error = execute(
        "call".to_owned(),
        json!({"project_cwd": project.path().display().to_string(), "spec_path": "../secret.md"}),
        None,
        None,
        Some(context),
    )
    .await
    .expect_err("escape rejected");
    assert_eq!(
        error.message,
        "Architect project spec path must reference a relative Markdown file inside docs/specs"
    );
}

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[path = "architect/part_1.rs"]
mod part_1;

#[path = "architect/part_2.rs"]
mod part_2;
