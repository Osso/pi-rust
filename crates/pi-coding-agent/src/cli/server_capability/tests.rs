use super::*;
use crate::cli::server_capability_cli::{key_fingerprint, parse_sign_args, request_token};
use crate::core::runtime_process::read_process_identity;
use crate::core::session_control_db::{
    SessionCapability, archive_session, register_server_session, with_control_db, write_project_capability,
};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use std::sync::atomic::{AtomicBool, Ordering};

struct Fixture {
    _relay: Relay,
    _dir: tempfile::TempDir,
    db: JsString,
    name: std::path::PathBuf,
    state: Arc<ServerState>,
    allowed: Arc<AtomicBool>,
    browser: Arc<AtomicBool>,
    ungranted: Arc<AtomicBool>,
}

/// A signer that attests this test process as session `root` when `attested`.
fn fixture(attested: bool) -> Fixture {
    fixture_for(attested, false)
}

fn fixture_for(attested: bool, project: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = JsString::from(dir.path().join("control.sqlite").to_str().unwrap());
    with_control_db(&db, |conn| {
        conn.execute("INSERT INTO session_metadata (session_path,id,cwd,name,root_ref,created_at,modified_at,message_count,first_message,updated_at) VALUES ('/root.jsonl','root','/tmp','Fix login','test-host/root','now','now',0,'','now')", [])?;
        Ok(())
    })
    .unwrap();
    register_server_session(&db, &"/root.jsonl".into(), None, false, None).unwrap();
    let state = crate::cli::server_daemon::test_mailbox_state();
    if attested {
        register_fixture_worker(&state, "root", std::process::id(), project);
    }
    let allowed = Arc::new(AtomicBool::new(true));
    let browser = Arc::new(AtomicBool::new(true));
    let ungranted = Arc::new(AtomicBool::new(false));
    let (computer_use_flag, browser_flag) = (Arc::clone(&allowed), Arc::clone(&browser));
    let ungranted_flag = Arc::clone(&ungranted);
    let permission: Permission = Arc::new(move |session: JsString, capability: SessionCapability| {
        let flag = match capability {
            SessionCapability::ComputerUse => &computer_use_flag,
            SessionCapability::BrowserUse => &browser_flag,
            other => panic!("the signer never asks for {other:?}"),
        };
        let access = if ungranted_flag.load(Ordering::SeqCst) {
            Access::NoRemoteGrant {
                origin: "aso/origin".into(),
            }
        } else {
            Access::from(flag.load(Ordering::SeqCst) && session == "root")
        };
        Box::pin(async move { Ok(access) })
    });
    let key = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8v1(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
    let signer = Signer {
        key: CapabilityKey::from_pkcs8(key.as_ref()).unwrap(),
        host: "test-host".into(),
        db: db.clone(),
        state: Arc::clone(&state),
        permission,
    };
    let uid = rustix::process::getuid().as_raw();
    let host_uid = if project { uid + 1 } else { uid };
    let directory = dir.path().join("project-models");
    let name = directory.join(SOCKET);
    let relay = bind(&directory, host_uid, Ok(signer)).unwrap();
    Fixture {
        _dir: dir,
        db,
        name,
        state,
        allowed,
        browser,
        ungranted,
        _relay: relay,
    }
}

fn register_fixture_worker(state: &ServerState, id: &str, pid: u32, project: bool) -> JsString {
    let path: JsString = if project {
        format!("/home/osso/alpha/{id}.jsonl")
    } else {
        format!("/{id}.jsonl")
    }
    .into();
    let worker = crate::cli::server_worker::test_worker();
    {
        let mut worker = worker.lock().unwrap();
        worker.session_id = id.into();
        worker.session_path = Some(path.clone());
        worker.process_identity = Some(read_process_identity(pid).unwrap());
        worker.project_worker = project;
        worker.cwd = "/home/osso/alpha/src".into();
        if project {
            worker.deployment = Some(server_deployments::Lease::new(format!("pi-project-{id}.scope")));
        }
    }
    state.workers.lock().unwrap().insert(id.into(), worker);
    path
}

const ARGUMENT_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

#[tokio::test]
async fn missing_broker_keeps_capability_socket_available_with_explicit_errors() {
    let dir = tempfile::tempdir().unwrap();
    let key = CapabilityKey::load(&dir.path().join("missing.sock"));
    let name = dir.path().join(SOCKET);
    let failure = key.err().expect("missing broker");
    let _relay = bind(dir.path(), rustix::process::getuid().as_raw(), Err(failure)).unwrap();
    let op = browser_op().as_object().unwrap().clone();
    for result in [key_fingerprint(&name).await, request_token(&name, "browser", op).await] {
        let message = result.unwrap_err();
        assert!(message.starts_with("unavailable: Secrets Broker:"), "{message}");
    }
}

fn browser_op() -> Value {
    json!({"command":"click","tab":"7","instance":"none","argument":ARGUMENT_SHA256})
}

async fn sign(fixture: &Fixture, verifier: &str, op: Value) -> Value {
    let frame = json!({"type":"sign","verifier":verifier,"op":op});
    super::super::server_capability_cli::call(&fixture.name, &frame)
        .await
        .unwrap()
}

/// The payload of `token` after checking its signature with `public_key` (standard base64).
fn verified_payload(token: &str, public_key: &str) -> Value {
    let parts = token.split('.').collect::<Vec<_>>();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], "pcap1");
    let payload = URL_SAFE_NO_PAD.decode(parts[1]).unwrap();
    let signature = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let signed = [b"pi-capability-v1\n".as_slice(), &payload].concat();
    UnparsedPublicKey::new(&ED25519, STANDARD.decode(public_key).unwrap())
        .verify(&signed, &signature)
        .expect("token signature verifies with the server public key");
    serde_json::from_slice(&payload).unwrap()
}

#[tokio::test]
async fn signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key() {
    let fixture = fixture(true);
    let key = super::super::server_capability_cli::call(&fixture.name, &json!({"type":"public_key"}))
        .await
        .unwrap();
    assert_eq!(key["status"], "ok");
    assert_eq!(key["algorithm"], "ed25519");
    assert_eq!(key["host"], "test-host");
    let public_key = key["publicKey"].as_str().unwrap();
    let raw = STANDARD.decode(public_key).unwrap();
    assert_eq!(raw.len(), 32);
    let fingerprint = key["fingerprint"].as_str().unwrap();
    assert_eq!(fingerprint, super::super::server_capability_token::fingerprint(&raw));
    assert!(fingerprint.starts_with("SHA256:") && fingerprint.len() == 7 + 43);

    let reply = sign(&fixture, "browser", browser_op()).await;
    assert_eq!(reply["status"], "ok");
    let payload = verified_payload(reply["token"].as_str().unwrap(), public_key);
    let issued = payload["issuedAtMs"].as_u64().unwrap();
    assert_eq!(payload["expiresAtMs"].as_u64().unwrap(), issued + 60_000);
    let nonce = URL_SAFE_NO_PAD.decode(payload["nonce"].as_str().unwrap()).unwrap();
    assert_eq!(nonce.len(), 16);
    let expected = json!({
        "v":1,"host":"test-host","fingerprint":fingerprint,"verifier":"browser","capability":"browser",
        "sessionId":"root","sessionName":"Fix login","rootRef":"test-host/root","op":browser_op(),
        "nonce":payload["nonce"],"issuedAtMs":issued,"expiresAtMs":issued + 60_000
    });
    assert_eq!(payload, expected);

    let niri = sign(&fixture, "niri", json!({"action":"focus-window","window":"12"})).await;
    let payload = verified_payload(niri["token"].as_str().unwrap(), public_key);
    assert_eq!(payload["capability"], "computer-use");
    assert_eq!(payload["op"], json!({"action":"focus-window","window":"12"}));
}

#[tokio::test]
async fn capability_cli_reaches_the_shared_filesystem_socket() {
    let fixture = fixture(true);
    let path = fixture._dir.path().join("project-models/capability.sock");
    let mut socket = UnixStream::connect(path).await.unwrap();
    socket.write_all(b"{\"type\":\"public_key\"}\n").await.unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&reply).unwrap()["status"], "ok");
}

pub(in crate::cli) fn run_with_project_mapping() -> bool {
    const CHILD: &str = "PI_TEST_PROJECT_SIGN";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, "1")
            .env("PI_CODING_AGENT_DIR", dir.path())
            .env("PI_PROJECTS_MAPPING", dir.path().join("projects"))
            .env("PI_PROJECT_SESSIONS", dir.path().join("sessions"))
            .env("PI_PROJECT_NETWORK_COMMAND", "false")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return false;
    }
    true
}

async fn assert_deploy_rejects_invalid_peers(
    peer: &Fixture,
    mapping: &std::path::Path,
    uid: u32,
    op: &Value,
    registered: &str,
) {
    for rows in [
        format!("beta {uid} /beta\n"),
        format!("alpha {uid} /alpha\nbeta {uid} /beta\n"),
    ] {
        std::fs::write(mapping, rows).unwrap();
        let denied = sign(peer, "deploy", op.clone()).await;
        assert_eq!(denied["code"], "unknown_session");
        assert!(denied.get("token").is_none());
    }
    std::fs::write(mapping, registered).unwrap();
    let frame = json!({"type":"sign","verifier":"deploy","op":op,"projectId":"beta"});
    let denied = super::super::server_capability_cli::call(&peer.name, &frame)
        .await
        .unwrap();
    assert_eq!(denied["code"], "invalid_request");
    assert!(denied.get("token").is_none());
}

fn assert_activation_claims(payload: &Value, op: &Value) {
    assert_eq!(payload["projectId"], "alpha");
    assert_eq!(payload["sessionId"], "root");
    assert_eq!(payload["rootRef"], "test-host/root");
    assert_eq!(payload["verifier"], "deploy");
    assert_eq!(payload["capability"], "deploy");
    assert_eq!(&payload["op"], op);
    assert_eq!(
        payload["expiresAtMs"].as_u64().unwrap(),
        payload["issuedAtMs"].as_u64().unwrap() + 60_000
    );
}

#[tokio::test]
async fn deploy_signs_only_for_a_unique_managed_peer_and_rejects_claimed_identity() {
    if !run_with_project_mapping() {
        return;
    }
    let uid = rustix::process::getuid().as_raw();
    let mapping = std::path::PathBuf::from(std::env::var_os("PI_PROJECTS_MAPPING").unwrap());
    let op = json!({"action":"app.activate","hostId":"sakuin","appId":"sakuin.org",
        "releaseDigest":format!("sha256:{ARGUMENT_SHA256}")});
    let host = fixture(true);
    assert_eq!(sign(&host, "deploy", op.clone()).await["code"], "not_allowed");
    let peer = fixture_for(true, true);
    let registered = format!("alpha {uid} /unrelated\n");
    assert_deploy_rejects_invalid_peers(&peer, &mapping, uid, &op, &registered).await;
    let root: JsString = "root".into();
    let root_worker = peer.state.workers.lock().unwrap()[&root].clone();
    let root_path = root_worker.lock().unwrap().session_path.clone().unwrap();
    write_project_capability(&peer.db, SessionCapability::LocalNetwork, &root_path, &root, true).unwrap();
    let request_deploy = || sign(&peer, "deploy", op.clone());
    assert_deploy_denied(request_deploy().await, "LAN use alone does not grant deploy permission");

    let sibling = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let sibling_path = register_fixture_worker(&peer.state, "sibling", sibling.id().unwrap(), true);
    let sibling_id = "sibling".into();
    for permission in ReleasePermission::ALL {
        permission
            .write(&peer.db, &sibling_path, &sibling_id, "alpha", true)
            .unwrap();
    }
    assert_deploy_denied(request_deploy().await, "a session cannot use a sibling's grant");

    peer.allowed.store(false, Ordering::SeqCst);
    peer.browser.store(false, Ordering::SeqCst);
    let deployments = ReleasePermission::Deployments;
    deployments.write(&peer.db, &root_path, &root, "alpha", true).unwrap();
    let lease = root_worker.lock().unwrap().deployment.take();
    let missing = request_deploy().await;
    assert_eq!(
        missing["code"], "unavailable",
        "a saved choice needs a live lease: {missing}"
    );
    root_worker.lock().unwrap().deployment = lease;

    let key = key_fingerprint(&peer.name).await.unwrap();
    let public = key.lines().nth(1).unwrap().split_whitespace().nth(1).unwrap();
    let reply = request_deploy().await;
    assert_eq!(reply["status"], "ok", "{reply}");
    let payload = verified_payload(reply["token"].as_str().unwrap(), public);
    assert_activation_claims(&payload, &op);

    let logs = json!({"action":"app.logs", "hostId":"sakuin", "appId":"sakuin.org"});
    let request_logs = || sign(&peer, "deploy", logs.clone());
    assert_deploy_denied(
        request_logs().await,
        "deployments or a sibling cannot authorize app.logs",
    );
    let journal = ReleasePermission::Journal;
    journal.write(&peer.db, &root_path, &root, "alpha", true).unwrap();
    let journal_reply = request_logs().await;
    let log_claims = verified_payload(journal_reply["token"].as_str().unwrap(), public);
    assert_eq!(log_claims["op"], logs);
    assert_eq!(log_claims["verifier"], "deploy");
    assert_eq!(log_claims["capability"], "deploy");
    assert_eq!(log_claims["projectId"], "alpha");
    assert_eq!(log_claims["v"], 1);
    journal.write(&peer.db, &root_path, &root, "alpha", false).unwrap();
    assert_deploy_denied(request_logs().await, "journal revoked with deployments still enabled");
    assert_eq!(request_deploy().await["status"], "ok");
    let other = uid.wrapping_add(1);
    for invalid in [
        format!("alpha {other} /duplicate"),
        format!("beta {other} /beta\ngamma {other} /gamma"),
        format!("beta {other} relative"),
    ] {
        std::fs::write(&mapping, format!("{registered}{invalid}\n")).unwrap();
        assert_deploy_denied(request_deploy().await, "project registry must still be valid");
    }
    std::fs::write(&mapping, registered).unwrap();
    deployments.write(&peer.db, &root_path, &root, "alpha", false).unwrap();
    assert_deploy_denied(request_deploy().await, "revoking permission stops new tokens");
    assert_deploy_denied(request_logs().await, "LAN alone cannot grant journal access");
    write_project_capability(&peer.db, SessionCapability::LocalNetwork, &root_path, &root, false).unwrap();
    journal.write(&peer.db, &root_path, &root, "alpha", true).unwrap();
    assert_eq!(request_logs().await["status"], "ok");
    assert_deploy_denied(request_deploy().await, "journal cannot grant activation");
    assert_deploy_denied(
        sign(
            &peer,
            "deploy",
            json!({"action":"app.status","hostId":"sakuin","appId":"sakuin.org"}),
        )
        .await,
        "journal cannot grant status",
    );
    root_worker.lock().unwrap().deployment = None;
    let missing = request_logs().await;
    assert_eq!(
        missing["code"], "unavailable",
        "journal needs a live endpoint lease: {missing}"
    );
}

/// Runs the calling test in a child process whose fixture helper and scopes are in the returned directory.
fn run_with_network_helper() -> Option<std::path::PathBuf> {
    if let Some(root) = std::env::var_os("PI_PROJECT_SCOPE_CGROUP_ROOT") {
        return Some(root.into());
    }
    let dir = tempfile::tempdir().unwrap();
    let helper = dir.path().join("helper");
    // Records the call, then waits while `hold` exists and fails while `refuse` exists.
    let script = "#!/bin/sh\ncd \"$(dirname \"$0\")\"\necho \"$1 $2\" >> calls\n\
        while [ -e hold ]; do sleep 0.05; done\n\
        if [ -e refuse ]; then echo refused by test >&2; exit 65; fi\n";
    std::fs::write(&helper, script).unwrap();
    std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let uid = rustix::process::getuid().as_raw();
    std::fs::write(dir.path().join("projects"), format!("alpha {uid} /alpha\n")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env("PI_PROJECT_SCOPE_CGROUP_ROOT", dir.path())
        .env("PI_PROJECT_NETWORK_COMMAND", &helper)
        .env("PI_PROJECTS_MAPPING", dir.path().join("projects"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed; 0 failed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

/// The managed session `root` as a server restart leaves it: choice on, new worker scope, no lease.
fn restarted_session(
    helper: &std::path::Path,
    permission: ReleasePermission,
) -> (Fixture, crate::cli::server_command::SharedWorker) {
    let fixture = fixture_for(true, true);
    let root: JsString = "root".into();
    let worker = fixture.state.workers.lock().unwrap()[&root].clone();
    let pid = std::process::id();
    std::fs::write(helper.join(pid.to_string()), "0::/pi-project-root.scope").unwrap();
    let path = {
        let mut worker = worker.lock().unwrap();
        worker.pid = Some(pid);
        worker.deployment = None;
        worker.session_path.clone().unwrap()
    };
    permission.write(&fixture.db, &path, &root, "alpha", true).unwrap();
    (fixture, worker)
}

fn deploy_status_op() -> Value {
    json!({"action":"app.status","hostId":"sakuin","appId":"sakuin.org"})
}

fn helper_calls(helper: &std::path::Path) -> String {
    std::fs::read_to_string(helper.join("calls")).unwrap_or_default()
}

/// agent-server, 2026-12-23: signing before the first lease after a restart said "Deploy is off".
#[tokio::test]
async fn signing_after_a_restart_gets_the_missing_lease_first() {
    let Some(helper) = run_with_network_helper() else {
        return;
    };
    let (fixture, worker) = restarted_session(&helper, ReleasePermission::Deployments);
    let reply = sign(&fixture, "deploy", deploy_status_op()).await;
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(helper_calls(&helper), "pi-project-root.scope deploy-on\n");
    assert_eq!(sign(&fixture, "deploy", deploy_status_op()).await["status"], "ok");
    assert_eq!(helper_calls(&helper).lines().count(), 1, "the lease is kept");
    let logs = json!({"action":"app.logs","hostId":"sakuin","appId":"sakuin.org"});
    let denied = sign(&fixture, "deploy", logs.clone()).await;
    assert_eq!(denied["message"], "Journal access is off for session root");

    let path = worker.lock().unwrap().session_path.clone().unwrap();
    worker.lock().unwrap().deployment = None;
    let journal = ReleasePermission::Journal;
    journal
        .write(&fixture.db, &path, &"root".into(), "alpha", true)
        .unwrap();
    assert_eq!(
        sign(&fixture, "deploy", logs).await["status"],
        "ok",
        "journal access gets the lease too"
    );
}

/// Each registration holds the helper for seconds, so a signature must not wait for all of them.
#[tokio::test]
async fn signing_goes_ahead_of_queued_registrations() {
    let Some(helper) = run_with_network_helper() else {
        return;
    };
    let (fixture, _) = restarted_session(&helper, ReleasePermission::Deployments);
    let mut processes = Vec::new();
    let mut registrations = JoinSet::new();
    std::fs::write(helper.join("hold"), "").unwrap();
    for name in ["one", "two", "three"] {
        let process = tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = process.id().unwrap();
        processes.push(process);
        std::fs::write(helper.join(pid.to_string()), format!("0::/pi-project-{name}.scope")).unwrap();
        let path = register_fixture_worker(&fixture.state, name, pid, true);
        let id: JsString = name.into();
        ReleasePermission::Deployments
            .write(&fixture.db, &path, &id, "alpha", true)
            .unwrap();
        let worker = fixture.state.workers.lock().unwrap()[&id].clone();
        worker.lock().unwrap().pid = Some(pid);
        let state = Arc::clone(&fixture.state);
        registrations.spawn(async move { server_deployments::register(&state, &id, &worker).await });
    }
    while helper_calls(&helper).is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let release = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::remove_file(helper.join("hold")).unwrap();
    };
    let (reply, ()) = tokio::join!(sign(&fixture, "deploy", deploy_status_op()), release);
    assert_eq!(reply["status"], "ok", "{reply}");
    while registrations.join_next().await.is_some() {}
    let calls = helper_calls(&helper);
    assert_eq!(calls.lines().nth(1), Some("pi-project-root.scope deploy-on"), "{calls}");
    assert_eq!(calls.lines().count(), 4, "{calls}");
}

#[tokio::test]
async fn signing_without_a_lease_or_a_readable_choice_never_says_off() {
    let Some(helper) = run_with_network_helper() else {
        return;
    };
    let (fixture, _) = restarted_session(&helper, ReleasePermission::Deployments);
    std::fs::write(helper.join("refuse"), "").unwrap();
    let refused = sign(&fixture, "deploy", deploy_status_op()).await;
    assert_eq!(refused["code"], "unavailable", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("no network lease") && message.contains("refused by test"),
        "{message}"
    );

    with_control_db(&fixture.db, |db| {
        Ok(db.execute_batch("ALTER TABLE session_deployment_permissions RENAME COLUMN project_id TO unknown")?)
    })
    .unwrap();
    let unreadable = sign(&fixture, "deploy", deploy_status_op()).await;
    assert_eq!(unreadable["code"], "unavailable", "{unreadable}");
    assert!(
        !unreadable["message"].as_str().unwrap().contains(" is off"),
        "{unreadable}"
    );
}

#[tokio::test]
async fn deploy_signs_for_a_listed_host_session_with_the_listed_project() {
    if !run_with_project_mapping() {
        return;
    }
    let listed = std::env::var_os("PI_PROJECT_SESSIONS").unwrap();
    let op = json!({"action":"app.activate","hostId":"aso","appId":"enpass-gui",
        "releaseDigest":format!("sha256:{ARGUMENT_SHA256}")});
    let host = fixture(true);
    let deploy = || sign(&host, "deploy", op.clone());
    let (path, root): (JsString, JsString) = ("/root.jsonl".into(), "root".into());
    let allow = |project: &str, enabled| {
        ReleasePermission::Deployments
            .write(&host.db, &path, &root, project, enabled)
            .unwrap();
    };
    allow("enpass-gui", true);
    assert_deploy_denied(deploy().await, "a saved choice does not replace the missing list");
    std::fs::write(&listed, "enpass-gui another-session\n").unwrap();
    assert_deploy_denied(deploy().await, "another session is listed");

    std::fs::write(&listed, "# aso apps\nenpass-gui root\n").unwrap();
    let key = key_fingerprint(&host.name).await.unwrap();
    let public = key.lines().nth(1).unwrap().split_whitespace().nth(1).unwrap();
    let reply = deploy().await;
    assert_eq!(reply["status"], "ok", "{reply}");
    let payload = verified_payload(reply["token"].as_str().unwrap(), public);
    assert_eq!(payload["projectId"], "enpass-gui");
    assert_eq!(payload["sessionId"], "root");
    assert_eq!(payload["op"], op);
    let logs = json!({"action":"app.logs","hostId":"aso","appId":"enpass-gui"});
    assert_deploy_denied(sign(&host, "deploy", logs).await, "journal access is a separate choice");
    let browser = sign(&host, "browser", browser_op()).await;
    let payload = verified_payload(browser["token"].as_str().unwrap(), public);
    assert!(payload.get("projectId").is_none());

    for invalid in ["other root", "Bad-Name third", "lonely", "one two three"] {
        std::fs::write(&listed, format!("enpass-gui root\n{invalid}\n")).unwrap();
        assert_deploy_denied(deploy().await, invalid);
    }
    std::fs::write(&listed, "other root\n").unwrap();
    assert_deploy_denied(deploy().await, "the choice belongs to the project it was made for");
    std::fs::write(&listed, "enpass-gui root\n").unwrap();
    let worker = host.state.workers.lock().unwrap()[&root].clone();
    worker.lock().unwrap().tool_session = true;
    assert_deploy_denied(deploy().await, "a tool worker has no grant");
    worker.lock().unwrap().tool_session = false;
    allow("enpass-gui", false);
    assert_deploy_denied(deploy().await, "the choice is off");
}

fn assert_deploy_denied(reply: Value, reason: &str) {
    assert_eq!(reply["code"], "not_allowed", "{reason}");
    assert!(reply.get("token").is_none());
}

#[tokio::test]
async fn project_peer_must_own_the_attested_worker_and_hold_the_flag() {
    if !run_with_project_mapping() {
        return;
    }
    let fixture = fixture_for(true, true);
    let uid = rustix::process::getuid().as_raw();
    let mapping = std::env::var_os("PI_PROJECTS_MAPPING").unwrap();
    let probe = || sign(&fixture, "niri", json!({"action":"probe"}));
    for rows in [String::new(), format!("alpha {} /alpha\nbeta {uid} /beta\n", uid + 2)] {
        std::fs::write(&mapping, rows).unwrap();
        let denied = probe().await;
        assert_eq!(denied["code"], "unknown_session");
        assert!(denied.get("token").is_none());
    }
    std::fs::write(&mapping, format!("alpha {uid} /alpha\n")).unwrap();
    let key = key_fingerprint(&fixture.name).await.unwrap();
    let public = key.lines().nth(1).unwrap().split_whitespace().nth(1).unwrap();
    let reply = probe().await;
    let payload = verified_payload(reply["token"].as_str().unwrap(), public);
    assert_eq!(payload["sessionId"], "root");
    assert_eq!(payload["rootRef"], "test-host/root");
    assert!(payload.get("projectId").is_none());
    fixture.allowed.store(false, Ordering::SeqCst);
    let denied = probe().await;
    assert_eq!(denied["code"], "not_allowed");
    assert!(denied.get("token").is_none());
    assert_eq!(sign(&fixture, "browser", browser_op()).await["status"], "ok");
    fixture.browser.store(false, Ordering::SeqCst);
    assert_eq!(sign(&fixture, "browser", browser_op()).await["code"], "not_allowed");
}

#[tokio::test]
async fn project_detached_runner_signs_only_for_its_reporting_session() {
    use crate::cli::server_worker::project_runners::{read_local_report, record_host_report};
    use crate::core::session_control_db::serialize_process_identity;
    use pi_js_compat::js_json;

    if !run_with_project_mapping() {
        return;
    }
    // The outer test process is the runner. This requester is its child, not a child of the worker.
    let runner_pid = rustix::process::getppid().unwrap().as_raw_nonzero().get() as u32;
    let runner = read_process_identity(runner_pid).unwrap();
    let mut worker_process = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let fixture = fixture_for(false, true);
    register_fixture_worker(&fixture.state, "root", worker_process.id().unwrap(), true);
    let root = JsString::from("root");
    let worker = fixture.state.workers.lock().unwrap()[&root].clone();
    let uid = rustix::process::getuid().as_raw();
    let mapping = std::env::var_os("PI_PROJECTS_MAPPING").unwrap();
    let map_uid = |owner| std::fs::write(&mapping, format!("alpha {owner} /alpha\n")).unwrap();
    let probe = || sign(&fixture, "niri", json!({"action":"probe"}));

    map_uid(uid);
    assert_eq!(probe().await["code"], "unknown_session", "no report");
    let stale = js_json!({"projectRunners":[{"pid":runner.pid,"startTimeTicks":runner.start_time_ticks + 1}]});
    record_host_report(&worker, &stale).await;
    assert_eq!(probe().await["code"], "unknown_session", "wrong start time");

    let private_db: JsString = fixture._dir.path().join("project.sqlite").to_str().unwrap().into();
    with_control_db(&private_db, |conn| {
        conn.execute("INSERT INTO multi_agent_agents(session_path,agent_id,data,updated_at) VALUES ('/runner.jsonl','pyrun-1',?, 'now')", [json!({"agentType":"background","detached":true}).to_string()])?;
        conn.execute("INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity,owner_session_id) VALUES ('/runner.jsonl','pyrun-1',?,'sibling')", [serialize_process_identity(&runner)])?;
        Ok(())
    }).unwrap();
    assert!(
        read_local_report(&private_db, &root).unwrap().is_none(),
        "another session's runner"
    );
    assert_eq!(probe().await["code"], "unknown_session");
    with_control_db(&private_db, |conn| {
        // The project's own database has the session row, and nothing there marks it as server-managed.
        conn.execute("INSERT INTO session_metadata (session_path,id,cwd,name,root_ref,created_at,modified_at,message_count,first_message,updated_at,server_managed) VALUES ('/runner.jsonl','root','/tmp','Fix login','test-host/root','now','now',0,'','now',0)", [])?;
        Ok(())
    })
    .unwrap();
    let report = read_local_report(&private_db, &root).unwrap().unwrap();
    map_uid(uid + 2);
    record_host_report(&worker, &report).await;
    map_uid(uid);
    assert_eq!(
        probe().await["code"],
        "unknown_session",
        "wrong runner UID at bind time"
    );

    record_host_report(&worker, &report).await;
    let key = key_fingerprint(&fixture.name).await.unwrap();
    let public = key.lines().nth(1).unwrap().split_whitespace().nth(1).unwrap();
    let reply = probe().await;
    let payload = verified_payload(reply["token"].as_str().unwrap(), public);
    assert_eq!(payload["sessionId"], "root");
    assert_eq!(payload["rootRef"], "test-host/root");
    fixture.allowed.store(false, Ordering::SeqCst);
    assert_eq!(probe().await["code"], "not_allowed");

    fixture.state.workers.lock().unwrap().shift_remove(&root);
    assert_eq!(probe().await["code"], "unknown_session", "registration removed");
    worker_process.kill().await.unwrap();
}

#[tokio::test]
async fn each_token_has_a_fresh_nonce() {
    let fixture = fixture(true);
    let first = sign(&fixture, "browser", browser_op()).await;
    let second = sign(&fixture, "browser", browser_op()).await;
    let nonce = |reply: &Value| {
        let payload = reply["token"].as_str().unwrap().split('.').nth(1).unwrap().to_owned();
        serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()["nonce"].clone()
    };
    assert_ne!(nonce(&first), nonce(&second));
}

#[tokio::test]
async fn niri_follows_computer_use_and_browser_follows_browser_use() {
    let fixture = fixture(true);
    let niri = || sign(&fixture, "niri", json!({"action":"focus-window"}));
    let browser = || sign(&fixture, "browser", browser_op());

    fixture.allowed.store(false, Ordering::SeqCst);
    let reply = niri().await;
    assert_eq!(
        (&reply["status"], &reply["code"], &reply["message"]),
        (
            &json!("error"),
            &json!("not_allowed"),
            &json!("Computer use is off for session root")
        )
    );
    assert!(reply.get("token").is_none());
    assert_eq!(browser().await["status"], "ok", "computer use does not gate browser");

    fixture.allowed.store(true, Ordering::SeqCst);
    fixture.browser.store(false, Ordering::SeqCst);
    let reply = browser().await;
    assert_eq!(
        (&reply["status"], &reply["code"], &reply["message"]),
        (
            &json!("error"),
            &json!("not_allowed"),
            &json!("Browser use is off for session root")
        )
    );
    assert!(reply.get("token").is_none());
    assert_eq!(niri().await["status"], "ok", "browser use does not gate niri");

    fixture.browser.store(true, Ordering::SeqCst);
    assert_eq!(browser().await["status"], "ok");
}

fn enpass_op() -> Value {
    json!({"command":"show","argument":ARGUMENT_SHA256})
}

#[tokio::test]
async fn enpass_signs_for_any_attested_active_session_without_a_session_flag() {
    let fixture = fixture(true);
    fixture.allowed.store(false, Ordering::SeqCst);
    fixture.browser.store(false, Ordering::SeqCst);
    let key = key_fingerprint(&fixture.name).await.unwrap();
    let public = key.lines().nth(1).unwrap().split_whitespace().nth(1).unwrap();
    let reply = sign(&fixture, "enpass", enpass_op()).await;
    let payload = verified_payload(reply["token"].as_str().unwrap(), public);
    let issued = payload["issuedAtMs"].as_u64().unwrap();
    let expected = json!({
        "v":1,"host":"test-host","fingerprint":key.lines().next().unwrap(),"verifier":"enpass","capability":"enpass",
        "sessionId":"root","sessionName":"Fix login","rootRef":"test-host/root","op":enpass_op(),
        "nonce":payload["nonce"],"issuedAtMs":issued,"expiresAtMs":issued + 60_000
    });
    assert_eq!(payload, expected);

    let unattested = fixture_for(false, false);
    assert_eq!(
        sign(&unattested, "enpass", enpass_op()).await["code"],
        "unknown_session"
    );
    archive_session(fixture.db.clone(), "/root.jsonl").unwrap();
    let archived = sign(&fixture, "enpass", enpass_op()).await;
    assert_eq!(archived["code"], "unknown_session");
    assert!(archived.get("token").is_none());
}

#[tokio::test]
async fn remote_tool_session_without_a_remote_grant_names_the_missing_grant_and_its_origin() {
    let fixture = fixture(true);
    fixture.ungranted.store(true, Ordering::SeqCst);
    for (verifier, op, label) in [
        ("browser", browser_op(), "Browser use"),
        ("niri", json!({"action":"focus-window"}), "Computer use"),
    ] {
        let reply = sign(&fixture, verifier, op).await;
        assert_eq!(
            (&reply["status"], &reply["code"], &reply["message"]),
            (
                &json!("error"),
                &json!("not_allowed"),
                &json!(format!(
                    "{label} is off for session root: this host has no remote grant for its origin aso/origin"
                ))
            )
        );
        assert!(reply.get("token").is_none());
    }
}

#[tokio::test]
async fn unattested_or_archived_requester_gets_unknown_session() {
    let unattested = fixture(false);
    let reply = sign(&unattested, "browser", browser_op()).await;
    assert_eq!(
        (reply["status"].as_str(), reply["code"].as_str()),
        (Some("error"), Some("unknown_session"))
    );
    assert!(reply.get("token").is_none());

    let archived = fixture(true);
    archive_session(archived.db.clone(), "/root.jsonl").unwrap();
    assert_eq!(
        sign(&archived, "browser", browser_op()).await["code"],
        "unknown_session"
    );
}

#[tokio::test]
async fn malformed_sign_requests_get_invalid_request() {
    let fixture = fixture(true);
    let mut missing = browser_op();
    missing.as_object_mut().unwrap().remove("command");
    let mut empty = browser_op();
    empty["instance"] = json!("");
    let mut number = browser_op();
    number["tab"] = json!(7);
    let mut extra = browser_op();
    extra["origin"] = json!("https://example.com");
    let mut upper_hex = browser_op();
    upper_hex["argument"] = json!(ARGUMENT_SHA256.to_uppercase());
    let mut short_hex = browser_op();
    short_hex["argument"] = json!(&ARGUMENT_SHA256[1..]);
    let many = Value::Object((0..17).map(|i| (format!("k{i}"), json!("v"))).collect());
    let enpass = |key: &str, value: Value| {
        let mut op = enpass_op();
        op[key] = value;
        op
    };
    let mut enpass_missing = enpass_op();
    enpass_missing.as_object_mut().unwrap().remove("command");
    for (verifier, op) in [
        ("enpass", enpass_missing),
        ("enpass", enpass("command", json!(""))),
        ("enpass", enpass("command", json!(1))),
        ("enpass", enpass("tab", json!("7"))),
        ("enpass", enpass("argument", json!(ARGUMENT_SHA256.to_uppercase()))),
        ("enpass", enpass("argument", json!("show"))),
        ("browser", missing),
        ("browser", empty),
        ("browser", number),
        ("browser", extra),
        ("browser", upper_hex),
        ("browser", short_hex),
        ("niri", json!({"window":"1"})),
        ("niri", many),
        ("gnome", json!({"action":"x"})),
    ] {
        let reply = sign(&fixture, verifier, op.clone()).await;
        assert_eq!(reply["code"], "invalid_request", "{verifier} {op}");
        assert!(reply.get("token").is_none());
    }
    for frame in [json!({"type":"sign","verifier":"niri"}), json!({"type":"other"})] {
        let reply = super::super::server_capability_cli::call(&fixture.name, &frame)
            .await
            .unwrap();
        assert_eq!(reply["code"], "invalid_request");
    }
}

#[tokio::test]
async fn cli_prints_the_fingerprint_lines_and_a_token() {
    let fixture = fixture(true);
    let lines = key_fingerprint(&fixture.name).await.unwrap();
    let lines = lines.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 2);
    let key_line = lines[1].split(' ').collect::<Vec<_>>();
    assert_eq!((key_line[0], key_line[2]), ("ed25519", "test-host"));
    let raw = STANDARD.decode(key_line[1]).unwrap();
    assert_eq!(lines[0], super::super::server_capability_token::fingerprint(&raw));

    let args = ["--verifier", "niri", "--op", "action=send-keys", "--op", "text=a=b"].map(String::from);
    let (verifier, op) = parse_sign_args(&args).unwrap();
    let token = request_token(&fixture.name, &verifier, op).await.unwrap();
    let payload = verified_payload(&token, key_line[1]);
    assert_eq!(payload["op"], json!({"action":"send-keys","text":"a=b"}));

    fixture.allowed.store(false, Ordering::SeqCst);
    let (verifier, op) = parse_sign_args(&args).unwrap();
    let error = request_token(&fixture.name, &verifier, op).await.unwrap_err();
    assert!(error.starts_with("not_allowed: "), "{error}");
    assert!(parse_sign_args(&["--op".into(), "action".into()]).is_err());
    assert!(parse_sign_args(&["--op".into(), "action=x".into()]).is_err());
}

#[tokio::test]
async fn a_job_that_asks_while_its_session_reopens_is_signed_after_the_restore() {
    let fixture = fixture(false);
    let places = Arc::new(tokio::sync::Semaphore::new(1));
    let place = places.acquire_owned().await.unwrap();
    fixture.state.restoring.begin(&"root".into(), place);
    let reopen = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        register_fixture_worker(&fixture.state, "root", std::process::id(), false);
        fixture.state.restoring.finish(&"root".into());
    };
    let (reply, ()) = tokio::join!(sign(&fixture, "browser", browser_op()), reopen);
    assert_eq!(reply["status"], "ok", "{reply}");
}

#[tokio::test]
async fn a_sign_request_waits_for_a_restarting_server() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SOCKET);
    let server = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        // The stopping server accepts the request and closes it without a reply.
        drop(listener.accept().await.unwrap());
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(b"{\"status\":\"ok\"}\n").await.unwrap();
    };
    let frame = json!({"type":"sign"});
    let (reply, ()) = tokio::join!(crate::cli::server_capability_cli::call(&path, &frame), server);
    assert_eq!(reply.unwrap()["status"], "ok");
}
