//! Grant lifecycle proof: an inert Unix peer observes requests but never starts a worker.

use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_coding_agent::bundled_extensions::agents_core::remote_child_session::create_remote_attached_session_factory;
use pi_coding_agent::bundled_extensions::agents_core::session_factories::{
    ProductionChildAgentSessionFactoryOptions, create_production_child_agent_session_factory,
};
use pi_coding_agent::bundled_extensions::agents_core::shared::{AttachedSessionDispatchInput, SpawnContext};
use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
use pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata;
use pi_coding_agent::core::remote_host::server_host_id;
use pi_coding_agent::core::settings_manager::SettingsManager;
use serde_json::{Value as Scalar, json as scalar};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::*;

const TARGET: &str = "inert-target";
const OTHER: &str = "inert-other";
const RUNTIME: &str = "inert-runtime";
const HELD: &str = "fixture-held-value";
const PROMPT: &str = "Inert assignment";
const TIMEOUT: Duration = Duration::from_secs(20);

fn private_agent_dir() -> PathBuf {
    let agent_dir = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").expect("private runner agent dir"));
    let state = agent_dir.parent().expect("private runner state");
    assert_eq!(agent_dir, state.join("agent"));
    assert_eq!(std::env::var_os("HOME").map(PathBuf::from), Some(state.join("home")));
    agent_dir
}

fn fixture_context(test: &TestDir, manager: SessionManager) -> (ExtensionRunner, ExtensionContext) {
    let settings = json!({"server":{"hub":server_host_id(), "hubCommand":[]}});
    let settings = SettingsManager::in_memory(settings.as_object().unwrap().clone(), Default::default());
    let models = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(
        pi_coding_agent::core::auth_storage::AuthStorage::in_memory(pi_js_compat::js_json::JsObject::new()),
    )
    .unwrap();
    let mut runner = ExtensionRunner::new(
        vec![],
        create_extension_runtime(),
        &test.cwd,
        Arc::new(Mutex::new(manager)),
        Arc::new(models),
        Some(Arc::new(Mutex::new(settings))),
    );
    runner
        .bind_core(
            actions(),
            context_actions(test.control_db_path.clone(), None, false, None),
            None,
        )
        .unwrap();
    let ctx = runner.create_context();
    (runner, ctx)
}

#[derive(Clone, Copy)]
struct Scenario {
    name: &'static str,
    opt_in: Option<bool>,
    held: bool,
    fail_at: Option<&'static str>,
    reattach: bool,
}

impl Scenario {
    fn pair(self) -> Grantee {
        Grantee {
            host_id: TARGET.into(),
            session_id: self.name.into(),
        }
    }

    fn seed(self, agent_dir: &Path, parent: &str) {
        let store = RemoteGrantStore::new(agent_dir);
        if self.held {
            store
                .store_held_remote_grant(parent, &TARGET.into(), &HELD.into())
                .unwrap();
        }
        if self.opt_in == Some(true) || self.reattach {
            store.issue_remote_grant(&self.pair()).unwrap();
            store.issue_remote_grant(&self.pair()).unwrap();
        }
        store
            .issue_remote_grant(&Grantee {
                host_id: OTHER.into(),
                session_id: self.name.into(),
            })
            .unwrap();
        store
            .issue_remote_grant(&Grantee {
                host_id: TARGET.into(),
                session_id: format!("other-{}", self.name).into(),
            })
            .unwrap();
    }

    fn metadata(self, agent_dir: &Path) -> Scalar {
        let records = RemoteGrantStore::new(agent_dir).list_issued_remote_grants().unwrap();
        let count = |host: &str, session: &str| {
            records
                .iter()
                .filter(|row| row.host_id == host && row.session_id == session)
                .count()
        };
        scalar!({"pair":count(TARGET,self.name), "differentHost":count(OTHER,self.name),
            "differentSession":count(TARGET,&format!("other-{}",self.name))})
    }
}

async fn inert_wire(listener: &UnixListener, case: Scenario, agent_dir: &Path) -> Vec<Scalar> {
    let (socket, _) = listener.accept().await.unwrap();
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut frames = Vec::new();
    while let Some(line) = lines.next_line().await.unwrap() {
        let mut frame: Scalar = serde_json::from_str(&line).unwrap_or_else(|_| panic!("invalid inert frame"));
        let (reply, settled) = reply_to_frame(&frame, case);
        record_grant_frame(&mut frame, case, agent_dir);
        frames.push(frame);
        write.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
        if settled {
            let event = scalar!({"type":"session_event", "sessionId":case.name, "event":{"type":"agent_settled"}});
            write.write_all(format!("{event}\n").as_bytes()).await.unwrap();
        }
    }
    frames
}

fn reply_to_frame(frame: &Scalar, case: Scenario) -> (Scalar, bool) {
    let kind = frame["type"].as_str().expect("inert wire command");
    if case.fail_at == Some(kind) {
        return (
            scalar!({"type":"response", "id":frame["id"], "command":kind, "success":false,
            "error":{"code":"inert_failure", "message":"Fixture refused the request"}}),
            false,
        );
    }
    let command = frame["command"]["type"].as_str();
    let data = match (kind, command) {
        ("start_session", _) => scalar!({"session":{"sessionId":case.name}}),
        ("attach_session", _) => scalar!({"runtimeInstanceId":RUNTIME}),
        ("session_rpc", Some("get_state")) => scalar!({"response":{"success":true,"data":{"isStreaming":false}}}),
        ("session_rpc", Some("get_messages")) => scalar!({"response":{"success":true,"data":{"messages":[]}}}),
        ("session_rpc", Some("prompt")) => scalar!({"response":{"success":true}}),
        ("hello" | "store_remote_grant" | "stop_session", _) => scalar!({}),
        _ => panic!("unexpected request on the inert transport"),
    };
    (
        scalar!({"type":"response", "id":frame["id"], "command":kind, "success":true, "data":data}),
        command == Some("prompt"),
    )
}

fn record_grant_frame(frame: &mut Scalar, case: Scenario, agent_dir: &Path) {
    let frame = frame.as_object_mut().unwrap();
    if let Some(token) = frame.remove("token") {
        let store = RemoteGrantStore::new(agent_dir);
        let token = token.as_str().map(JsString::from);
        let issued = store.find_issued_remote_grant_hash(token.as_ref()).is_some();
        frame.insert("token".into(), scalar!(issued));
    }
    if let Some(grant) = frame.remove("grant") {
        frame.insert("grant".into(), scalar!(grant.as_str() == Some(HELD)));
    }
    if let Some(parent) = frame.get_mut("parent") {
        // The runtime allocates the agent identity separately in each process.
        assert!(parent["agentId"].as_str().is_some_and(|id| !id.is_empty()));
        parent.as_object_mut().unwrap().remove("agentId");
    }
    if frame
        .get("type")
        .is_some_and(|kind| kind == "store_remote_grant" || kind == "stop_session")
        || frame.get("command").is_some_and(|command| command["type"] == "prompt")
    {
        frame.insert("issuedPairCount".into(), case.metadata(agent_dir)["pair"].clone());
    }
}

async fn native_spawn(test: &TestDir, ctx: ExtensionContext, case: Scenario) -> Scalar {
    let handles = create_multi_agent_runtime_handles();
    let store = store_with_persistence(test);
    let mut params = json!({"host":TARGET, "prompt":PROMPT, "displayName":"Fixture child"});
    if let Some(opt_in) = case.opt_in {
        params["grantHostAccess"] = json!(opt_in);
    }
    let result = spawn_agent(spawn_runtime_input(
        store,
        ctx,
        &handles,
        fake_factory("not remote", false),
        params,
    ))
    .await
    .expect("spawn should return tool details");
    let details = result.details.unwrap();
    let agent = &details["agent"];
    let id = agent["id"].as_string().unwrap();
    let dispatch = handles.dispatches.lock().unwrap().get(id).cloned();
    if let Some(dispatch) = dispatch {
        dispatch.await.unwrap();
    }
    scalar!({"dispatched":details["dispatched"].as_bool(), "error":agent["error"]["message"].as_string().map(JsString::to_utf8).transpose().unwrap()})
}

async fn native_reattach(ctx: ExtensionContext, case: Scenario) -> Scalar {
    let store = Arc::new(MultiAgentStore::new(Default::default()));
    let mut agent = empty_agent("inert-child");
    agent.lifecycle = AgentLifecycle::Running;
    agent.transcript = Some(AgentTranscriptMetadata {
        host: Some(TARGET.into()),
        session_id: case.name.into(),
        path: None,
    });
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let factory = create_remote_attached_session_factory(store);
    let result = factory
        .call(AttachedSessionDispatchInput {
            agent,
            ctx,
            session_path: "".into(),
            prompt: PROMPT.into(),
            signal: None,
            active_tool_call_id: None,
        })
        .await;
    match result {
        Ok(child) => {
            child.prompt(PROMPT.into(), false).await.unwrap();
            child.dispose().await.unwrap();
            scalar!({"error":null})
        }
        Err(error) => scalar!({"error": error.to_utf8().unwrap()}),
    }
}

fn call_frozen(request: &Scalar, agent_dir: &Path) -> Scalar {
    let mut oracle = oracle::TsOracle::spawn_with_environment(
        "remote-child-grant-oracle.mts",
        "packages/coding-agent/extensions/agents-core/src/contracts.ts",
        &[
            ("PI_APPROVED_DELTA", "1".into()),
            ("PI_CODING_AGENT_DIR", agent_dir.as_os_str().into()),
        ],
    );
    oracle.request(request)
}

async fn compare_lifecycle_case(listener: &UnixListener, case: Scenario, agent_dir: &Path) {
    let test = test_dir();
    let manager = SessionManager::in_memory(Some(&test.cwd.as_str().into()), None).unwrap();
    let parent = manager.get_session_id().to_utf8().unwrap();
    let (_runner, ctx) = fixture_context(&test, manager);
    case.seed(agent_dir, &parent);
    let native = async {
        if case.reattach {
            native_reattach(ctx, case).await
        } else {
            native_spawn(&test, ctx, case).await
        }
    };
    let (native_result, native_frames) = tokio::join!(native, inert_wire(listener, case, agent_dir));
    let native_metadata = case.metadata(agent_dir);

    let frozen = tempfile::tempdir().unwrap();
    let frozen_dir = frozen.path().to_owned();
    case.seed(&frozen_dir, &parent);
    let request = scalar!({"op":if case.reattach { "reattach" } else { "spawn" },
        "optIn":case.opt_in, "target":TARGET, "sessionId":case.name, "parent":parent, "cwd":test.cwd,
        "prompt":PROMPT});
    let mut frozen_result = tokio::task::spawn_blocking({
        let frozen_dir = frozen_dir.clone();
        move || call_frozen(&request, &frozen_dir)
    });
    // When the oracle fails before connecting, report its error rather than waiting on accept.
    let frozen_frames = tokio::select! {
        biased;
        frames = inert_wire(listener, case, &frozen_dir) => frames,
        result = &mut frozen_result => panic!("oracle exited before serving the inert socket: {:?}", result.unwrap()),
    };
    let frozen_result = frozen_result.await.unwrap();
    assert_eq!(native_frames, frozen_frames, "{} request sequence", case.name);
    assert_eq!(native_result, frozen_result, "{} tool outcome", case.name);
    assert_eq!(
        native_metadata,
        case.metadata(&frozen_dir),
        "{} issued metadata",
        case.name
    );
    assert_grant_lifetime(case, &native_frames, &native_metadata);
}

fn assert_grant_lifetime(case: Scenario, frames: &[Scalar], metadata: &Scalar) {
    assert_eq!(metadata["differentHost"], 1);
    assert_eq!(metadata["differentSession"], 1);
    let retained = matches!(
        (case.reattach, case.fail_at),
        (_, Some("start_session")) | (true, None | Some("hello"))
    );
    assert_eq!(metadata["pair"], if retained { 2 } else { 0 });
    for frame in frames {
        if frame["type"] == "store_remote_grant" {
            assert_eq!(frame["token"], true, "delivery carries an already issued token");
            assert_eq!(
                frame["issuedPairCount"], 3,
                "delivery follows issuance for the exact pair"
            );
        }
        if frame["command"]["type"] == "prompt" {
            assert_eq!(frame["issuedPairCount"], if case.opt_in == Some(true) { 3 } else { 0 });
        }
        if frame["type"] == "stop_session" {
            assert_eq!(frame["issuedPairCount"], 0, "revoke before requesting stop");
        }
    }
}

#[tokio::test]
async fn remote_child_grants_reject_unapproved_placement() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let padded_local_host = format!(" {} ", server_host_id().to_utf8().unwrap());
    let cases = [
        scalar!({"prompt":"work", "grantHostAccess":true}),
        scalar!({"prompt":"work", "host":padded_local_host, "grantHostAccess":true}),
        scalar!({"prompt":"work", "host":TARGET, "grantHostAccess":"true"}),
        scalar!({"prompt":"work", "grantHostAccess":null}),
    ];
    let oracle_dir = tempfile::tempdir().unwrap();
    let frozen = call_frozen(&scalar!({"op":"inspect", "cases":cases}), oracle_dir.path());
    let errors = frozen["errors"].as_array().unwrap();
    assert_eq!(errors.len(), cases.len());
    for (params, expected) in cases.into_iter().zip(errors) {
        let error = spawn_agent(spawn_runtime_input(
            Arc::clone(&store),
            ctx.clone(),
            &handles,
            fake_factory("must not dispatch", false),
            params.into(),
        ))
        .await
        .expect_err("invalid grant must fail before starting a child");
        assert_eq!(
            error.message,
            expected.as_str().expect("frozen validation must reject this request")
        );
    }
    assert!(store.list_agents().is_empty());
}

#[tokio::test]
async fn remote_child_grants_match_the_exact_frozen_lifecycle_over_an_inert_transport() {
    let agent_dir = private_agent_dir();
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    assert_eq!(runtime, agent_dir.parent().unwrap().join("run"));
    std::fs::create_dir_all(runtime.join("pi")).unwrap();
    let listener = UnixListener::bind(runtime.join("pi/server.sock")).expect("fresh inert socket");
    let default = Scenario {
        name: "default",
        opt_in: None,
        held: false,
        fail_at: None,
        reattach: false,
    };
    let opted = Scenario {
        name: "opted",
        opt_in: Some(true),
        held: true,
        ..default
    };
    let attached = Scenario {
        name: "reattached",
        reattach: true,
        ..default
    };
    for case in [
        opted,
        default,
        Scenario {
            name: "declined",
            opt_in: Some(false),
            held: true,
            ..default
        },
        Scenario {
            name: "delivery-failed",
            fail_at: Some("store_remote_grant"),
            ..opted
        },
        Scenario {
            name: "setup-attach-failed",
            fail_at: Some("attach_session"),
            ..opted
        },
        Scenario {
            name: "start-failed",
            fail_at: Some("start_session"),
            ..opted
        },
        attached,
        Scenario {
            name: "reattach-failed",
            fail_at: Some("attach_session"),
            ..attached
        },
        Scenario {
            name: "reattach-hub-open-failed",
            fail_at: Some("hello"),
            ..attached
        },
    ] {
        tokio::time::timeout(TIMEOUT, compare_lifecycle_case(&listener, case, &agent_dir))
            .await
            .unwrap_or_else(|_| panic!("{} timed out", case.name));
    }
}

#[tokio::test]
async fn remote_child_grants_are_copied_to_local_descendants_before_session_creation() {
    let test = test_dir();
    let agent_dir = private_agent_dir();
    let manager = SessionManager::in_memory(Some(&test.cwd.as_str().into()), None).unwrap();
    let parent = manager.get_session_id().to_utf8().unwrap();
    let store = RemoteGrantStore::new(&agent_dir);
    let frozen = tempfile::tempdir().unwrap();
    for host in [TARGET, OTHER] {
        for dir in [&agent_dir, frozen.path()] {
            RemoteGrantStore::new(dir)
                .store_held_remote_grant(&parent, &host.into(), &HELD.into())
                .unwrap();
        }
    }
    let frozen_copy = call_frozen(
        &scalar!({"op":"copy", "parent":parent, "sessionId":"inert-local-child",
        "cwd":test.cwd, "hosts":[TARGET, OTHER], "expectedHeld":HELD}),
        frozen.path(),
    );
    assert_eq!(frozen_copy, scalar!([true, true]));
    for host in [TARGET, OTHER] {
        let copied = RemoteGrantStore::new(frozen.path())
            .read_held_remote_grant("inert-local-child", &host.into())
            .unwrap();
        assert!(
            copied == Some(HELD.into()),
            "native store reads the frozen child's held value"
        );
    }
    let (_runner, ctx) = fixture_context(&test, manager);
    let factory = create_production_child_agent_session_factory(ProductionChildAgentSessionFactoryOptions {
        agent_dir: None,
        browser_agent_config_root: None,
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
        create_session_manager: Arc::new(|cwd, _, options| {
            SessionManager::in_memory(Some(cwd), Some(options)).map_err(|err| err.message().clone())
        }),
        create_session: Arc::new(move |input| {
            let child = input.session_manager.unwrap().get_session_id().to_utf8().unwrap();
            assert_ne!(child, parent);
            let seen = [TARGET, OTHER]
                .map(|host| store.read_held_remote_grant(&child, &host.into()).unwrap() == Some(HELD.into()));
            assert_eq!(scalar!(seen), frozen_copy, "child startup must see both held grants");
            Box::pin(async { Err("stop before creating an agent runtime".into()) })
        }),
    });
    let mut agent = empty_agent("local-child");
    agent.cwd = test.cwd.into();
    let result = factory
        .call(ChildAgentDispatchInput {
            active_tool_call_id: None,
            agent,
            context: SpawnContext::Fresh,
            ctx,
            prompt: PROMPT.into(),
            signal: None,
        })
        .await;
    assert!(matches!(result, Err(error) if error == "stop before creating an agent runtime"));
}
