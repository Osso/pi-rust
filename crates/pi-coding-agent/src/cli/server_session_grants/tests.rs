use super::*;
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
        server_instance_id: "test".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        allow_remote_execution: false,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        hub_request: Mutex::new(None),
        devices: None,
        crashed_sessions: None,
        restoring: Default::default(),
        logins: Default::default(),
    }
}

async fn call(db: &JsString, daemons: &GrantDaemons, request: Value) -> Value {
    let responses = Arc::new(Mutex::new(Vec::new()));
    let output = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(ServerClient {
        send: Arc::new(move |reply| output.lock().unwrap().push(reply)),
        attachments: Default::default(),
        subscriptions: Default::default(),
        hub_client: None,
        via_hub_link: false,
    }));
    let frame = JsValue::from(request).into_object().unwrap();
    let state = state();
    let ctx = CommandContext {
        frame: &frame,
        client: &client,
        state: &state,
    };
    session_grants_with(
        &ctx,
        db,
        GrantDaemons {
            broker: daemons.broker.clone(),
            network: daemons.network.clone(),
        },
    )
    .await
    .unwrap();
    let reply = responses.lock().unwrap().pop().unwrap();
    serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(&reply)).unwrap()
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
    let daemons = GrantDaemons { broker, network };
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
            daemons: GrantDaemons { broker, network },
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
            read_session_identity(&fixture.db, &id.into()).unwrap().unwrap().state,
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
