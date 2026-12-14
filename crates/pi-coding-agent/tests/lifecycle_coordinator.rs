//! Behavioral tests for the lifecycle coordinator (`core/lifecycle-coordinator.ts`).

use pi_js_compat::js_json::{self, JsString};
use std::sync::Arc;

use pi_coding_agent::core::lifecycle_coordinator::{
    DetachedCancellationCommandInput, FinalizeChildCommandInput, LifecycleCommandResult, LifecycleCoordinator,
    LifecycleCoordinatorOptions, OwnedLifecycleCommandInput, PrepareChildCommandInput, RecoverDeadChildCommandInput,
    RecoverDeadChildCommandResult, SteeringCommandResult,
};
use pi_coding_agent::core::multi_agent_store::{AgentError, AgentLifecycle, AgentPermission, AgentResult, SpawnAgent};
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    CreateMultiAgentChildWithRuntimeOwnershipResult, MultiAgentRuntimeOwnerIdentity, MultiAgentRuntimeOwnership,
    list_runtime_mailbox_messages, read_multi_agent_agent, read_multi_agent_runtime_ownership, read_multi_agent_state,
    register_runtime_mailbox_listener,
};
use tempfile::TempDir;

const NOW: &str = "2026-07-11T20:00:00.000Z";
const SESSION_PATH: &str = "/tmp/supervisor.jsonl";

fn current_identity() -> ProcessIdentity {
    read_process_identity(std::process::id()).expect("process identity")
}

fn test_process_identity(name: &str) -> ProcessIdentity {
    let mut value: u32 = 0;
    for character in name.chars() {
        value = value.wrapping_mul(31).wrapping_add(u32::from(character));
    }
    ProcessIdentity {
        pid: 1_000_000_000 + (value % 1_000_000_000),
        start_time_ticks: u64::from(value) + 1,
        incarnation: None,
        pid_namespace: None,
    }
}

fn temp_db() -> (TempDir, String) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("control.sqlite").display().to_string();
    (directory, path)
}

fn create_coordinator(control_db_path: &str, session_path: &str) -> LifecycleCoordinator {
    create_coordinator_with(control_db_path, session_path, || "agent-child".into())
}

fn create_coordinator_with(
    control_db_path: &str,
    session_path: &str,
    create_agent_id: impl Fn() -> JsString + Send + Sync + 'static,
) -> LifecycleCoordinator {
    let identity = current_identity();
    register_runtime_mailbox_listener(
        control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: "supervisor-session".into(),
            agent_id: None,
        },
        identity.pid,
        Some(&JsString::from(session_path)),
        pi_coding_agent::core::session_control_db::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(pi_coding_agent::core::session_control_db::serialize_process_identity(
                &identity,
            )),
            ..Default::default()
        },
    )
    .expect("register listener");
    LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db_path.into(),
        create_agent_id: Arc::new(move || Ok(create_agent_id())),
        // Frozen session-control-db.ts:2331 filters transport against Date.now().
        now: Arc::new(pi_coding_agent::utils::iso_time::now_iso_string),
        process_identity: identity,
        session_path: session_path.into(),
    })
}

fn child_input(parent_id: Option<&JsString>) -> SpawnAgent {
    SpawnAgent {
        parent_id: parent_id.map(JsString::from),
        display_name: "Explorer".into(),
        agent_type: "explore".into(),
        origin: None,
        cwd: "/tmp/worktree".into(),
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        network_access: None,
        model: None,
        account: None,
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
    }
}

fn create_running_child(
    coordinator: &LifecycleCoordinator,
    input: SpawnAgent,
) -> CreateMultiAgentChildWithRuntimeOwnershipResult {
    let prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: input,
            agent_id: None,
            detached: None,
            result: None,
        })
        .unwrap();
    coordinator
        .commit_running_child(
            &prepared,
            &JsString::from("supervisor-session"),
            &current_identity(),
            None,
        )
        .expect("commit child")
}

fn expect_created(
    result: CreateMultiAgentChildWithRuntimeOwnershipResult,
) -> (
    pi_coding_agent::core::multi_agent_store::AgentSnapshot,
    MultiAgentRuntimeOwnership,
) {
    match result {
        CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } => (*agent, *ownership),
        CreateMultiAgentChildWithRuntimeOwnershipResult::Err { error } => {
            panic!("expected child, got {}", error.as_str())
        }
    }
}

fn owned(
    agent: &pi_coding_agent::core::multi_agent_store::AgentSnapshot,
    ownership: &MultiAgentRuntimeOwnership,
) -> OwnedLifecycleCommandInput {
    OwnedLifecycleCommandInput {
        agent: agent.clone(),
        ownership: ownership.clone(),
    }
}

fn force_runtime_ownership(
    control_db_path: &str,
    session_path: &str,
    agent_id: &JsString,
    owner: &MultiAgentRuntimeOwnerIdentity,
    process_identity: &ProcessIdentity,
) -> bool {
    let current = read_multi_agent_runtime_ownership(control_db_path, session_path, agent_id).expect("ownership");
    if current
        .as_ref()
        .and_then(|ownership| ownership.process_identity.as_ref())
        .is_some_and(pi_coding_agent::core::runtime_process::is_process_identity_alive)
    {
        return false;
    }
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(control_db_path).expect("open");
    db.execute(
        "INSERT INTO multi_agent_runtime_owners (
            session_path, agent_id, process_identity, owner_session_id, owner_agent_id
        ) VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(session_path, agent_id) DO UPDATE SET
            process_identity = excluded.process_identity,
            owner_session_id = excluded.owner_session_id,
            owner_agent_id = excluded.owner_agent_id",
        rusqlite::params![
            session_path,
            agent_id,
            pi_coding_agent::core::session_control_db::serialize_process_identity(process_identity),
            owner.session_id,
            owner.agent_id
        ],
    )
    .expect("force ownership");
    true
}

#[path = "lifecycle_coordinator/part_1.rs"]
mod part_1;

#[path = "lifecycle_coordinator/part_2.rs"]
mod part_2;
