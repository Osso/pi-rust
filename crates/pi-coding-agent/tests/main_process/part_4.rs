use super::*;
use serde_json::json;

const TERMINAL_NOTICE_KIND: &str = "detached_job_completed";

/// QA r135 F3: a detached job that finishes while its owner session is closed leaves its terminal
/// notice pending. Reopening the owner with `--session` delivers it at once as an idle-triggered
/// turn, exactly once, without a user prompt.
#[test]
fn rpc_reopen_delivers_a_detached_job_notice_queued_while_the_owner_was_closed() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models_with_api_key(&fixture, port);
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"approvalPreset":"auto-approve","approvalPolicy":"auto-approve"}"#,
    )
    .expect("settings.json");
    let release = fixture.work.join("release");

    let mut owner = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    let session_id = start_persisted_session(&mut owner);
    detach_bash_waiting_for(&mut owner, &release);
    // Leave the owner session so that no live listener can receive the job's wake.
    owner.send(json!({"id": "new", "type": "new_session"}));
    assert_eq!(owner.response("new")["success"], true);

    std::fs::write(&release, "").expect("release the detached job");
    let control_db = fixture.state_dir.join("control.sqlite");
    wait_for_terminal_notice_status(&control_db, Some("pending"));
    drop(owner);
    while requests.try_recv().is_ok() {}

    let mut reopened = spawn_rpc(&fixture, &["--session", &session_id]);
    reopened.wait_for_frame("idle-triggered notice turn", |frame| frame["type"] == "agent_end");
    let request = requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("notice turn provider request");
    assert!(
        String::from_utf8_lossy(&request).contains(TERMINAL_NOTICE_KIND),
        "the provider request carries the job notice"
    );

    reopened.send(json!({"id": "messages", "type": "get_messages"}));
    let messages = reopened.response("messages");
    let notices = messages["data"]["messages"]
        .as_array()
        .expect("RPC messages")
        .iter()
        .filter(|message| message["role"] == "user" && message["content"].to_string().contains(TERMINAL_NOTICE_KIND))
        .count();
    assert_eq!(notices, 1, "{messages}");
    wait_for_terminal_notice_status(&control_db, None);
}

fn spawn_rpc(fixture: &Fixture, args: &[&str]) -> RpcProcess {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline"])
        .args(args)
        .env_remove("PI_HEADLESS_TOOL_AUTO_DETACH_MS");
    spawn_rpc_command(fixture, command)
}

/// The reopened process gets no `--api-key`, so the provider key lives in models.json.
fn write_models_with_api_key(fixture: &Fixture, port: u16) {
    write_models(fixture, port);
    let models_path = fixture.agent_dir.join("models.json");
    let mut models: Value = serde_json::from_str(&std::fs::read_to_string(&models_path).unwrap()).unwrap();
    models["providers"]["demo"]["apiKey"] = json!("test");
    std::fs::write(&models_path, models.to_string()).unwrap();
}

/// A prompt writes the transcript, so the session can be reopened by ID.
fn start_persisted_session(rpc: &mut RpcProcess) -> String {
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "first"}));
    assert_eq!(rpc.response("prompt")["success"], true);
    rpc.wait_for_frame("first turn", |frame| frame["type"] == "agent_end");
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");
    state["data"]["sessionId"].as_str().expect("session ID").to_owned()
}

fn detach_bash_waiting_for(rpc: &mut RpcProcess, release: &Path) {
    let command = format!(
        "while [ ! -e '{}' ]; do sleep 0.05; done; echo finished",
        release.display()
    );
    rpc.send(json!({"id": "bash", "type": "call_tool", "toolName": "bash", "params": {"command": command}}));
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    loop {
        rpc.send(json!({"id": "detach", "type": "detach_running_tool"}));
        if rpc.response("detach")["data"]["detached"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "bash call never became detachable");
        std::thread::sleep(Duration::from_millis(50));
    }
    let moved = rpc.response("bash");
    assert!(moved.to_string().contains("background"), "{moved}");
}

/// Waits until the terminal notice row has `status`, or until no row remains pending (`None`).
fn wait_for_terminal_notice_status(control_db: &Path, status: Option<&str>) {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    loop {
        let statuses = read_terminal_notice_statuses(control_db);
        let reached = match status {
            Some(status) => statuses.iter().any(|found| found == status),
            None => !statuses.iter().any(|found| found == "pending"),
        };
        if reached {
            return;
        }
        assert!(Instant::now() < deadline, "terminal notice statuses: {statuses:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read_terminal_notice_statuses(control_db: &Path) -> Vec<String> {
    let Ok(db) = rusqlite::Connection::open(control_db) else {
        return Vec::new();
    };
    let Ok(mut statement) = db.prepare("SELECT data FROM multi_agent_mailbox_messages WHERE message_id LIKE ?") else {
        return Vec::new();
    };
    statement
        .query_map([format!("terminal:%:{TERMINAL_NOTICE_KIND}")], |row| {
            row.get::<_, String>(0)
        })
        .expect("mailbox query")
        .map(|data| {
            let data: Value = serde_json::from_str(&data.expect("mailbox row")).expect("mailbox JSON");
            data["status"].as_str().unwrap_or_default().to_owned()
        })
        .collect()
}
