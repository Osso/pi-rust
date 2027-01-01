//! Grant lifecycle proof: an inert Unix peer observes requests but never starts a worker.

use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_coding_agent::bundled_extensions::agents_core::remote_child_session::create_remote_attached_session_factory;
use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionDispatchInput;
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
    fail_code: &'static str,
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
        if frame["type"] == "store_remote_grant" {
            // No attach or prompt may be sent before the peer acknowledges the grant.
            assert!(
                tokio::time::timeout(Duration::from_millis(50), lines.next_line())
                    .await
                    .is_err()
            );
        }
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
            "error":{"code":case.fail_code, "message":"Fixture refused the request"}}),
            false,
        );
    }
    let command = frame["command"]["type"].as_str();
    let data = match (kind, command) {
        ("start_session", _) => scalar!({"session":{"sessionId":case.name}}),
        ("attach_session", _) if case.reattach => scalar!({"runtimeInstanceId":RUNTIME}),
        ("attach_session", _) => {
            assert_eq!(frame["remoteChildQuestions"], true);
            scalar!({"runtimeInstanceId":RUNTIME,"remoteChildQuestions":true})
        }
        ("session_rpc", Some("get_state")) => scalar!({"response":{"success":true,"data":{"isStreaming":false}}}),
        ("session_rpc", Some("get_messages")) => scalar!({"response":{"success":true,"data":{"messages":[]}}}),
        ("session_rpc", Some("prompt")) => scalar!({"response":{"success":true}}),
        ("list_machines", _) => scalar!({"machines":[]}),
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
            recover_foreground: false,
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

fn expected_commands(case: Scenario) -> Vec<&'static str> {
    if case.reattach {
        return match case.fail_at {
            Some("hello") => vec!["hello"],
            Some("attach_session") => vec!["hello", "attach_session"],
            None => vec!["hello", "attach_session", "list_machines", "get_state", "get_messages"],
            _ => panic!("unknown reattach case"),
        };
    }
    let mut commands = vec!["hello", "start_session"];
    if case.fail_at == Some("start_session") {
        return commands;
    }
    if case.opt_in == Some(true) {
        commands.push("store_remote_grant");
        if case.fail_at == Some("store_remote_grant") {
            return commands;
        }
    }
    commands.push("attach_session");
    if case.fail_at == Some("attach_session") {
        return commands;
    }
    commands.extend(["list_machines", "prompt", "get_messages", "stop_session"]);
    commands
}

fn assert_grant_lifetime(case: Scenario, frames: &[Scalar], metadata: &Scalar, parent: &str, cwd: &str) {
    let commands: Vec<_> = frames
        .iter()
        .map(|frame| {
            frame["command"]["type"]
                .as_str()
                .unwrap_or_else(|| frame["type"].as_str().unwrap())
        })
        .collect();
    assert_eq!(commands, expected_commands(case), "{} command order", case.name);
    assert_eq!(metadata["differentHost"], 1);
    assert_eq!(metadata["differentSession"], 1);
    let retained = matches!(
        (case.reattach, case.fail_at),
        (_, Some("start_session")) | (true, None | Some("hello"))
    );
    assert_eq!(metadata["pair"], if retained { 2 } else { 0 });
    for frame in frames {
        match frame["type"].as_str().unwrap() {
            "start_session" => {
                assert_eq!(frame["hostId"], TARGET);
                assert_eq!(frame["cwd"], cwd);
                assert_eq!(frame["name"], "Fixture child");
                assert_eq!(frame["parent"]["sessionId"], parent);
                assert_eq!(frame["grant"], if case.held { scalar!(true) } else { Scalar::Null });
            }
            "store_remote_grant" => {
                assert_eq!(frame["hostId"], TARGET);
                assert_eq!(frame["sessionId"], case.name);
                assert_eq!(frame["grantorHostId"], server_host_id().to_utf8().unwrap());
                assert_eq!(frame["token"], true);
                assert_eq!(frame["issuedPairCount"], 3);
            }
            "attach_session" if case.reattach => assert!(frame.get("remoteChildQuestions").is_none(), "{frame}"),
            "stop_session" => {
                assert_eq!(frame["hostId"], TARGET);
                assert_eq!(frame["sessionId"], case.name);
                assert_eq!(frame["runtimeInstanceId"], RUNTIME);
                assert_eq!(frame["issuedPairCount"], 0);
            }
            "session_rpc" if frame["command"]["type"] == "prompt" => {
                assert_eq!(frame["issuedPairCount"], if case.opt_in == Some(true) { 3 } else { 0 });
                assert!(frame["command"]["message"].as_str().unwrap().starts_with(PROMPT));
            }
            _ => {}
        }
    }
}

async fn exercise_lifecycle_case(listener: &UnixListener, case: Scenario, agent_dir: &Path) {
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
    let (result, frames) = tokio::join!(native, inert_wire(listener, case, agent_dir));
    let metadata = case.metadata(agent_dir);
    assert_grant_lifetime(case, &frames, &metadata, &parent, &test.cwd);
    if let Some(failure) = case.fail_at {
        assert!(
            result["error"]
                .as_str()
                .unwrap()
                .contains("Fixture refused the request"),
            "{failure}: {result}"
        );
        if !case.reattach {
            assert_eq!(result["dispatched"], false);
        }
    } else {
        assert_eq!(result["error"], Scalar::Null);
        if !case.reattach {
            assert_eq!(result["dispatched"], true);
        }
    }
}

/// The link to the child's host drops again while the parent attaches after the first drop.
async fn exercise_link_drop_during_reattach(listener: &UnixListener, case: Scenario) {
    let test = test_dir();
    let manager = SessionManager::in_memory(Some(&test.cwd.as_str().into()), None).unwrap();
    let (_runner, ctx) = fixture_context(&test, manager);
    let wire = async {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        let mut attaches = 0;
        let mut stopped_by_error = false;
        while let Some(line) = lines.next_line().await.unwrap() {
            let frame: Scalar = serde_json::from_str(&line).unwrap();
            let (mut reply, _) = reply_to_frame(&frame, case);
            let mut link_events = Vec::new();
            if frame["type"] == "attach_session" {
                attaches += 1;
                if attaches == 2 {
                    let offline = Scenario {
                        fail_at: Some("attach_session"),
                        fail_code: "machine_offline",
                        ..case
                    };
                    reply = reply_to_frame(&frame, offline).0;
                }
            } else if frame["command"]["type"] == "get_state" && attaches == 1 {
                reply["data"]["response"]["data"]["isStreaming"] = true.into();
                link_events = vec!["offline", "online"];
            } else if frame["type"] == "stop_session" {
                stopped_by_error |= attaches < 3;
            }
            write.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            for status in link_events {
                let event = scalar!({"type":"machine_updated", "machine":{"hostId":TARGET, "status":status}});
                write.write_all(format!("{event}\n").as_bytes()).await.unwrap();
            }
        }
        (attaches, stopped_by_error)
    };
    let (result, (attaches, stopped_by_error)) = tokio::join!(native_reattach(ctx, case), wire);
    assert_eq!(result["error"], Scalar::Null);
    assert_eq!((attaches, stopped_by_error), (3, false));
}

/// A restarted parent asks for its child while the child's host is still offline.
async fn exercise_reattach_to_a_returning_host(listener: &UnixListener, agent_dir: &Path, back: Scenario) {
    let test = test_dir();
    let manager = SessionManager::in_memory(Some(&test.cwd.as_str().into()), None).unwrap();
    let parent = manager.get_session_id().to_utf8().unwrap();
    let (_runner, ctx) = fixture_context(&test, manager);
    back.seed(agent_dir, &parent);
    let away = Scenario {
        fail_at: Some("attach_session"),
        fail_code: "machine_offline",
        ..back
    };
    let wire = async {
        inert_wire(listener, away, agent_dir).await;
        inert_wire(listener, back, agent_dir).await
    };
    let (result, frames) = tokio::join!(native_reattach(ctx, back), wire);
    assert_eq!(result["error"], Scalar::Null);
    assert_grant_lifetime(back, &frames, &back.metadata(agent_dir), &parent, &test.cwd);
}

async fn exercise_root_dispatch(listener: &UnixListener, agent_dir: &Path) {
    use pi_coding_agent::core::session_control_db::register_server_session;
    let test = test_dir();
    let mut manager = SessionManager::create(&test.cwd.as_str().into(), None, None).unwrap();
    let db: JsString = test.control_db_path.clone().into();
    manager
        .set_metadata_control_db_path(Some(&db), Default::default())
        .unwrap();
    let persisted_root = "original-host/original-root";
    register_server_session(
        &db,
        manager.get_session_file().unwrap(),
        Some(persisted_root),
        false,
        None,
    )
    .unwrap();
    let parent_id = manager.get_session_id().to_utf8_lossy();
    let (_runner, ctx) = fixture_context(&test, manager);
    let case = Scenario {
        name: "nested-root",
        opt_in: None,
        held: false,
        fail_at: Some("start_session"),
        fail_code: "inert_failure",
        reattach: false,
    };
    let (_, frames) = tokio::join!(native_spawn(&test, ctx, case), inert_wire(listener, case, agent_dir));
    let start = frames.iter().find(|frame| frame["type"] == "start_session").unwrap();
    assert_eq!(start["parent"]["sessionId"], parent_id);
    assert_eq!(start["rootRef"], persisted_root);
}

/// A parked remote child with grants, as the control database holds it after a parent restart.
fn seed_unattached_remote_child(
    name: &'static str,
    agent_dir: &Path,
    test: &TestDir,
) -> (Scenario, Arc<MultiAgentStore>) {
    let case = Scenario {
        name,
        opt_in: Some(true),
        held: false,
        fail_at: None,
        fail_code: "inert_failure",
        reattach: false,
    };
    case.seed(agent_dir, "unused-parent");
    let store = store_with_persistence(test);
    let mut child = seed_parked_child(&store, test, "remote-child", name);
    child.transcript = Some(AgentTranscriptMetadata {
        host: Some(TARGET.into()),
        session_id: name.into(),
        path: None,
    });
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    let changed = db
        .execute(
            "UPDATE multi_agent_agents SET data = json_set(data, '$.transcript.host', ?) WHERE json_extract(data, '$.id') = 'remote-child'",
            [TARGET],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(db);
    (case, store)
}

fn assert_only_pair_revoked(case: Scenario, agent_dir: &Path) {
    assert_eq!(
        case.metadata(agent_dir),
        scalar!({"pair":0, "differentHost":1, "differentSession":1})
    );
}

/// After a restart the parent can close a remote child that it never attached to again.
#[tokio::test]
async fn closing_a_remote_child_without_runtime_revokes_its_grants() {
    let agent_dir = private_agent_dir();
    let test = test_dir();
    let (case, store) = seed_unattached_remote_child("closed-without-runtime", &agent_dir, &test);
    let child_id = JsString::from("remote-child");

    cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: child_id.clone(),
            reason: None,
        },
        &test.session_id,
    )
    .await
    .unwrap();

    assert_eq!(store.get_agent(&child_id).unwrap().lifecycle, AgentLifecycle::Aborted);
    assert_only_pair_revoked(case, &agent_dir);
}

/// pi server archives an ended session without looking at its children.
#[test]
fn archiving_a_parent_revokes_the_grants_of_its_active_remote_child() {
    let agent_dir = private_agent_dir();
    let test = test_dir();
    let (case, _store) = seed_unattached_remote_child("archived-parent", &agent_dir, &test);
    let path = test.session_path.to_utf8().unwrap();
    if !Path::new(&path).exists() {
        std::fs::write(&path, "{}\n").unwrap();
    }

    pi_coding_agent::core::session_archive_storage::archive_persisted_session(
        &JsString::from(&test.control_db_path),
        &test.session_path,
    )
    .unwrap();

    assert_only_pair_revoked(case, &agent_dir);
}

/// The tool also stops the worker on the other host, and says so when it cannot.
async fn exercise_close_of_an_unattached_child(
    listener: &UnixListener,
    agent_dir: &Path,
    fail_at: Option<&'static str>,
) {
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::close_agent;
    let test = test_dir();
    let name = if fail_at.is_some() {
        "close-stop-failed"
    } else {
        "close-stops-worker"
    };
    let (case, store) = seed_unattached_remote_child(name, agent_dir, &test);
    let manager = SessionManager::in_memory(Some(&test.cwd.as_str().into()), None).unwrap();
    let (_runner, ctx) = fixture_context(&test, manager);
    let handles = create_multi_agent_runtime_handles();
    let params = CancelAgentParams {
        agent_id: "remote-child".into(),
        reason: None,
    };
    let (result, frames) = tokio::join!(
        close_agent(&store, &handles, &params, &test.session_id, &ctx),
        inert_wire(
            listener,
            Scenario {
                fail_at,
                reattach: true,
                ..case
            },
            agent_dir
        )
    );
    let result = serde_json::to_string(&result.unwrap().content).unwrap();
    let commands: Vec<_> = frames.iter().map(|frame| frame["type"].as_str().unwrap()).collect();
    assert_eq!(commands, ["hello", "attach_session", "stop_session"]);
    assert!(result.contains("Cancelled Idle child."), "{result}");
    assert_eq!(result.contains("may still run"), fail_at.is_some(), "{result}");
    assert_only_pair_revoked(case, agent_dir);
}

#[tokio::test]
async fn remote_child_grants_follow_exact_delivery_and_revocation_lifecycle() {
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
        fail_code: "inert_failure",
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
    exercise_root_dispatch(&listener, &agent_dir).await;
    for fail_at in [None, Some("stop_session")] {
        tokio::time::timeout(
            TIMEOUT,
            exercise_close_of_an_unattached_child(&listener, &agent_dir, fail_at),
        )
        .await
        .expect("the close did not reach the other host");
    }
    let returning = Scenario {
        name: "reattach-host-returns",
        ..attached
    };
    tokio::time::timeout(
        TIMEOUT,
        exercise_reattach_to_a_returning_host(&listener, &agent_dir, returning),
    )
    .await
    .expect("the parent did not try again");
    let dropping = Scenario {
        name: "reattach-link-drops",
        ..attached
    };
    tokio::time::timeout(TIMEOUT, exercise_link_drop_during_reattach(&listener, dropping))
        .await
        .expect("the parent did not attach again");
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
        tokio::time::timeout(TIMEOUT, exercise_lifecycle_case(&listener, case, &agent_dir))
            .await
            .unwrap_or_else(|_| panic!("{} timed out", case.name));
    }
}
