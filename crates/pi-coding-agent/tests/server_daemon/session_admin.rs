//! Session admin commands, request validation, and protocol routing errors.

use super::*;

#[tokio::test]
async fn native_gap_session_admin_updates_listing_and_disk() {
    use pi_coding_agent::core::session_control_db::read_session_metadata;
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let renamed = fixture.seed_ended_session("rename-me");
    let archived = fixture.seed_ended_session("archive-me");
    let deleted = fixture.seed_ended_session("delete-me");
    let transcript = std::fs::read(&archived).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let list = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"list","type":"list_sessions","includeEnded":true}),
        )
        .await,
    );
    let mut ids: Vec<_> = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["sessionId"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["archive-me", "delete-me", "rename-me"]);
    for (input, expected) in [("  New title  ", json!("New title")), ("", json!(null))] {
        let result = daemon_data(
            daemon_request(
                &mut client,
                json!({"id":"rename","type":"rename_session","sessionId":"rename-me","name":input}),
            )
            .await,
        );
        assert_eq!(result, json!({"sessionId":"rename-me","name":expected}));
        let metadata = read_session_metadata(fixture.db(), renamed.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::to_value(metadata.name).unwrap(), expected);
    }
    let result = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"archive","type":"archive_session","sessionId":"archive-me"}),
        )
        .await,
    );
    assert_eq!(result, json!({"sessionId":"archive-me"}));
    assert!(!archived.exists());
    assert!(archived.with_extension("jsonl.zst").exists());
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_archived_sessions"})).await);
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(list["sessions"][0]["sessionId"], "archive-me");
    let result = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"delete","type":"delete_session","sessionId":"delete-me"}),
        )
        .await,
    );
    assert_eq!(result, json!({"sessionId":"delete-me"}));
    assert!(!deleted.exists());
    assert!(
        read_session_metadata(fixture.db(), deleted.to_str().unwrap())
            .unwrap()
            .is_none()
    );
    let active = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"active","type":"list_sessions","includeEnded":true}),
        )
        .await,
    );
    assert_eq!(active["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(active["sessions"][0]["sessionId"], "rename-me");
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"unarchive","type":"unarchive_session","sessionId":"archive-me"}),
        )
        .await,
    );
    assert_eq!(std::fs::read(archived).unwrap(), transcript);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn native_gap_session_command_invalid_requests_and_runtime_errors() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("saved");
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = &session["sessionId"];
    assert_session_start_errors(&mut client, &fixture, id).await;
    assert_session_admin_and_attachment_errors(&mut client, id).await;
    fixture.stop(&mut server).await;
}

pub(super) async fn assert_session_start_errors(
    client: &mut tokio::io::BufReader<UnixStream>,
    fixture: &RealDaemonFixture,
    id: &serde_json::Value,
) {
    use serde_json::json;
    let cwd = fixture.path("work");
    let missing = fixture.path("missing");
    assert_session_command_errors(
        client,
        [
            (
                json!({"type":"start_session"}),
                "invalid_request",
                "cwd must be a non-empty path".to_owned(),
            ),
            (
                json!({"type":"start_session","cwd":missing}),
                "invalid_cwd",
                format!("cwd is not a directory on this machine: {}", missing.display()),
            ),
            (
                json!({"type":"start_session","cwd":cwd,"resumeSessionId":7}),
                "invalid_request",
                "resumeSessionId must be a string".to_owned(),
            ),
            (
                json!({"type":"start_session","cwd":cwd,"resumeSessionId":id}),
                "already_running",
                "Session is already managed by this server".to_owned(),
            ),
            (
                json!({"type":"start_session","cwd":cwd,"resumeSessionId":"missing"}),
                "not_found",
                "Saved session was not found".to_owned(),
            ),
            (
                json!({"type":"stop_session","sessionId":"missing"}),
                "not_managed",
                "Session is not unloaded".to_owned(),
            ),
            (
                json!({"type":"stop_session","sessionId":id,"runtimeInstanceId":"old"}),
                "stale_runtime",
                "Runtime instance ID does not match".to_owned(),
            ),
        ],
    )
    .await;
}

pub(super) async fn assert_session_admin_and_attachment_errors(
    client: &mut tokio::io::BufReader<UnixStream>,
    id: &serde_json::Value,
) {
    use serde_json::json;
    assert_session_command_errors(
        client,
        [
            (
                json!({"type":"rename_session","sessionId":"saved","name":4}),
                "invalid_request",
                "name must be a string".to_owned(),
            ),
            (
                json!({"type":"rename_session","sessionId":"missing"}),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                json!({"type":"delete_session","sessionId":"missing"}),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                json!({"type":"delete_session","sessionId":id}),
                "running",
                "Stop the session before deleting it".to_owned(),
            ),
            (
                json!({"type":"archive_session","sessionId":"missing"}),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                json!({"type":"archive_session","sessionId":id}),
                "running",
                "Stop the session before archiving it".to_owned(),
            ),
            (
                json!({"type":"attach_session","sessionId":"saved","mode":"control"}),
                "not_running",
                "Session is not running".to_owned(),
            ),
            (
                json!({"type":"attach_session","sessionId":"missing","mode":"control"}),
                "not_attachable",
                "Session is not an RPC worker owned by this server".to_owned(),
            ),
            (
                json!({"type":"attach_session","sessionId":id,"mode":"invalid"}),
                "invalid_request",
                "mode must be observe or control".to_owned(),
            ),
            (
                json!({"type":"detach_session","sessionId":"missing"}),
                "not_attached",
                "Client is not attached to this session".to_owned(),
            ),
            (
                json!({"type":"detach_session","sessionId":id}),
                "stale_runtime",
                "Runtime instance ID does not match".to_owned(),
            ),
            (
                json!({"type":"session_rpc"}),
                "invalid_request",
                "sessionId, runtimeInstanceId, and command are required".to_owned(),
            ),
            (
                json!({"type":"session_rpc","sessionId":id,"runtimeInstanceId":"old","command":{"type":"get_state"}}),
                "stale_runtime",
                "Runtime instance ID does not match".to_owned(),
            ),
        ],
    )
    .await;
}

pub(super) async fn assert_session_command_errors<const N: usize>(
    client: &mut tokio::io::BufReader<UnixStream>,
    cases: [(serde_json::Value, &str, String); N],
) {
    use serde_json::json;
    for (mut request, code, message) in cases {
        let command = request["type"].clone();
        request["id"] = json!("test");
        assert_eq!(
            daemon_request(client, request).await,
            json!({"type":"response","id":"test","command":command,"success":false,"error":{"code":code,"message":message}})
        );
    }
}

#[tokio::test]
async fn native_gap_protocol_routing_and_delete_failure_errors() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("locked");
    let (mut server, mut client) = fixture.start().await;
    let sessions = path.parent().unwrap().to_owned();
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o500)).unwrap();
    let delete = daemon_request(
        &mut client,
        json!({"id":"test","type":"delete_session","sessionId":"locked"}),
    )
    .await;
    let archive = daemon_request(
        &mut client,
        json!({"id":"test","type":"archive_session","sessionId":"locked"}),
    )
    .await;
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(delete["error"]["code"], "delete_failed", "{delete}");
    // The suffix names the trash fallback, which depends on the host's `trash` command.
    let unlink_error = format!("EACCES: permission denied, unlink '{}'", path.display());
    assert!(
        delete["error"]["message"].as_str().unwrap().starts_with(&unlink_error),
        "{delete}"
    );
    assert!(path.exists(), "a failed delete keeps the transcript");
    assert_eq!(
        archive["error"],
        json!({"code":"archive_failed","message":"Permission denied (os error 13)"})
    );
    assert_session_command_errors(
        &mut client,
        [
            (
                json!({"type":"hello","version":2}),
                "unsupported_version",
                "Supported protocol version is 1".to_owned(),
            ),
            (
                json!({"type":"reboot"}),
                "unknown_command",
                "Unknown server command: reboot".to_owned(),
            ),
            (
                json!({"type":"list_sessions","hostId":"elsewhere"}),
                "not_hub",
                "Only the hub forwards frames to other machines".to_owned(),
            ),
            (
                json!({"type":"list_directory","path":path}),
                "not_a_directory",
                format!("Not a directory: {}", path.display()),
            ),
        ],
    )
    .await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn hub_reports_an_unknown_machine_as_offline() {
    let hub = RelayServerFixture::new();
    let mut hub_server = hub.start("offline-hub", "offline-hub", None).await;
    let mut dashboard = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    assert_session_command_errors(
        &mut dashboard,
        [(
            serde_json::json!({"type":"list_sessions","hostId":"never-linked"}),
            "machine_offline",
            "Machine never-linked is offline".to_owned(),
        )],
    )
    .await;
    drop(dashboard);
    stop_server(&mut hub_server, &hub.socket()).await;
}

#[tokio::test]
async fn daemon_unarchive_failure_preserves_archive_and_retry_publishes_update() {
    use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
    use pi_coding_agent::core::session_control_db::read_session_metadata;
    use pi_coding_agent::core::session_transcript::read_session_transcript_bytes;
    use serde_json::json;

    let fixture = RealDaemonFixture::new();
    let session_id = "archive-retry";
    let restored_path = fixture.seed_ended_session(session_id);
    let path = restored_path.to_str().unwrap();
    let transcript = std::fs::read(&restored_path).unwrap();
    let db = fixture.db();
    let archive = archive_persisted_session(&db, &path.into()).unwrap();
    let archived_metadata = read_session_metadata(&db, &archive).unwrap().unwrap();
    assert_eq!(archived_metadata.is_archived, Some(true));

    let connection = rusqlite::Connection::open(db.to_utf8_lossy()).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_unarchive BEFORE UPDATE OF archived_at ON session_metadata
             WHEN OLD.archived_at IS NOT NULL AND NEW.archived_at IS NULL
             BEGIN SELECT RAISE(ABORT, 'restore rejected by fixture'); END;",
        )
        .unwrap();

    let (mut server, mut client) = fixture.start().await;
    let list = |id| json!({"id":id,"type":"list_sessions"});
    let unarchive = |id| json!({"id":id,"type":"unarchive_session","sessionId":session_id});
    let before = daemon_data(daemon_request(&mut client, list("subscribe")).await);
    let (failure, updates) = daemon_request_with_session_updates(&mut client, unarchive("restore-fails")).await;
    assert_eq!(
        failure,
        json!({"type":"response","id":"restore-fails","command":"unarchive_session","success":false,
            "error":{"code":"unarchive_failed","message":"restore rejected by fixture"}})
    );
    assert!(updates.is_empty(), "failed restore published: {updates:?}");
    // Listing publishes the current inventory before reporting its revision.
    let (after, updates) = daemon_request_with_session_updates(&mut client, list("after-failure")).await;
    assert!(
        updates.is_empty(),
        "refresh after failed restore published: {updates:?}"
    );
    assert_eq!(daemon_data(after), before);
    assert_eq!(read_session_metadata(&db, &archive).unwrap(), Some(archived_metadata));
    assert!(read_session_metadata(&db, path).unwrap().is_none());
    assert!(!restored_path.exists());
    assert_eq!(read_session_transcript_bytes(&archive).unwrap(), transcript);

    connection.execute_batch("DROP TRIGGER reject_unarchive;").unwrap();
    let (success, updates) = daemon_request_with_session_updates(&mut client, unarchive("restore-retry")).await;
    let session = daemon_data(success)["session"].clone();
    assert_eq!(session["sessionId"], session_id);
    assert_eq!(session["status"], "ended");
    assert_eq!(session["sessionPath"], path);
    let revision = before["revision"].as_u64().unwrap() + 1;
    assert_eq!(
        updates,
        [json!({"type":"session_updated","revision":revision,"session":session})]
    );
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_lists_and_pushes_active_agents_then_omits_terminal_agents() {
    use pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent;
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let session_id = &session["sessionId"];
    let session_path = session["sessionPath"].as_str().unwrap();
    let db = fixture.db();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let list = daemon_data(daemon_request(&mut client, json!({"id":"initial-list","type":"list_sessions"})).await);
    assert!(
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| &item["sessionId"] == session_id)
            .unwrap()
            .get("agents")
            .is_none()
    );
    let mut agent = json!({"id":"agent_helper","parentId":"main","displayName":"helper","agentType":"default","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":fixture.path("work"),"permission":{"policy":"on-request","narrowed":true},"model":{"providerId":"demo","modelId":"demo-model"},"currentActivity":{"phase":"thinking","startedAt":now}});
    let persist = |agent: &serde_json::Value| {
        bootstrap_multi_agent_agent(&db, session_path, &"agent_helper".into(), &agent.into()).unwrap()
    };
    persist(&agent);
    let updated = daemon_event(&mut client, |event| {
        &event["session"]["sessionId"] == session_id && event["session"]["agents"][0]["activity"] == "thinking"
    })
    .await;
    let expected = json!([{"id":"agent_helper","parentId":"main","displayName":"helper","agentType":"default","lifecycle":"running","activity":"thinking","createdAt":now,"model":"demo/demo-model"}]);
    assert_eq!(updated["session"]["agents"], expected);
    assert!(
        updated["session"].get("model").is_none(),
        "child model is not the main model"
    );
    agent["currentActivity"] =
        json!({"phase":"tool","startedAt":now,"toolCallId":"tool-1","toolName":"bash","detail":"sleep 4"});
    persist(&agent);
    let acting = daemon_event(&mut client, |event| {
        &event["session"]["sessionId"] == session_id && event["session"]["agents"][0]["activity"] == "bash: sleep 4"
    })
    .await;
    assert!(acting["revision"].as_u64() > updated["revision"].as_u64());
    agent["lifecycle"] = json!("completed");
    persist(&agent);
    let finished = daemon_event(&mut client, |event| {
        &event["session"]["sessionId"] == session_id && event["session"].get("agents").is_none()
    })
    .await;
    assert!(finished["revision"].as_u64() > acting["revision"].as_u64());
    assert_ne!(finished["session"]["status"], "ended");
    drop(client);
    fixture.stop(&mut server).await;
}

// Hold the real RPC worker in model loading without substituting its executable or replies.
pub(super) async fn wait_for_model_reader(path: &Path) -> std::fs::File {
    use rustix::fs::{Mode, OFlags, open};
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match open(path, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()) {
                Ok(fd) => return std::fs::File::from(fd),
                Err(rustix::io::Errno::NXIO) => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(error) => panic!("open model loading gate: {error}"),
            }
        }
    })
    .await
    .expect("restored RPC worker reads models.json")
}
