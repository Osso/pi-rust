use super::*;
mod approval;
use crate::cli::server_command::{Client as ServerClient, RevisionCounters, ServerState};
use crate::core::session_archive_storage::archive_persisted_session;
use crate::core::session_control_db::with_control_db;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

fn accept(listener: &UnixListener) -> UnixStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                return stream;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(error) => panic!("fake daemon accept: {error}"),
        }
    }
}

fn fake_network(exchanges: Vec<(Value, Value)>) -> (String, thread::JoinHandle<()>) {
    let name = format!("pi-grants-test-{}", pi_ai::utils::random_uuid::random_uuid().unwrap());
    let address = SocketAddr::from_abstract_name(&name).unwrap();
    let listener = UnixListener::bind_addr(&address).unwrap();
    let server = thread::spawn(move || {
        for (expected, reply) in exchanges {
            let mut stream = accept(&listener);
            assert_eq!(
                rustix::net::sockopt::socket_peercred(&stream).unwrap().pid.as_raw_pid() as u32,
                std::process::id()
            );
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), expected);
            writeln!(stream, "{reply}").unwrap();
        }
    });
    (name, server)
}

fn fake_broker(path: &Path, exchanges: Vec<(Value, Value)>) -> thread::JoinHandle<()> {
    let listener = UnixListener::bind(path).unwrap();
    thread::spawn(move || {
        for (expected, payload) in exchanges {
            let mut stream = accept(&listener);
            assert_eq!(
                rustix::net::sockopt::socket_peercred(&stream).unwrap().pid.as_raw_pid() as u32,
                std::process::id()
            );
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).unwrap();
            let request: Value = rmp_serde::from_slice(&bytes).unwrap();
            assert_eq!(request["version"], 1);
            assert_eq!(request["operation"], expected);
            let response = json!({"version":1,"request_id":request["request_id"],"payload":payload});
            stream.write_all(&rmp_serde::to_vec_named(&response).unwrap()).unwrap();
        }
    })
}

fn network_rule(root: &str) -> Value {
    json!({"id":3,"rootRef":root,"destination":{"kind":"host","host":"example.org"},"port":443,"protocol":"tcp"})
}

#[test]
fn network_lists_and_revokes_exact_root_and_rule() {
    let (name, server) = fake_network(vec![
        (
            json!({"op":"list","rootRef":"aso/root"}),
            json!({"status":"ok","rules":[network_rule("aso/root")]}),
        ),
        (
            json!({"op":"revoke","rootRef":"aso/root","id":3}),
            json!({"status":"ok","removed":1}),
        ),
        (
            json!({"op":"revoke","rootRef":"aso/root"}),
            json!({"status":"ok","removed":0}),
        ),
    ]);
    let reply = network_request(&name, "aso/root", &GrantAction::List).unwrap();
    assert_eq!(reply["rules"][0]["id"], 3);
    assert_eq!(
        network_request(&name, "aso/root", &GrantAction::RevokeNetwork(Some(3))).unwrap()["removed"],
        1
    );
    assert_eq!(
        network_request(&name, "aso/root", &GrantAction::RevokeNetwork(None)).unwrap()["removed"],
        0
    );
    server.join().unwrap();
    assert_eq!(
        network_request(&name, "aso/root", &GrantAction::List).unwrap(),
        json!({"status":"unavailable"})
    );
}

fn seed(db: &JsString, id: &str, root: &str, path: &str) {
    with_control_db(db, |conn| {
        conn.execute("INSERT INTO session_metadata (session_path,id,cwd,root_ref,created_at,modified_at,message_count,first_message,updated_at) VALUES (?,?,'/tmp',?,'now','now',1,'hello','now')", [path,id,root])?;
        Ok(())
    }).unwrap();
}

fn state() -> ServerState {
    ServerState {
        workers: Default::default(),
        worker_hub_channels: Default::default(),
        server_instance_id: "test".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        allow_remote_execution: false,
        file_manager_pilot: false,
        authsudo_proof: None,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        hub_request: Mutex::new(None),
        spoke_link: Default::default(),
        clients: Default::default(),
        devices: None,
        crashed_sessions: None,
        worker_requests: None,
        restoring: Default::default(),
        logins: Default::default(),
    }
}

async fn call(db: &JsString, daemons: &GrantDaemons, request: Value) -> Value {
    call_with_state(db, daemons, request, &state()).await
}

fn capture_client(
    via_hub_link: bool,
) -> (
    crate::cli::server_command::SharedClient,
    tokio::sync::mpsc::UnboundedReceiver<JsValue>,
) {
    let (output, responses) = tokio::sync::mpsc::unbounded_channel();
    let client = Arc::new(Mutex::new(ServerClient {
        send: Arc::new(move |reply| output.send(reply).unwrap()),
        attachments: Default::default(),
        subscriptions: Default::default(),
        hub_client: None,
        via_hub_link,
        peer: crate::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }));
    (client, responses)
}

async fn call_with_state(db: &JsString, daemons: &GrantDaemons, request: Value, state: &ServerState) -> Value {
    let (client, mut responses) = capture_client(false);
    let frame = JsValue::from(request).into_object().unwrap();
    let ctx = CommandContext {
        frame: &frame,
        client: &client,
        state,
    };
    session_grants_with(&ctx, db, daemons.clone()).await.unwrap();
    let reply = responses.try_recv().unwrap();
    serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(&reply)).unwrap()
}

fn register_worker(state: &ServerState, id: &str) -> ProcessIdentity {
    let process = crate::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let worker = crate::cli::server_worker::test_worker();
    {
        let mut worker = worker.lock().unwrap();
        worker.session_id = id.into();
        worker.session_path = Some(format!("/{id}.jsonl").into());
        worker.process_identity = Some(process.clone());
    }
    state.workers.lock().unwrap().insert(id.into(), worker);
    process
}

fn authsudo_frame(id: &str, action: &str) -> Value {
    json!({"type":"session_grants","id":"a1","sessionId":id,"source":"authsudo","action":action})
}

#[tokio::test]
async fn authsudo_requires_a_local_main_root_and_a_live_worker_for_grant() {
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    let root = format!("{host}/root");
    seed(&db, "root", &root, "/root.jsonl");
    seed(&db, "child", &root, "/child.jsonl");
    seed(&db, "foreign", "other/foreign", "/foreign.jsonl");
    let daemons = GrantDaemons {
        authd: temp.path().join("fake.sock"),
        ..Default::default()
    };
    let grant = call(&db, &daemons, authsudo_frame("root", "grant")).await;
    assert_eq!(grant["error"]["code"], "not_server_session", "{grant}");
    for id in ["tool", "subagent", "archived"] {
        seed(&db, id, &format!("{host}/{id}"), &format!("/{id}.jsonl"));
    }
    with_control_db(&db, |db| {
        db.execute_batch(
            "UPDATE session_metadata SET tool_session=1 WHERE id='tool';
                          UPDATE session_metadata SET is_subagent=1 WHERE id='subagent';
                          UPDATE session_metadata SET archived_at='now' WHERE id='archived';",
        )?;
        Ok(())
    })
    .unwrap();
    for id in ["child", "foreign", "tool", "subagent", "archived"] {
        for action in ["list", "grant", "revoke", "list_config_access", "revoke_config_access"] {
            let rejected = call(&db, &daemons, authsudo_frame(id, action)).await;
            assert_eq!(rejected["error"]["code"], "not_allowed", "{rejected}");
        }
    }
}

#[tokio::test]
async fn authsudo_refuses_remote_routes_before_forwarding_or_looking_up_the_session() {
    for action in ["list", "grant", "revoke", "list_config_access", "revoke_config_access"] {
        for via_hub in [true, false] {
            let (client, mut replies) = capture_client(via_hub);
            let mut frame = authsudo_frame("no-such-session", action);
            if !via_hub {
                frame["hostId"] = json!("remote-test-host");
            }
            let frame = JsValue::from(frame).into_object().unwrap();
            crate::cli::server_command_handlers::handle_command(frame, client, &state()).await;
            let reply = replies.try_recv().unwrap();
            assert_eq!(reply["error"]["code"], JsValue::String("not_allowed".into()));
        }
    }
}

#[tokio::test]
async fn authsudo_rejects_selectors_and_stale_or_supplied_worker_identity() {
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    seed(&db, "root", &format!("{host}/root"), "/root.jsonl");
    let daemons = GrantDaemons {
        authd: temp.path().join("absent.sock"),
        ..Default::default()
    };
    let state = state();
    let process = register_worker(&state, "root");
    for field in ["scope", "ruleId", "workerPid", "startTime", "rootRef"] {
        let mut request = authsudo_frame("root", "grant");
        request[field] = json!(process.pid);
        let response = call_with_state(&db, &daemons, request, &state).await;
        assert_eq!(response["error"]["code"], "invalid_request", "{field}: {response}");
    }
    let worker = state.workers.lock().unwrap()[&JsString::from("root")].clone();
    worker
        .lock()
        .unwrap()
        .process_identity
        .as_mut()
        .unwrap()
        .start_time_ticks += 1;
    let rejected = call_with_state(&db, &daemons, authsudo_frame("root", "grant"), &state).await;
    assert_eq!(rejected["error"]["code"], "not_server_session", "{rejected}");
}

#[tokio::test]
async fn authsudo_list_and_revoke_use_raw_messagepack_without_a_worker() {
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    let root = format!("{host}/root");
    seed(&db, "root", &root, "/root.jsonl");
    let daemons = GrantDaemons {
        authd: temp.path().join("authd.sock"),
        ..Default::default()
    };
    let listener = UnixListener::bind(&daemons.authd).unwrap();
    let server = thread::spawn(move || {
        for (operation, response) in [
            ("List", json!({"State":true})),
            ("Revoke", json!({"State":false})),
            ("List", json!("Unavailable")),
            ("List", json!({"Error":"denied"})),
            ("List", json!({"State":"bad"})),
        ] {
            let mut stream = accept(&listener);
            let request: Value = rmp_serde::from_read(&mut stream).unwrap();
            assert_eq!(request, json!({"PiGrant":[root,operation]}));
            let bytes = rmp_serde::to_vec(&response).unwrap();
            stream.write_all(&bytes[..1]).unwrap();
            stream.write_all(&bytes[1..]).unwrap();
            assert_eq!(stream.read(&mut [0]).unwrap(), 0, "client did not finish after reply");
        }
    });
    for (action, granted) in [("list", true), ("revoke", false)] {
        let response = call(&db, &daemons, authsudo_frame("root", action)).await;
        assert_eq!(response["data"], json!({"status":"ok","granted":granted}));
    }
    let list = || call(&db, &daemons, authsudo_frame("root", "list"));
    assert_eq!(list().await["data"], json!({"status":"unavailable"}));
    let denied = list().await;
    assert_eq!(denied["error"]["code"], "grant_failed");
    assert!(denied["error"]["message"].as_str().unwrap().contains("denied"));
    assert_eq!(list().await["error"]["code"], "grant_failed");
    server.join().unwrap();
    assert_eq!(list().await["data"], json!({"status":"unavailable"}));
}

/// Incident 2026-12-30: a project session has no host control row, so its grant was always refused.
#[tokio::test]
async fn authsudo_grant_works_for_a_project_session_until_it_is_archived() {
    use crate::cli::server_attest::{ProcessRequest, attest_process};
    if !crate::cli::server_capability::tests::run_with_project_mapping() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    let saved = crate::cli::server_restore::owned_sessions_path()
        .unwrap()
        .to_utf8_lossy();
    let save = |archived: bool| {
        let record = json!({"sessionId":"kernel","cwd":"/home/osso/osso-kernel","name":"Osso Kernel",
            "projectFile":"/home/osso/osso-kernel/kernel.jsonl","archived":archived});
        std::fs::write(&saved, json!([record]).to_string()).unwrap();
    };
    save(false);
    let daemons = GrantDaemons {
        authd: temp.path().join("authd.sock"),
        ..Default::default()
    };
    let state = state();
    let process = register_worker(&state, "kernel");
    let root = format!("{host}/kernel");
    let expected = json!({"PiGrant":[root,{"Grant":[process.pid,process.start_time_ticks]}]});
    let listener = UnixListener::bind(&daemons.authd).unwrap();
    let server = thread::spawn(move || {
        let mut stream = accept(&listener);
        let request: Value = rmp_serde::from_read(&mut stream).unwrap();
        assert_eq!(request, expected);
        stream
            .write_all(&rmp_serde::to_vec(&json!({"State":true})).unwrap())
            .unwrap();
    });
    let granted = call_with_state(&db, &daemons, authsudo_frame("kernel", "grant"), &state).await;
    assert_eq!(granted["data"], json!({"status":"ok","granted":true}), "{granted}");
    server.join().unwrap();

    let worker = process.clone();
    let workers: crate::cli::server_attest::WorkerSnapshot =
        Arc::new(move || vec![(worker.clone(), JsString::from("kernel"))]);
    let attest = |process: &ProcessIdentity| {
        let request = ProcessRequest {
            pid: process.pid,
            start_time: process.start_time_ticks,
        };
        attest_process(request, &db, &host, &workers)
    };
    let known = attest(&process);
    assert_eq!(
        (&known["status"], &known["rootRef"], &known["authsudoGeneration"]),
        (&json!("known"), &json!(root), &json!(0)),
        "{known}"
    );
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let below = crate::core::runtime_process::read_process_identity(child.id()).unwrap();
    assert_eq!(attest(&below), json!({"status":"unknown"}));
    child.kill().unwrap();
    child.wait().unwrap();

    save(true);
    let refused = call_with_state(&db, &daemons, authsudo_frame("kernel", "list"), &state).await;
    assert_eq!(refused["error"]["code"], "not_allowed", "{refused}");
}

/// Incident 2026-12-30: another host reported only "grant off" for every refused check.
#[tokio::test]
async fn authsudo_grant_check_names_why_it_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let authd = temp.path().join("authd.sock");
    let listener = UnixListener::bind(&authd).unwrap();
    let server = thread::spawn(move || {
        for response in [json!({"State":true}), json!({"State":false}), json!({"Error":"denied"})] {
            let mut stream = accept(&listener);
            let _: Value = rmp_serde::from_read(&mut stream).unwrap();
            stream.write_all(&rmp_serde::to_vec(&response).unwrap()).unwrap();
        }
    });
    let check = || super::authsudo_grant(&authd, "host/root");
    assert_eq!(check().await, Ok(()));
    assert_eq!(check().await, Err("the grant is off".into()));
    assert_eq!(check().await, Err("authsudo: denied".into()));
    server.join().unwrap();
    assert_eq!(check().await, Err("authd is not available".into()));
}

#[tokio::test]
async fn config_access_lists_and_revokes_and_is_unavailable_with_an_older_authd() {
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    let root = format!("{host}/root");
    seed(&db, "root", &root, "/root.jsonl");
    let daemons = GrantDaemons {
        authd: temp.path().join("authd.sock"),
        ..Default::default()
    };
    let unavailable = json!({"status":"unavailable"});
    // An authd without these actions answers with an Error whose text is a list.
    let older = json!({"Error":["invalid request"]});
    let cases = [
        (
            "list_config_access",
            "ListConfigAccess",
            json!({"State":true}),
            json!({"status":"ok","granted":true}),
        ),
        (
            "revoke_config_access",
            "RevokeConfigAccess",
            json!({"State":false}),
            json!({"status":"ok","granted":false}),
        ),
        (
            "list_config_access",
            "ListConfigAccess",
            json!("Unavailable"),
            unavailable.clone(),
        ),
        (
            "list_config_access",
            "ListConfigAccess",
            older.clone(),
            unavailable.clone(),
        ),
        ("revoke_config_access", "RevokeConfigAccess", older, unavailable),
    ];
    let listener = UnixListener::bind(&daemons.authd).unwrap();
    let exchange = |operation: &'static str, response: Value| {
        let (listener, root) = (listener.try_clone().unwrap(), root.clone());
        thread::spawn(move || {
            let mut stream = accept(&listener);
            let request: Value = rmp_serde::from_read(&mut stream).unwrap();
            assert_eq!(request, json!({"PiGrant":[root,operation]}));
            stream.write_all(&rmp_serde::to_vec(&response).unwrap()).unwrap();
        })
    };
    for (action, operation, response, expected) in cases {
        let server = exchange(operation, response);
        let reply = call(&db, &daemons, authsudo_frame("root", action)).await;
        assert_eq!(reply["data"], expected, "{action}: {reply}");
        server.join().unwrap();
    }
    let server = exchange("RevokeConfigAccess", json!({"Error":"store is read-only"}));
    let failed = call(&db, &daemons, authsudo_frame("root", "revoke_config_access")).await;
    assert_eq!(failed["error"]["code"], "grant_failed", "{failed}");
    server.join().unwrap();
}

fn broker_list(root: &str) -> Value {
    json!({"type":"list_session_grants","parameters":{"root_ref":root}})
}

fn broker_revoke(root: &str, scope: Option<&str>) -> Value {
    json!({"type":"revoke_session_grant","parameters":{"root_ref":root,"scope":scope}})
}

#[tokio::test]
async fn server_session_grants_resolves_child_root_and_routes_list_revoke_unavailable() {
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    seed(&db, "child", "aso/root", "/child.jsonl");
    let broker = temp.path().join("broker.sock");
    let broker_task = fake_broker(
        &broker,
        vec![
            (
                broker_list("aso/root"),
                json!({"type":"session_grants","data":{"grants":[{"scope":"mysql:prod","label":"Production","granted_at":22}]}}),
            ),
            (
                broker_revoke("aso/root", Some("mysql:prod")),
                json!({"type":"session_grant_revoked","data":{"scopes":["mysql:prod"]}}),
            ),
        ],
    );
    let (network, network_task) = fake_network(vec![
        (
            json!({"op":"list","rootRef":"aso/root"}),
            json!({"status":"ok","rules":[network_rule("aso/root")]}),
        ),
        (
            json!({"op":"revoke","rootRef":"aso/root","id":3}),
            json!({"status":"ok","removed":1}),
        ),
    ]);
    let daemons = GrantDaemons {
        broker,
        network,
        authd: temp.path().join("unused.sock"),
    };
    let base = |source, action| json!({"type":"session_grants","id":"request","sessionId":"child","source":source,"action":action});
    let mut standalone = base("broker", "list");
    standalone["workerPid"] = json!(std::process::id());
    assert_eq!(
        call(&db, &daemons, standalone).await["error"]["message"],
        "Session grants need pi server"
    );
    let mut invalid = base("broker", "revoke");
    invalid["scope"] = Value::Null;
    assert_eq!(call(&db, &daemons, invalid).await["error"]["code"], "invalid_request");
    let response = call(&db, &daemons, base("broker", "list")).await;
    assert_eq!(
        response["data"]["grants"][0],
        json!({"scope":"mysql:prod","label":"Production","grantedAt":22})
    );
    let mut request = base("broker", "revoke");
    request["scope"] = json!("mysql:prod");
    assert_eq!(
        call(&db, &daemons, request).await["data"]["scopes"],
        json!(["mysql:prod"])
    );
    assert_eq!(
        call(&db, &daemons, base("network", "list")).await["data"]["rules"][0]["id"],
        3
    );
    let mut request = base("network", "revoke");
    request["ruleId"] = json!(3);
    assert_eq!(call(&db, &daemons, request).await["data"]["removed"], 1);
    broker_task.join().unwrap();
    network_task.join().unwrap();
    for source in ["broker", "network"] {
        let response = call(&db, &daemons, base(source, "list")).await;
        assert_eq!(response["success"], true);
        assert_eq!(response["data"]["status"], "unavailable");
    }
}

static ARCHIVE_CALLS: AtomicUsize = AtomicUsize::new(0);
struct ArchiveFixture {
    daemons: GrantDaemons,
    db: JsString,
}
static ARCHIVE_FIXTURE: OnceLock<ArchiveFixture> = OnceLock::new();

fn start_archive_daemons(
    directory: &Path,
    db: &JsString,
    roots: &[&str],
) -> (thread::JoinHandle<()>, thread::JoinHandle<()>) {
    let broker = directory.join("broker.sock");
    let broker_task = fake_broker(
        &broker,
        roots
            .iter()
            .copied()
            .map(|root| {
                (
                    broker_revoke(root, None),
                    json!({"type":"session_grant_revoked","data":{"scopes":["mysql:prod"]}}),
                )
            })
            .collect(),
    );
    let (network, network_task) = fake_network(
        roots
            .iter()
            .copied()
            .map(|root| {
                (
                    json!({"op":"revoke","rootRef":root}),
                    json!({"status":"ok","removed":1}),
                )
            })
            .collect(),
    );
    ARCHIVE_FIXTURE
        .set(ArchiveFixture {
            daemons: GrantDaemons {
                broker,
                network,
                authd: directory.join("unused.sock"),
            },
            db: db.clone(),
        })
        .ok()
        .unwrap();
    crate::core::session_grants::install_server_grant_revoker(|root| {
        let fixture = ARCHIVE_FIXTURE.get().unwrap();
        let (_, id) = root.split_once('/').unwrap();
        let path: String = with_control_db(&fixture.db, |db| {
            Ok(
                db.query_row("SELECT session_path FROM session_metadata WHERE id = ?", [id], |row| {
                    row.get(0)
                })?,
            )
        })
        .unwrap();
        assert!(Path::new(&path).exists());
        assert_eq!(
            crate::core::session_control_db::read_session_identity(&fixture.db, &id.into())
                .unwrap()
                .unwrap()
                .state,
            "active"
        );
        ARCHIVE_CALLS.fetch_add(1, Ordering::SeqCst);
        revoke_root_with(&fixture.daemons, root)
    });
    (broker_task, network_task)
}

#[tokio::test]
async fn archive_idle_archive_and_delete_revoke_only_roots_before_removal() {
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    let root_path = temp.path().join("root.jsonl");
    let child_path = temp.path().join("child.jsonl");
    let delete_path = temp.path().join("delete-root.jsonl");
    let delete_child_path = temp.path().join("delete-child.jsonl");
    let agent = temp.path().join("agent");
    let idle_directory = agent.join("sessions/project");
    std::fs::create_dir_all(&idle_directory).unwrap();
    let idle_path = idle_directory.join("idle-root.jsonl");
    let idle_child_path = idle_directory.join("idle-child.jsonl");
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    let root = format!("{host}/root");
    let delete_root = format!("{host}/delete-root");
    let idle_root = format!("{host}/idle-root");
    for (id, path, root) in [
        ("root", &root_path, &root),
        ("child", &child_path, &root),
        ("delete-root", &delete_path, &delete_root),
        ("delete-child", &delete_child_path, &delete_root),
        ("idle-root", &idle_path, &idle_root),
        ("idle-child", &idle_child_path, &idle_root),
    ] {
        std::fs::write(path, b"transcript").unwrap();
        seed(&db, id, root, path.to_str().unwrap());
    }
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    for path in [&idle_path, &idle_child_path] {
        std::fs::File::open(path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
    }
    let (broker_task, network_task) = start_archive_daemons(temp.path(), &db, &[&root, &delete_root, &idle_root]);
    archive_persisted_session(&db, &child_path.to_str().unwrap().into()).unwrap();
    assert_eq!(ARCHIVE_CALLS.load(Ordering::SeqCst), 0);
    archive_persisted_session(&db, &root_path.to_str().unwrap().into()).unwrap();
    assert_eq!(ARCHIVE_CALLS.load(Ordering::SeqCst), 1);
    assert!(!root_path.exists());
    use crate::core::session_delete::{SessionDeleteResult, delete_session_tree};
    for (path, expected_calls) in [(&delete_child_path, 1), (&delete_path, 2)] {
        assert!(matches!(
            delete_session_tree(&path.to_str().unwrap().into(), Some(&db)).await,
            SessionDeleteResult::Success { .. }
        ));
        assert_eq!(ARCHIVE_CALLS.load(Ordering::SeqCst), expected_calls);
        assert!(!path.exists());
    }
    use crate::core::session_archive_storage::{IdleSessionArchiveOptions, archive_idle_session_transcripts};
    let result = archive_idle_session_transcripts(
        &db,
        IdleSessionArchiveOptions {
            agent_dir: Some(agent.to_str().unwrap().into()),
            now: Some(1_800_000_000_000.0),
            current_session_path: None,
        },
    )
    .await
    .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.archived_paths.len(), 2);
    assert_eq!(ARCHIVE_CALLS.load(Ordering::SeqCst), 3);
    assert!(!idle_path.exists());
    assert!(!idle_child_path.exists());
    broker_task.join().unwrap();
    network_task.join().unwrap();
}
