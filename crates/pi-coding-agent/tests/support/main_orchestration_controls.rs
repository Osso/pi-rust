#[path = "env_probe.rs"]
mod env_probe;

use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use pi_js_compat::js_json::JsString;

use super::{
    FirstPartyOrchestration, RuntimeFactoryOptions, create_interactive_orchestration_controls, create_runtime_factory,
};
use crate::bundled_extensions::agents_core::lifecycle_runtime::{
    create_lifecycle_coordinator, runtime_process_identity,
};
use crate::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles;
use crate::cli::args::parse_args;
use crate::core::agent_session_runtime::{NewSessionOptions, create_agent_session_runtime};
use crate::core::lifecycle_coordinator::PrepareChildCommandInput;
use crate::core::multi_agent_store::{
    AgentLifecycle, AgentPermission, AgentSnapshot, AgentTranscriptMetadata, MultiAgentStore, MultiAgentStoreOptions,
    SessionPersistence, SpawnAgent,
};
use crate::core::project_trust::AppMode;
use crate::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, register_runtime_mailbox_listener,
    serialize_process_identity,
};
use crate::core::session_manager::SessionManager;
use crate::core::settings_manager::DefaultProjectTrust;
use crate::core::trust_manager::ProjectTrustStore;

struct TestPersistence {
    control_db_path: JsString,
    session_path: JsString,
}

impl SessionPersistence for TestPersistence {
    fn metadata_control_db_path(&self) -> Option<JsString> {
        Some(self.control_db_path.clone())
    }

    fn session_file(&self) -> Option<JsString> {
        Some(self.session_path.clone())
    }
}

#[test]
fn runtime_callbacks_read_the_replaced_session_at_invocation() {
    let root = tempfile::tempdir().expect("probe root");
    let paths = ["agent", "home", "project", "state"].map(|name| root.path().join(name));
    for path in &paths {
        std::fs::create_dir_all(path).expect("create probe directory");
    }
    let env_agent_dir = crate::config::env_agent_dir();
    let env_state_dir = crate::config::env_state_dir();
    let env = [
        (env_agent_dir.as_str(), OsString::from(paths[0].as_os_str())),
        ("HOME", OsString::from(paths[1].as_os_str())),
        (env_state_dir.as_str(), OsString::from(paths[3].as_os_str())),
        ("PI_ORCHESTRATION_TEST_ROOT", OsString::from(root.path().as_os_str())),
    ];
    env_probe::run_probe(
        "main_runner::orchestration_controls_tests::runtime_callbacks_read_replaced_session_probe_child",
        &env,
    );
}

#[test]
#[ignore = "isolated orchestration session replacement probe"]
fn runtime_callbacks_read_replaced_session_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(run_replacement_probe());
}

async fn run_replacement_probe() {
    let root = std::path::PathBuf::from(std::env::var("PI_ORCHESTRATION_TEST_ROOT").expect("probe root"));
    let project_dir = root.join("project");
    let agent_dir = root.join("agent");
    let session_dir = root.join("sessions");
    let cwd = JsString::from(project_dir.display().to_string());
    let agent_dir = JsString::from(agent_dir.display().to_string());
    std::fs::create_dir_all(project_dir.join(".pi")).expect("project settings directory");
    std::fs::write(project_dir.join(".pi/settings.json"), "{}").expect("project settings");

    let control_db_path =
        crate::core::session_control_db::get_control_db_path(root.join("state").display().to_string());
    let session_manager = SessionManager::create(&cwd, Some(&JsString::from(session_dir.display().to_string())), None)
        .expect("persisted session manager");
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let orchestration = FirstPartyOrchestration {
        store: Arc::clone(&store),
        runtime_handles: create_multi_agent_runtime_handles(),
        is_agent_view_user_owned: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let factory = create_runtime_factory(RuntimeFactoryOptions {
        parsed: parse_args(&[]),
        agent_dir: agent_dir.clone(),
        startup_default_project_trust: DefaultProjectTrust::Ask,
        startup_ui: None,
        trust_store: Arc::new(ProjectTrustStore::new(&agent_dir).expect("project trust store")),
        trust_prompt_mode: AppMode::Print,
        app_mode: AppMode::Print,
        project_trust_by_cwd: Arc::new(Mutex::new(std::collections::HashMap::new())),
        additional_extension_paths: Vec::new(),
        additional_skill_paths: Vec::new(),
        additional_prompt_template_paths: Vec::new(),
        additional_theme_paths: Vec::new(),
        extension_factories: Vec::new(),
        orchestration: Some(orchestration.clone()),
    });
    let runtime = create_agent_session_runtime(factory, &cwd, &agent_dir, session_manager, None, None)
        .await
        .expect("initial session runtime");
    let old_session_id = runtime.session().session_id();
    let controls =
        create_interactive_orchestration_controls(Some(&orchestration), control_db_path.clone(), runtime.clone());

    runtime
        .new_session(NewSessionOptions::default())
        .await
        .expect("replace runtime session");
    let current_session = runtime.session();
    let new_session_id = current_session.session_id();
    assert_ne!(old_session_id, new_session_id, "new session has a new ID");
    let session_path = current_session.session_file().expect("current session file");
    store.set_persistence_session_manager(Some(&TestPersistence {
        control_db_path: control_db_path.clone(),
        session_path: session_path.clone(),
    }));
    register_runtime_mailbox_listener(
        control_db_path.clone(),
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: new_session_id.clone(),
        },
        std::process::id(),
        Some(&session_path),
        Default::default(),
    )
    .expect("register replacement session listener");

    let steered_agent = seed_active_child(&store, &cwd, &new_session_id, &control_db_path, "steer-after-switch");
    (controls.steer_multi_agent)(
        steered_agent.id.clone(),
        JsString::from("Use the replacement session"),
        old_session_id,
    )
    .await
    .expect("steering uses the replacement session ID");

    let mut cancelled_agent = seed_active_child(&store, &cwd, &new_session_id, &control_db_path, "cancel-after-switch");
    cancelled_agent.lifecycle = AgentLifecycle::WaitingForInput;
    cancelled_agent.revision += 1;
    store
        .publish_lifecycle_coordinator_snapshot(&cancelled_agent)
        .expect("publish waiting agent");
    let outcome = controls.cancel_multi_agent.expect("cancellation callback is installed")(cancelled_agent.id.clone())
        .await
        .expect("cancellation callback succeeds");
    assert_eq!(outcome, Ok(AgentLifecycle::Aborted), "returns the settled lifecycle");
    assert_eq!(
        store.get_agent(&cancelled_agent.id).expect("cancelled agent").lifecycle,
        AgentLifecycle::Aborted,
        "cancellation uses the replacement session ID"
    );
}

fn seed_active_child(
    store: &Arc<MultiAgentStore>,
    cwd: &JsString,
    owner_session_id: &JsString,
    control_db_path: &JsString,
    id: &str,
) -> AgentSnapshot {
    let coordinator = create_lifecycle_coordinator(store).expect("lifecycle coordinator");
    let prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: SpawnAgent {
                parent_id: Some("main".into()),
                display_name: format!("Test {id}").into(),
                agent_type: "explore".into(),
                origin: None,
                cwd: cwd.clone(),
                permission: AgentPermission {
                    policy: "on-request".into(),
                    inherited_from: None,
                    narrowed: true,
                },
                network_access: None,
                model: None,
                account: None,
                slot: None,
                transcript: Some(AgentTranscriptMetadata {
                    session_id: format!("{id}-transcript").into(),
                    path: Some(format!("/tmp/{id}-transcript.jsonl").into()),
                    host: None,
                }),
                event_stream: None,
                worker: None,
            },
            agent_id: Some(id.into()),
            detached: None,
            result: None,
        })
        .expect("prepare child");
    let identity = runtime_process_identity();
    let created = coordinator
        .commit_running_child(&prepared, owner_session_id, identity, None)
        .expect("commit running child");
    let agent = match created {
        crate::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, .. } => *agent,
        other => panic!("unexpected child result: {other:?}"),
    };
    store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .expect("publish child snapshot");
    let transcript = agent.transcript.as_ref().expect("child transcript");
    register_runtime_mailbox_listener(
        control_db_path.clone(),
        &RuntimeMailboxAddress {
            agent_id: Some(agent.id.clone()),
            session_id: transcript.session_id.clone(),
        },
        identity.pid,
        transcript.path.as_ref(),
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(serialize_process_identity(identity)),
            ..Default::default()
        },
    )
    .expect("register child session listener");
    agent
}

mod pyrun_bridge {
    use super::*;
    use crate::bundled_extensions::agents_core::runtime::MultiAgentExtensionOptions;
    use crate::core::agent_session::{AgentSession, RPC_TOOL_CALL_ID_PREFIX};
    use crate::core::extensions::{
        ExtensionFactory, emit_session_shutdown_event,
        types::{SessionShutdownEvent, SessionShutdownReason},
    };
    use crate::core::resource_loader::InlineExtension;
    use crate::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_js_compat::{js_json as json, js_json::JsValue};

    const PROBE_ENV: &str = "PI_RUST_PYRUN_BRIDGE_PROBE";
    const RUNNER: &str = r"
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    print(request['code'], flush=True)
    reply = json.loads(sys.stdin.readline())
    print(json.dumps({'type': 'completed', 'value': reply}), flush=True)
";

    fn run_bridge_probe(test_name: &str, test: impl Future<Output = ()>) {
        if std::env::var_os(PROBE_ENV).is_some() {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(10), test).await })
                .expect("Pyrun bridge probe timed out");
            return;
        }
        let test_path = format!("main_runner::orchestration_controls_tests::pyrun_bridge::{test_name}");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test_path, "--nocapture"])
            .env(PROBE_ENV, "1")
            .env("PI_PYRUN_RUNNER_COMMAND", "/usr/bin/python3")
            .env("PI_PYRUN_RUNNER_ARGS", serde_json::json!(["-c", RUNNER]).to_string())
            .output()
            .expect("launch bridge probe");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{stderr}"
        );
    }

    async fn start_session(cwd: JsString, commands: Option<ExtensionFactory>) -> AgentSession {
        let mut factories = vec![InlineExtension::Factory {
            extension_path: Some("<first-party:pyrun>".into()),
            factory: super::super::pyrun_extension_factory(MultiAgentExtensionOptions::default()),
        }];
        if let Some(factory) = commands {
            factories.push(InlineExtension::Factory {
                extension_path: Some("<test:command>".into()),
                factory,
            });
        }
        let result = create_agent_session(CreateAgentSessionOptions {
            session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
            cwd: Some(cwd.clone()),
            agent_dir: Some(cwd + "/agent"),
            extension_factories: factories,
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(result.extensions_result.errors.is_empty());
        result.session
    }

    async fn bridge_reply(session: &AgentSession, method: &str, params: JsValue) -> JsValue {
        let bridge_request = json!({"type": "pi_request", "id": 1, "method": method, "params": params});
        let code = json::stringify_lossless(&bridge_request);
        let result = session
            .call_active_tool(
                "pyrun_eval",
                json!({"code": code}),
                None,
                Some(format!("{RPC_TOOL_CALL_ID_PREFIX}bridge")),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false), "{:?}", result.content);
        result.details.expect("evaluation details")["value"].clone()
    }

    #[test]
    fn production_pyrun_handler_disposes_on_session_shutdown() {
        run_bridge_probe("production_pyrun_handler_disposes_on_session_shutdown", async {
            let directory = tempfile::tempdir().unwrap();
            let session = start_session(directory.path().display().to_string().into(), None).await;
            let before = bridge_reply(&session, "messages.last", JsValue::Null).await;
            assert!(
                before.get("result").is_some(),
                "first request must reach the handler: {before:?}"
            );
            let runner = session.extension_runner();
            assert!(
                emit_session_shutdown_event(
                    &runner,
                    SessionShutdownEvent {
                        reason: SessionShutdownReason::Reload,
                        target_session_file: None,
                        close_transcript: None,
                    }
                )
                .await
            );
            let after = bridge_reply(&session, "messages.last", JsValue::Null).await;
            assert_eq!(
                after,
                json!({"error": "Multi-agent Pi request handler is disposed", "id": 1})
            );
        });
    }

    #[test]
    fn void_command_reply_omits_the_result() {
        run_bridge_probe("void_command_reply_omits_the_result", async {
            let directory = tempfile::tempdir().unwrap();
            let args_seen = Arc::new(Mutex::new(Vec::new()));
            let recorded = args_seen.clone();
            let commands: ExtensionFactory = Arc::new(move |api| {
                let recorded = recorded.clone();
                let registration = api.register_command(
                    "record",
                    None,
                    None,
                    Arc::new(move |args, _| {
                        recorded.lock().unwrap().push(args);
                        Box::pin(async { Ok(()) })
                    }),
                );
                Box::pin(async { registration.map_err(Into::into) })
            });
            let session = start_session(directory.path().display().to_string().into(), Some(commands)).await;
            let reply = bridge_reply(
                &session,
                "commands.run",
                json!({"name": "record", "args": "a real effect"}),
            )
            .await;
            assert_eq!(*args_seen.lock().unwrap(), [JsString::from("a real effect")]);
            assert_eq!(reply, json!({"id": 1}));
        });
    }
}
