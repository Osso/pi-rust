//! `move_session` source and target steps against a local server state.

use super::*;

#[tokio::test]
async fn move_folder_mkdir_failure_reports_node_server_error() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let target = tempfile::tempdir().unwrap();
    let _environment =
        EnvironmentGuard::new(&[("PI_SERVER_MOVE_TARGET_ROOT".into(), target.path().display().to_string())]);
    let occupied = target.path().join("project");
    std::fs::write(&occupied, "target file").unwrap();

    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session_receive","step":"prepare_cwd","cwd":"/project","plan":{"action":"create"}}),
        None,
    )
    .await;
    assert_move_error(
        response,
        "move_session_receive",
        "server_error",
        &format!("EEXIST: file already exists, mkdir '{}'", occupied.display()),
    );
    assert_eq!(std::fs::read_to_string(occupied).unwrap(), "target file");
}

#[tokio::test]
async fn move_refuses_legacy_worktree_plan_without_creating_a_folder() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let target = tempfile::tempdir().unwrap();
    let _environment =
        EnvironmentGuard::new(&[("PI_SERVER_MOVE_TARGET_ROOT".into(), target.path().display().to_string())]);
    let origin = target.path().join("origin.git");

    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session_receive","step":"prepare_cwd","cwd":"/project-feature","plan":{
            "action":"worktree","origin":origin,"branch":"feature","repoPath":"/project","worktreePath":"/project-feature"
        }}),
        None,
    )
    .await;
    assert_move_error(
        response,
        "move_session_receive",
        "unsupported_worktree",
        "Automatic worktree creation is no longer supported.",
    );
    assert!(!target.path().join("project").exists());
    assert!(!target.path().join("project-feature").exists());
}

#[tokio::test]
async fn move_unresponsive_worker_reports_server_error() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            root.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            root.path().display().to_string(),
        ),
    ]);
    seed_ended_session(root.path(), "s1");
    let session_path = root.path().join("sessions/s1.jsonl");
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut worker = worker_state(WorkerSetup::ManagedRunning);
    worker.session_path = Some(session_path.display().to_string().into());
    worker.cwd = root.path().display().to_string().into();
    worker.stdin = Some(Arc::new(AsyncMutex::new(child.stdin.take().unwrap())));

    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session","sessionId":"s1","toHostId":"move-target"}),
        Some(worker),
    )
    .await;
    assert!(started.elapsed() >= Duration::from_secs(30));
    tokio::time::resume();

    // The child receives get_state but never sends a response frame.
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(2), stdout.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({"type":"get_state","id":"server-1"})
    );
    let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
    assert_move_error(
        response,
        "move_session",
        "server_error",
        "RPC worker did not answer within 30 seconds",
    );
    assert!(session_path.is_file());
}

/// A source sends each transcript in 1 MiB `chunk` frames and waits for the target's answer
/// before reading the next one (server-move-source.ts `sendFile`).
#[tokio::test]
async fn move_streams_one_mebibyte_chunks_one_acknowledgement_at_a_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            root.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            root.path().display().to_string(),
        ),
    ]);
    let id = "chunked-session";
    seed_ended_session(root.path(), id);
    let session_path = root.path().join(format!("sessions/{id}.jsonl"));
    let header = format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\"}}\n");
    let mut transcript = header.into_bytes();
    transcript.resize(2 * 1_048_576 + 12_345, b'x');
    transcript.push(b'\n');
    std::fs::write(&session_path, &transcript).unwrap();

    let frames = Arc::new(Mutex::new(Vec::<JsObject>::new()));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let most_in_flight = Arc::new(AtomicUsize::new(0));
    let (recorded, active, most) = (Arc::clone(&frames), Arc::clone(&in_flight), Arc::clone(&most_in_flight));
    let target = HubRequest::new(move |frame| {
        recorded.lock().unwrap().push(frame.clone());
        let (active, most) = (Arc::clone(&active), Arc::clone(&most));
        Box::pin(async move {
            most.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(5)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            let data = match frame
                .get("step")
                .and_then(JsValue::as_string)
                .map(JsString::to_utf8_lossy)
            {
                Some(step) if step == "prepare_cwd" => json!({"message":"Uses the existing folder."}),
                Some(step) if step == "probe" => json!({"cwdExists":true,"existingSession":null}),
                Some(step) if step == "begin" => json!({"transferId":"transfer-1","paths":["/target/s.jsonl"]}),
                Some(step) if step == "commit" => json!({"sessionPath":"/target/s.jsonl"}),
                _ => json!({}),
            };
            parse_lossless(json!({"success":true,"data":data}).to_string()).unwrap()
        })
    });

    let response = run_move_command(
        json!({"id":"move-test","type":"move_session","sessionId":id,"toHostId":"move-target"}),
        None,
        target,
    )
    .await;
    assert_eq!(
        response.get("success").and_then(JsValue::as_bool),
        Some(true),
        "{}",
        stringify_lossless(&response)
    );
    assert_eq!(most_in_flight.load(Ordering::SeqCst), 1);
    let frames = frames.lock().unwrap();
    let steps: Vec<String> = frames
        .iter()
        .map(|frame| frame.get("step").and_then(JsValue::as_string).unwrap().to_utf8_lossy())
        .collect();
    assert_eq!(
        steps,
        ["probe", "prepare_cwd", "begin", "chunk", "chunk", "chunk", "commit"]
    );
    let mut received = Vec::new();
    let mut chunk_sizes = Vec::new();
    for frame in frames.iter().filter(|frame| {
        frame
            .get("step")
            .and_then(JsValue::as_string)
            .is_some_and(|step| step.to_utf8_lossy() == "chunk")
    }) {
        assert_eq!(
            frame
                .get("transferId")
                .and_then(JsValue::as_string)
                .unwrap()
                .to_utf8_lossy(),
            "transfer-1"
        );
        assert_eq!(frame.get("index"), Some(&JsValue::Number(0.0)));
        assert_eq!(frame.get("offset"), Some(&JsValue::Number(received.len() as f64)));
        let data = frame.get("data").and_then(JsValue::as_string).unwrap().clone();
        let bytes = pi_js_compat::base64::buffer_from_base64(data);
        chunk_sizes.push(bytes.len());
        received.extend(bytes);
    }
    assert_eq!(chunk_sizes, [1_048_576, 1_048_576, 12_346]);
    assert_eq!(received, transcript);
}

#[tokio::test]
async fn move_large_uncompacted_session_rounds_megabytes_like_javascript() {
    use std::io::Write;

    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            root.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            root.path().display().to_string(),
        ),
        ("PI_SERVER_MOVE_FULL_COPY_MAX_BYTES".into(), "50000000".into()),
    ]);
    let id = "large-uncompacted";
    seed_ended_session(root.path(), id);
    let session_path = root.path().join("sessions/large-uncompacted.jsonl");
    let header = json!({"type":"session","version":3,"id":id,"timestamp":"2026-11-27T12:00:00.000Z","cwd":root.path()});
    let message_prefix = r#"{"type":"message","id":"e1","parentId":null,"timestamp":"2026-11-27T12:00:00.000Z","message":{"role":"user","content":[{"type":"text","text":""#;
    let prefix = format!("{header}\n{message_prefix}");
    let suffix = "\"}],\"timestamp\":1795780800000}}\n";
    let total_bytes = 50_250_000;
    let mut file = std::fs::File::create(&session_path).unwrap();
    file.write_all(prefix.as_bytes()).unwrap();
    file.write_all(&vec![b'x'; total_bytes - prefix.len() - suffix.len()])
        .unwrap();
    file.write_all(suffix.as_bytes()).unwrap();
    assert_eq!(file.metadata().unwrap().len(), total_bytes as u64);
    drop(file);

    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session","sessionId":id,"toHostId":"move-target"}),
        None,
    )
    .await;
    assert_move_error(
        response,
        "move_session",
        "no_compaction",
        "The session is 50.3 MB on disk, over the 50.0 MB limit for a full copy, and it has no compaction to move from. Compact it first.",
    );
    assert!(session_path.is_file());
}

pub(super) async fn run_refused_move(frame: Value, worker: Option<Worker>) -> JsValue {
    run_move_command(
        frame,
        worker,
        HubRequest::new(|_| panic!("refused move contacted its target")),
    )
    .await
}

pub(super) async fn run_move_command(frame: Value, worker: Option<Worker>, hub_request: HubRequest) -> JsValue {
    let responses = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| sink.lock().unwrap().push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
        peer: pi_coding_agent::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }));
    let workers = worker
        .into_iter()
        .map(|worker| (worker.session_id.clone(), Arc::new(Mutex::new(worker))))
        .collect();
    let state = ServerState {
        workers: Arc::new(Mutex::new(workers)),
        worker_hub_channels: Default::default(),
        server_instance_id: "move-test-server".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        file_manager_pilot: false,
        authsudo_proof: None,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(Some(hub_request)),
        spoke_link: Default::default(),
        clients: Default::default(),
        crashed_sessions: None,
        worker_requests: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
    };
    handle_command(parse_frame(frame), client, &state).await;
    let mut responses = responses.lock().unwrap();
    assert_eq!(responses.len(), 1);
    responses.pop().unwrap()
}

pub(super) fn assert_move_error(response: JsValue, command: &str, code: &str, message: &str) {
    let expected = json!({"type":"response","id":"move-test","command":command,"success":false,"error":{"code":code,"message":message}});
    assert_eq!(stringify_lossless(&response), expected.to_string());
}

/// Agent, state and session directories under `root`; the session directory is created.
pub(super) fn move_receive_environment(root: &std::path::Path) -> [(String, std::path::PathBuf); 3] {
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    [
        (pi_coding_agent::config::env_agent_dir(), root.join("agent")),
        (pi_coding_agent::config::env_state_dir(), root.join("state")),
        (pi_coding_agent::config::env_session_dir(), root.join("sessions")),
    ]
}

pub(super) fn session_dir_entries(root: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(root.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test]
async fn move_receive_discards_partial_files_on_incomplete_commit_and_abort() {
    let root = tempfile::tempdir().unwrap();
    let env: Vec<_> = move_receive_environment(root.path())
        .into_iter()
        .map(|(name, path)| (name, path.display().to_string()))
        .collect();
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&env);
    let metadata = json!({"sessionPath":"/source/s.jsonl","id":"moved-session","cwd":"/project",
        "createdAt":"2026-01-01T00:00:00.000Z","modifiedAt":"2026-01-01T00:00:00.000Z",
        "messageCount":0,"firstMessage":"","updatedAt":"2026-01-01T00:00:00.000Z"});
    let begin = json!({"id":"move-test","type":"move_session_receive","step":"begin",
        "files":[{"sourcePath":"/source/s.jsonl","size":10,"metadata":metadata}]});
    for ending in ["commit", "abort"] {
        let begun = native_hub_link_response(&begin).await;
        assert_eq!(begun["success"], true, "{begun}");
        let transfer = begun["data"]["transferId"].as_str().unwrap();
        assert_eq!(begun["data"]["paths"], json!([root.path().join("sessions/s.jsonl")]));
        let chunk = json!({"id":"move-test","type":"move_session_receive","step":"chunk","transferId":transfer,
                    "index":0,"offset":0,"data":"YWJjZA=="});
        let accepted = native_hub_link_response(&chunk).await;
        assert_eq!(accepted["success"], true, "{accepted}");
        assert_eq!(accepted["data"], json!({"written":4}));
        let repeated = native_hub_link_response(&chunk).await;
        assert_eq!(repeated["success"], false);
        assert_eq!(
            repeated["error"],
            json!({"code":"invalid_request","message":"Expected offset 4, got 0"})
        );
        let filename = format!("s.jsonl.move-temp-{transfer}");
        assert_eq!(session_dir_entries(root.path()), vec![filename.clone()]);
        assert_eq!(
            std::fs::read(root.path().join("sessions").join(filename)).unwrap(),
            b"abcd"
        );
        let end = json!({"id":"move-test","type":"move_session_receive","step":ending,"transferId":transfer});
        let ended = native_hub_link_response(&end).await;
        let again = native_hub_link_response(&end).await;
        if ending == "commit" {
            assert_eq!(ended["success"], false);
            assert_eq!(
                ended["error"],
                json!({"code":"incomplete","message":"Received 4 of 10 bytes of /source/s.jsonl"})
            );
            assert_eq!(again["success"], false);
            assert_eq!(
                again["error"],
                json!({"code":"not_found","message":"No transfer with this transferId is open here"})
            );
        } else {
            assert_eq!(ended["success"], true);
            assert_eq!(ended["data"], json!({"aborted":true}));
            assert_eq!(again["success"], true);
            assert_eq!(again["data"], json!({"aborted":false}));
        }
        assert!(session_dir_entries(root.path()).is_empty(), "{ending} leaves no files");
    }
}

fn frame_step(frame: &Value) -> &str {
    frame["step"].as_str().unwrap()
}

/// A target that accepts every step and records the frames.
fn recording_target(frames: Arc<Mutex<Vec<Value>>>) -> HubRequest {
    HubRequest::new(move |frame| {
        let frame = JsValue::Object(frame).to_serde().unwrap();
        let data = match frame_step(&frame) {
            "prepare_cwd" => json!({"message":"Uses the existing folder."}),
            "probe" => json!({"cwdExists":true,"existingSession":null}),
            "begin" => json!({"transferId":"transfer-1","paths":["/target/main.jsonl","/target/child.jsonl"]}),
            "commit" => json!({"sessionPath":"/target/main.jsonl"}),
            _ => json!({}),
        };
        frames.lock().unwrap().push(frame);
        Box::pin(async move { parse_lossless(json!({"success":true,"data":data}).to_string()).unwrap() })
    })
}

fn write_history_search_copy(transcript: &str) -> std::path::PathBuf {
    let copy = std::path::PathBuf::from(format!("{transcript}.history-search"));
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, "stale history copy").unwrap();
    copy
}

/// Sends the recorded transfer to this server, as a move back would. A history search copy of an
/// earlier transcript lies at each target path and must be gone after the commit.
async fn replay_transfer(frames: &[Value]) {
    let mut transfer = Value::Null;
    let mut stale_copies = Vec::new();
    for frame in frames {
        let step = frame_step(frame);
        if !["begin", "chunk", "commit"].contains(&step) {
            continue;
        }
        let mut frame = frame.clone();
        frame.as_object_mut().unwrap().remove("hostId");
        frame["id"] = json!("move-back");
        frame["type"] = json!("move_session_receive");
        if step != "begin" {
            frame["transferId"] = transfer.clone();
        }
        let response = native_hub_link_response(&frame).await;
        assert_eq!(response["success"], true, "{response}");
        if step == "begin" {
            transfer = response["data"]["transferId"].clone();
            let targets = response["data"]["paths"].as_array().unwrap();
            stale_copies.extend(
                targets
                    .iter()
                    .map(|path| write_history_search_copy(path.as_str().unwrap())),
            );
        }
    }
    assert_eq!(stale_copies.len(), 2);
    for copy in stale_copies {
        assert!(!copy.exists(), "{}", copy.display());
    }
}

#[tokio::test]
async fn compacted_move_sends_sub_agents_and_its_return_keeps_the_full_archive() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().display().to_string();
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&[
        (pi_coding_agent::config::env_state_dir(), root_path.clone()),
        (pi_coding_agent::config::env_agent_dir(), root_path.clone()),
        ("PI_SERVER_MOVE_FULL_COPY_MAX_BYTES".into(), "100".into()),
    ]);
    seed_ended_session(root.path(), "main");
    seed_ended_session(root.path(), "child");
    let main_path = root.path().join("sessions/main.jsonl");
    let child_path = root.path().join("sessions/child.jsonl");
    let entries = [
        json!({"type":"session","version":3,"id":"main","cwd":root_path}),
        json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":"old question"}}),
        json!({"type":"message","id":"e2","parentId":"e1","message":{"role":"user","content":"kept question"}}),
        json!({"type":"compaction","id":"e3","parentId":"e2","summary":"summary","firstKeptEntryId":"e2"}),
    ];
    let full = entries.map(|entry| format!("{entry}\n")).concat();
    std::fs::write(&main_path, &full).unwrap();
    let database = rusqlite::Connection::open(get_control_db_path(root_path.clone()).to_utf8_lossy()).unwrap();
    database
        .execute(
            "UPDATE session_metadata SET parent_session_path = ?1, is_subagent = 1 WHERE session_path = ?2",
            [main_path.to_str().unwrap(), child_path.to_str().unwrap()],
        )
        .unwrap();

    let source_copy = write_history_search_copy(main_path.to_str().unwrap());
    let frames = Arc::new(Mutex::new(Vec::new()));
    let moved = run_move_command(
        json!({"id":"move-test","type":"move_session","sessionId":"main","toHostId":"move-target"}),
        None,
        recording_target(Arc::clone(&frames)),
    )
    .await;
    assert_eq!(
        moved.get("success"),
        Some(&JsValue::Bool(true)),
        "{}",
        stringify_lossless(&moved)
    );
    assert!(!source_copy.exists(), "the archived transcript keeps no plain copy");
    assert!(child_path.is_file(), "the source archives only the main transcript");
    let frames = frames.lock().unwrap().clone();
    let begin = frames.iter().find(|frame| frame_step(frame) == "begin").unwrap();
    let ids: Vec<_> = begin["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| &file["metadata"]["id"])
        .collect();
    assert_eq!(ids, ["main", "child"]);

    replay_transfer(&frames).await;
    let archive = std::fs::read(root.path().join("sessions/main.jsonl.zst")).expect("full archive stays");
    assert_eq!(
        String::from_utf8(zstd::decode_all(archive.as_slice()).unwrap()).unwrap(),
        full
    );
}
