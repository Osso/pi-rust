use super::*;
use serde_json::json;

const TERMINAL_NOTICE_KIND: &str = "detached_job_completed";
const NOTICE_TEXT: &str = "Background job bash_1 finished (completed).";

/// QA r135 F3: a detached job that finishes while its owner session is closed leaves its terminal
/// notice pending. Reopening the owner with `--session` delivers it at once as an idle-triggered
/// turn, exactly once, without a user prompt. QA r135 F4: the notice is plain text with the job
/// ID, its outcome and its output file. QA r136 F3: after the notice, `wait_agent` does not
/// report the same job again.
#[test]
fn rpc_reopen_delivers_a_detached_job_notice_queued_while_the_owner_was_closed() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    let session_id = leave_a_pending_job_notice(&fixture, port, &requests);
    let control_db = fixture.state_dir.join("control.sqlite");

    let mut reopened = spawn_rpc(&fixture, &["--session", &session_id]);
    reopened.wait_for_frame("idle-triggered notice turn", |frame| frame["type"] == "agent_end");
    let request = requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("notice turn provider request");
    assert_plain_text_notice(&last_user_message(&request));

    reopened.send(json!({"id": "messages", "type": "get_messages"}));
    let messages = reopened.response("messages");
    let notices = messages["data"]["messages"]
        .as_array()
        .expect("RPC messages")
        .iter()
        .filter(|message| message["role"] == "user" && message["content"].to_string().contains(NOTICE_TEXT))
        .count();
    assert_eq!(notices, 1, "{messages}");
    wait_for_terminal_notice_status(&control_db, None);

    reopened.send(json!({"id": "wait", "type": "call_tool", "toolName": "wait_agent", "params": {}}));
    let wait = reopened.response("wait");
    assert!(
        !wait.to_string().contains("bash_1"),
        "wait_agent reports the job again: {wait}"
    );
}

/// A notice stored by an older Pi, whose body is the structured `multi_agent_terminal` record,
/// is rewritten to the plain-text notice when the control DB is opened.
#[test]
fn rpc_reopen_delivers_a_structured_job_notice_stored_by_an_older_pi_as_plain_text() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    let session_id = leave_a_pending_job_notice(&fixture, port, &requests);
    let control_db = fixture.state_dir.join("control.sqlite");
    let old_body = json!({"agentId": "bash_1", "eventKind": TERMINAL_NOTICE_KIND, "terminalRevision": 2, "type": "multi_agent_terminal"});
    let changed = rusqlite::Connection::open(&control_db)
        .expect("control DB")
        .execute(
            "UPDATE multi_agent_mailbox_messages SET data = json_set(data, '$.body', ?) WHERE message_id LIKE 'terminal:%'",
            [old_body.to_string()],
        )
        .expect("store the old notice format");
    assert_eq!(changed, 1);

    let reopened = spawn_rpc(&fixture, &["--session", &session_id]);
    reopened.wait_for_frame("idle-triggered notice turn", |frame| frame["type"] == "agent_end");
    let request = requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("notice turn provider request");
    assert_plain_text_notice(&last_user_message(&request));
    wait_for_terminal_notice_status(&control_db, None);
}

/// QA r135 F3 (print mode): `pi -p --session <id> "message"` delivers the pending job notice as
/// its own turn first, then runs the user's turn; stdout is the reply to the user's message.
#[test]
fn print_reopen_delivers_a_pending_job_notice_before_the_user_message() {
    let fixture = fixture();
    let (port, requests) = spawn_reply_by_prompt_server();
    let session_id = leave_a_pending_job_notice(&fixture, port, &requests);

    let output = run_rust(
        &fixture,
        &["-p", "--offline", "--session", &session_id, "user question"],
    );
    assert_eq!(output.stdout, "user-ack\n", "{}", output.stderr);
    let prompts = std::iter::from_fn(|| requests.try_recv().ok())
        .map(|request| last_user_message(&request))
        .collect::<Vec<_>>();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[0].contains(NOTICE_TEXT), "{prompts:?}");
    assert!(prompts[1].contains("user question"), "{prompts:?}");
}

/// QA r137 F1: when `wait_agent` is the first to find that a job's runner died, it reports the
/// lost job, and the owner session does not get the same outcome again as a notice turn when it
/// is reopened. QA r137 F2: the error names the job's runner, not the owner session.
#[test]
fn wait_agent_reporting_a_lost_job_settles_its_owner_notice() {
    let fixture = fixture();
    let (port, requests) = spawn_reply_by_prompt_server();
    write_models_with_api_key(&fixture, port);
    write_isolated_tool_settings(&fixture);
    let control_db = fixture.state_dir.join("control.sqlite");
    let mut owner = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    let session_id = start_persisted_session(&mut owner);
    detach_bash_waiting_for(&mut owner, &fixture.work.join("never-released"));
    kill_job_runner(&fixture, &control_db, "bash_1");

    owner.send(json!({"id": "wait", "type": "call_tool", "toolName": "wait_agent", "params": {}}));
    let wait = owner.response("wait").to_string();
    assert!(wait.contains("Job runner process exited"), "{wait}");
    assert!(!wait.contains("owner process"), "{wait}");
    let pending_notices = rusqlite::Connection::open(&control_db)
        .expect("control DB")
        .query_row(
            "SELECT count(*) FROM multi_agent_mailbox_messages WHERE message_id LIKE 'terminal:bash_1:%'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .expect("terminal notices");
    assert_eq!(
        pending_notices, 0,
        "wait_agent reported the job; its notice must not stay pending"
    );
    drop(owner);
    while requests.try_recv().is_ok() {}

    let output = run_rust(
        &fixture,
        &["-p", "--offline", "--session", &session_id, "user question"],
    );
    assert_eq!(output.stdout, "user-ack\n", "{}", output.stderr);
    let prompts = std::iter::from_fn(|| requests.try_recv().ok())
        .map(|request| last_user_message(&request))
        .collect::<Vec<_>>();
    assert_eq!(prompts.len(), 1, "the lost job is reported a second time: {prompts:?}");
}

/// QA r137 F1: an open, idle owner session finds a job whose runner died on its runtime mailbox
/// poll, without a reopen or `wait_agent`. Recovery stops the job's payload, and the owner gets
/// one `lost_runtime` notice turn, which a later reopen does not deliver again.
#[test]
fn an_open_owner_reports_a_job_whose_runner_died_on_its_mailbox_poll() {
    // The poll interval is 30 seconds; the first tick runs one interval after the session starts.
    const POLL_TICK_TIMEOUT: Duration = Duration::from_secs(45);
    let fixture = fixture();
    let (port, requests) = spawn_reply_by_prompt_server();
    write_models_with_api_key(&fixture, port);
    write_isolated_tool_settings(&fixture);
    let control_db = fixture.state_dir.join("control.sqlite");
    let beat = fixture.work.join("beat");
    let mut owner = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    let session_id = start_persisted_session(&mut owner);
    detach_bash(
        &mut owner,
        // Outlast both 45-second waits but stop if this test exits before recovery.
        &format!(
            "for i in {{1..2400}}; do echo x >> '{}' || exit 3; sleep 0.05; done; exit 3",
            beat.display()
        ),
    );
    // Under load the payload can start after the detach returns; kill the runner only once the
    // payload runs, so the recovery below has a payload to stop.
    let started = Instant::now();
    while !beat.exists() {
        assert!(
            started.elapsed() < POLL_TICK_TIMEOUT,
            "the detached payload never started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    kill_job_runner(&fixture, &control_db, "bash_1");
    while requests.try_recv().is_ok() {}

    let request = requests
        .recv_timeout(POLL_TICK_TIMEOUT)
        .expect("the open owner reports the lost job without a reopen or wait_agent");
    let notice = last_user_message(&request);
    assert!(
        notice.contains("Background job bash_1 finished (lost_runtime)."),
        "{notice}"
    );
    assert!(
        notice.contains("Error: Job runner process exited before terminal confirmation."),
        "{notice}"
    );
    owner.wait_for_frame("lost-job notice turn", |frame| frame["type"] == "agent_end");
    let stopped_len = std::fs::metadata(&beat).expect("payload beat").len();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        std::fs::metadata(&beat).expect("payload beat").len(),
        stopped_len,
        "recovery must stop the lost job's payload"
    );
    drop(owner);
    while requests.try_recv().is_ok() {}

    let output = run_rust(
        &fixture,
        &["-p", "--offline", "--session", &session_id, "user question"],
    );
    assert_eq!(output.stdout, "user-ack\n", "{}", output.stderr);
    let prompts = std::iter::from_fn(|| requests.try_recv().ok())
        .map(|request| last_user_message(&request))
        .collect::<Vec<_>>();
    assert_eq!(prompts.len(), 1, "the lost job is reported a second time: {prompts:?}");
}

/// SIGKILLs the detached runner of `job_id`, read from the job's runtime ownership. The pid must
/// belong to this test's runner: its command line names the fixture's job artifacts.
fn kill_job_runner(fixture: &Fixture, control_db: &Path, job_id: &str) {
    let identity: String = rusqlite::Connection::open(control_db)
        .expect("control DB")
        .query_row(
            "SELECT process_identity FROM multi_agent_runtime_owners WHERE agent_id = ?",
            [job_id],
            |row| row.get(0),
        )
        .expect("job runner identity");
    let pid = serde_json::from_str::<Value>(&identity).expect("identity JSON")["pid"]
        .as_i64()
        .expect("runner pid") as i32;
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).expect("runner cmdline");
    let cmdline = String::from_utf8_lossy(&cmdline);
    assert!(
        cmdline.contains("--internal-detached-bash-runner") && cmdline.contains(&*fixture.agent_dir.to_string_lossy()),
        "pid {pid} is not this test's runner: {cmdline}"
    );
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid).expect("runner pid"),
        rustix::process::Signal::KILL,
    )
    .expect("SIGKILL the runner");
}

/// QA r145 EED F2 (user decision 2026-12-11, "Yes, pick it up on the next poll/turn"): an open
/// session shows a name that another process stored with the session picker's control DB write,
/// at its next runtime mailbox poll. A later rename by the session itself is not announced again.
#[test]
fn an_open_session_adopts_a_rename_from_another_process_on_its_mailbox_poll() {
    // The poll interval is 30 seconds; the first tick runs one interval after the session starts.
    const POLL_TICK_TIMEOUT: Duration = Duration::from_secs(40);
    let fixture = fixture();
    let (port, _requests) = spawn_reply_by_prompt_server();
    write_models_with_api_key(&fixture, port);
    let mut owner = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    start_persisted_session(&mut owner);
    rename_over_rpc(&mut owner, "alpha");
    let session_file = read_rpc_state(&mut owner)["sessionFile"]
        .as_str()
        .expect("session file")
        .to_owned();

    let control_db = fixture.state_dir.join("control.sqlite").display().to_string();
    let renamed = pi_coding_agent::core::session_control_db::write_session_name(
        control_db,
        session_file,
        Some(&"beta".into()),
        None,
    )
    .expect("rename from another process");
    assert!(renamed.written);

    let adopted = next_session_info_changed(&owner, POLL_TICK_TIMEOUT).expect("the poll adopts the stored name");
    assert_eq!(adopted["name"], "beta");
    assert_eq!(read_rpc_state(&mut owner)["sessionName"], "beta");

    rename_over_rpc(&mut owner, "gamma");
    let repeated = next_session_info_changed(&owner, POLL_TICK_TIMEOUT);
    assert_eq!(repeated, None, "the next poll announced the name again");
    assert_eq!(read_rpc_state(&mut owner)["sessionName"], "gamma");
}

fn rename_over_rpc(rpc: &mut RpcProcess, name: &str) {
    rpc.send(json!({"id": "rename", "type": "set_session_name", "name": name}));
    rpc.wait_for_frame("rename event", |frame| {
        frame["type"] == "session_info_changed" && frame["name"] == name
    });
}

fn read_rpc_state(rpc: &mut RpcProcess) -> Value {
    rpc.send(json!({"id": "state", "type": "get_state"}));
    rpc.response("state")["data"].clone()
}

/// The next `session_info_changed` frame within `timeout`, or `None` when none arrives.
fn next_session_info_changed(rpc: &RpcProcess, timeout: Duration) -> Option<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let line = match rpc.responses.recv_timeout(remaining) {
            Ok(line) => line,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return None,
            Err(error) => panic!("RPC frames: {error}"),
        };
        let frame: Value = serde_json::from_str(&line).expect("RPC frame JSON");
        if frame["type"] == "session_info_changed" {
            return Some(frame);
        }
    }
}

/// Starts an owner session, moves a bash call to the background, leaves the session and finishes
/// the job, so its notice stays pending in the control DB. Returns the owner's session ID.
fn leave_a_pending_job_notice(fixture: &Fixture, port: u16, requests: &Receiver<Vec<u8>>) -> String {
    write_models_with_api_key(fixture, port);
    write_isolated_tool_settings(fixture);
    let release = fixture.work.join("release");

    let mut owner = spawn_rpc(fixture, &["--model", "demo/demo-model"]);
    let session_id = start_persisted_session(&mut owner);
    detach_bash_waiting_for(&mut owner, &release);
    // Leave the owner session so that no live listener can receive the job's wake.
    owner.send(json!({"id": "new", "type": "new_session"}));
    assert_eq!(owner.response("new")["success"], true);

    std::fs::write(&release, "").expect("release the detached job");
    wait_for_terminal_notice_status(&fixture.state_dir.join("control.sqlite"), Some("pending"));
    drop(owner);
    while requests.try_recv().is_ok() {}
    session_id
}

/// The notice names the job, its outcome and its output file, as plain text.
fn assert_plain_text_notice(prompt: &str) {
    assert!(prompt.contains(NOTICE_TEXT), "{prompt}");
    assert!(prompt.contains("\nSummary: "), "{prompt}");
    let output = prompt
        .lines()
        .find_map(|line| line.strip_prefix("Output: "))
        .unwrap_or_else(|| panic!("no output path: {prompt}"));
    assert!(output.ends_with("output.log"), "{prompt}");
    assert!(
        std::fs::read_to_string(output).is_ok_and(|text| text.contains("finished")),
        "{prompt}"
    );
    assert!(!prompt.contains("multi_agent_terminal"), "{prompt}");
}

/// The text of the last user message in an OpenAI chat-completions request, skipping the
/// session-name reminder that follows the prompt in an unnamed session.
fn last_user_message(request: &[u8]) -> String {
    let request: Value = serde_json::from_slice(request).expect("provider request JSON");
    request["messages"]
        .as_array()
        .expect("request messages")
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| match &message["content"] {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect(),
            content => panic!("unexpected user content: {content}"),
        })
        .rfind(|text| !text.starts_with("This session has no name yet."))
        .expect("a user message")
}

/// A provider that answers a job notice with "notice-ack" and any other prompt with "user-ack".
fn spawn_reply_by_prompt_server() -> (u16, Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("mock provider request");
            let Some(request) = read_provider_request(&mut stream) else {
                continue;
            };
            let reply = if last_user_message(&request).contains("Background job") {
                "notice-ack"
            } else {
                "user-ack"
            };
            let _ = sender.send(request);
            write_sse(
                &mut stream,
                &SSE_BODY.replace("\"content\":\"hello\"", &format!("\"content\":\"{reply}\"")),
            );
        }
    });
    (port, receiver)
}

pub(super) fn spawn_rpc(fixture: &Fixture, args: &[&str]) -> RpcProcess {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline"])
        .args(args)
        .env_remove("PI_HEADLESS_TOOL_AUTO_DETACH_MS");
    spawn_rpc_command(fixture, command)
}

/// The reopened process gets no `--api-key`, so the provider key lives in models.json.
pub(super) fn write_models_with_api_key(fixture: &Fixture, port: u16) {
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

#[cfg(target_os = "linux")]
#[test]
fn rpc_bash_reports_only_its_own_firewall_refusal() {
    let fixture = fixture();
    let (port, _requests) = spawn_sse_capture_server();
    write_models_with_api_key(&fixture, port);
    write_isolated_tool_settings(&fixture);
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(["--mode", "rpc", "--offline", "--model", "demo/demo-model"]);
    command.env("XDG_RUNTIME_DIR", &fixture.work);
    let mut rpc = spawn_rpc_command(&fixture, command);
    let session = start_persisted_session(&mut rpc);
    let records = fixture.work.join("appfw/refusals");
    std::fs::create_dir_all(&records).unwrap();
    let script = r#"import datetime, json, os, sys
record = dict(at=datetime.datetime.now(datetime.timezone.utc).isoformat(), kind='warp',
              process='kubectl', destination='24.199.66.69:443', pid=os.getpid(), ancestors=[os.getppid()])
with open('appfw/refusals/' + sys.argv[1] + '.jsonl', 'w') as out:
    print(json.dumps(record), file=out)
sys.exit('connection refused')"#;
    std::fs::write(fixture.work.join("refused.py"), script).unwrap();
    let denied = format!("exec python3 refused.py {session}");
    for (id, command) in [
        ("denied", denied.as_str()),
        ("ordinary", "echo connection refused; exit 1"),
    ] {
        rpc.send(json!({"id":id,"type":"call_tool","toolName":"bash","params":{"command":command}}));
        let response = rpc.response(id).to_string();
        assert!(response.contains("connection refused"), "{response}");
        assert_eq!(response.contains("WARP access is off"), id == "denied", "{response}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn restarted_rpc_reaps_a_child_that_already_exited_before_exec() {
    let fixture = fixture();
    let (port, _requests) = spawn_sse_capture_server();
    write_models_with_api_key(&fixture, port);
    write_isolated_tool_settings(&fixture);
    let mut owner = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    let session = start_persisted_session(&mut owner);
    let state = read_rpc_state(&mut owner);
    drop(owner);

    // WNOWAIT leaves the exited child for Pi to inherit under the same PID.
    let mut command = Command::new("python3");
    command.args([
        "-c",
        r#"
import os, sys
pid = os.fork()
if pid == 0:
    os._exit(0)
os.waitid(os.P_PID, pid, os.WEXITED | os.WNOWAIT)
with open('exited-pid', 'w') as f:
    print(pid, file=f)
os.environ['PI_SELF_RESTART_OLD_PID'] = str(os.getpid())
os.execv(sys.argv[1], [sys.argv[1], '--mode', 'rpc', '--offline'])
"#,
        env!("CARGO_BIN_EXE_pi"),
    ]);
    command
        .env("PI_SELF_RESTART_REQUEST", "1")
        .env("PI_SELF_RESTART_SESSION", state["sessionFile"].as_str().unwrap());
    let mut rpc = spawn_rpc_command(&fixture, command);
    assert_eq!(read_rpc_state(&mut rpc)["sessionId"], session);
    let pid = std::fs::read_to_string(fixture.work.join("exited-pid")).unwrap();
    assert_child_reaped(Path::new(&format!("/proc/{}", pid.trim())));
}

#[cfg(target_os = "linux")]
fn assert_child_reaped(child: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.exists() {
        assert!(
            Instant::now() < deadline,
            "unreaped child {child:?}: {:?}",
            std::fs::read_to_string(child.join("status"))
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn restarted_rpc_reaps_a_runner_that_finishes_after_exec() {
    let fixture = fixture();
    let (port, _requests) = spawn_sse_capture_server();
    write_models_with_api_key(&fixture, port);
    write_isolated_tool_settings(&fixture);
    let mut rpc = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    start_persisted_session(&mut rpc);
    let release = fixture.work.join("release");
    let pid_file = fixture.work.join("runner-pid");
    let gate = wait_for_release(&release, 1500);
    let command = format!("echo $PPID > runner-pid.tmp && mv runner-pid.tmp runner-pid; {gate}; echo done > completed");
    detach_bash(&mut rpc, &command);
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    while !pid_file.exists() {
        assert!(Instant::now() < deadline, "payload did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid: u32 = std::fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
    let child = PathBuf::from(format!("/proc/{pid}"));
    let rpc_pid = rpc.child.id();
    let parent = format!("PPid:\t{rpc_pid}");
    let status = || std::fs::read_to_string(child.join("status")).unwrap();
    assert!(status().lines().any(|line| line == parent), "runner not owned by RPC");
    rpc.send(json!({"id":"restart","type":"call_tool","toolName":"restart_self","params":{}}));
    wait_for_rpc_restart(&mut rpc);
    assert!(status().lines().any(|line| line == parent));
    std::fs::write(release, "").unwrap();
    assert_child_reaped(&child);
    assert_eq!(
        std::fs::read_to_string(fixture.work.join("completed")).unwrap(),
        "done\n"
    );
    rpc.send(json!({"id":"new-child","type":"call_tool","toolName":"bash","params":{"command":"exit 7"}}));
    let response = rpc.response("new-child");
    assert!(
        response.to_string().contains("Command exited with code 7"),
        "{response}"
    );
}

/// `restart_self` execs in place, so the daemon never binds the new image's pipe again; it
/// must bind it itself and keep routing `host=` hub traffic through the daemon instead of
/// starting the configured `server.hubCommand` link (live 2026-12-15 on aso).
#[cfg(target_os = "linux")]
#[test]
fn restarted_daemon_worker_keeps_routing_hub_traffic_through_its_daemon_pipe() {
    let fixture = fixture();
    let (port, _requests) = spawn_sse_capture_server();
    write_models_with_api_key(&fixture, port);
    let link_started = fixture.work.join("link-started");
    let settings = json!({
        "approvalPreset":"auto-approve", "approvalPolicy":"auto-approve",
        "disabledExtensions":["claude-memory-enrich","claude-memory-session-end"],
        "server":{"hub":"fake-hub","hubCommand":["touch", link_started]}
    });
    std::fs::write(fixture.agent_dir.join("settings.json"), settings.to_string()).unwrap();
    let mut rpc = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    start_persisted_session(&mut rpc);
    rpc.send(json!({"id":"bind","type":"bind_worker_pipe","computerUse":false}));
    assert_eq!(rpc.response("bind")["success"], true);
    rpc.send(json!({"id":"restart","type":"call_tool","toolName":"restart_self","params":{}}));
    wait_for_rpc_restart(&mut rpc);

    let params = json!({"command":"hostname","host":"fake-hub"});
    rpc.send(json!({"id":"remote","type":"call_tool","toolName":"bash","params":params}));
    let open = rpc.wait_for_frame("hub_open over the daemon pipe", |frame| {
        frame["type"] == "worker_request" || frame["id"] == "remote"
    });
    assert_eq!(open["method"], "hub_open", "{open}");
    rpc.send(json!({"type":"worker_response","id":open["id"],"success":false,"error":"refused"}));
    rpc.response("remote");
    assert!(!link_started.exists(), "the restarted worker started its own hub link");
}

fn detach_bash_waiting_for(rpc: &mut RpcProcess, release: &Path) {
    let command = format!("{}; echo finished", wait_for_release(release, 1500));
    detach_bash(rpc, &command);
}

fn detach_bash(rpc: &mut RpcProcess, command: &str) {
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
pub(super) fn wait_for_terminal_notice_status(control_db: &Path, status: Option<&str>) {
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

/// QA r143 EDY-1 (user decision 2026-12-11, "Always stdout"): `--help` and `--list-models` write
/// to stdout whatever the mode flags, so `pi --mode json --list-models | jq` receives the output.
#[test]
fn help_and_list_models_write_to_stdout_in_print_and_json_modes() {
    let fixture = fixture();
    for (args, expected) in [
        (&["--mode", "json", "--list-models"][..], "No models available."),
        (&["-p", "--help"][..], "pi - AI coding assistant"),
        (&["--mode", "json", "--help"][..], "pi - AI coding assistant"),
    ] {
        let output = run_rust(&fixture, args);
        assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        assert!(output.stdout.starts_with(expected), "{args:?}: {}", output.stdout);
        assert_eq!(output.stderr, "", "{args:?}");
    }
}

/// QA r143 EDY-3 (user decision 2026-12-11, "Yes, name the path"): `--session <directory>` names
/// the path and exits 1 instead of a bare EISDIR, before any session file is written.
#[test]
fn session_directory_is_rejected_with_its_path_before_creating_a_session() {
    let fixture = fixture();
    let target = fixture.work.join("not-a-session");
    let session_dir = fixture.work.join("sessions");
    for directory in [&target, &session_dir] {
        std::fs::create_dir_all(directory).expect("fixture directory");
    }
    let target_arg = target.display().to_string();
    let session_dir_arg = session_dir.display().to_string();

    let output = run_rust(
        &fixture,
        &[
            "--offline",
            "--session-dir",
            &session_dir_arg,
            "--session",
            &target_arg,
            "-p",
            "hi",
        ],
    );

    assert_eq!(output.code, 1, "{}", output.stderr);
    assert_eq!(
        output.stderr,
        format!("Error: --session {target_arg} is a directory, not a session file\n")
    );
    assert_eq!(output.stdout, "");
    assert_eq!(std::fs::read_dir(&target).expect("target directory").count(), 0);
    assert_eq!(std::fs::read_dir(&session_dir).expect("session directory").count(), 0);
}

/// Maintenance report 2026-12-25: the job cleanup ran before the session start and for `--help`.
#[test]
fn expired_job_directories_are_pruned_by_a_session_and_not_by_help() {
    let fixture = fixture();
    let expired = fixture.agent_dir.join("detached-jobs/deleted-session/bash_1");
    std::fs::create_dir_all(&expired).expect("job directory");
    let two_days_ago = std::time::SystemTime::now() - Duration::from_secs(48 * 60 * 60);
    std::fs::File::open(&expired)
        .and_then(|directory| directory.set_modified(two_days_ago))
        .expect("expired job directory");

    let help = run_rust(&fixture, &["--help"]);
    assert_eq!(help.code, 0, "{}", help.stderr);
    assert!(expired.exists(), "--help must not clean up job directories");

    let mut rpc = spawn_rpc(&fixture, &[]);
    rpc.send(json!({"id": "state", "type": "get_state"}));
    rpc.response("state");
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    while expired.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !expired.exists(),
        "a started session must clean up expired job directories"
    );
}

/// Maintenance report 2026-12-25: a session start waited 128 s for the job cleanup.
#[test]
fn a_session_answers_before_the_job_cleanup_is_finished() {
    let fixture = fixture();
    let jobs = fixture.agent_dir.join("detached-jobs/deleted-session");
    let two_days_ago = std::time::SystemTime::now() - Duration::from_secs(48 * 60 * 60);
    for index in 0..20_000 {
        let job = jobs.join(format!("bash_{index}"));
        std::fs::create_dir_all(&job).expect("job directory");
        std::fs::File::open(&job)
            .and_then(|directory| directory.set_modified(two_days_ago))
            .expect("expired job directory");
    }
    let remaining = || std::fs::read_dir(&jobs).expect("job directories").count();

    let mut rpc = spawn_rpc(&fixture, &[]);
    rpc.send(json!({"id": "state", "type": "get_state"}));
    rpc.response("state");
    assert!(remaining() > 0, "the session start must not wait for the job cleanup");

    let deadline = Instant::now() + Duration::from_secs(60);
    while remaining() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(remaining(), 0, "the cleanup must finish in the background");
}
