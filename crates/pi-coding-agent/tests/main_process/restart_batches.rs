//! Parallel tool batches that a Pi restart or a SIGTERM interrupts (QA r147 EEH F1, F2).

use super::part_4::{spawn_rpc, wait_for_terminal_notice_status, write_models_with_api_key};
use super::*;
use serde_json::json;

const CONTINUATION_FAILURE: &str = "Failed to continue restored session";
const NO_RESULT: &str = "No result provided";
/// Written by the systemctl stub when the job finished during the restart handoff.
const JOB_FINISHED_MARKER: &str = "job-finished-before-restart";

/// QA r147 EEH F1: a bash call that a restart moved to the background and that finished before
/// the restarted process resolved the batch gets its background-job result, not the "rerun it"
/// interruption text, which invites a second run of a finished command. The systemctl stub runs
/// inside the restart handoff: it releases the bash call, then waits until its job is completed,
/// so the restarted process always sees a finished job without a live worker. QA r147 EEH F2:
/// the restarted process continues the run before it delivers the job notice, so stderr reports
/// no failed continuation.
#[test]
fn restart_gives_a_finished_background_bash_call_its_job_result() {
    let fixture = fixture();
    let (mut rpc, _requests) = restart_while_bash_finishes(&fixture);
    assert!(
        fixture.work.join(JOB_FINISHED_MARKER).exists(),
        "the job must finish before the restarted process resolves the batch"
    );
    let messages = wait_for_job_notice(&mut rpc);
    let result = tool_result(&messages, "rs_a");
    let text = result["content"][0]["text"].as_str().expect("rs_a result text");
    assert!(
        text.starts_with("Moved to background as job bash_1 during a Pi restart"),
        "{result}"
    );
    assert_eq!(result["isError"], false, "{result}");
    let counter = std::fs::read_to_string(fixture.work.join("counter.txt")).expect("counter");
    assert_eq!(counter, "R1\n");
    let stderr = rpc.terminate_and_read_stderr();
    assert!(!stderr.contains(CONTINUATION_FAILURE), "{stderr}");
}

/// Runs one batch of bash `rs_a` and `restart_self`. The restart handoff releases `rs_a` and
/// waits until its job is completed. Returns the RPC process after the restart and the provider
/// requests, which must stay open while the provider serves.
fn restart_while_bash_finishes(fixture: &Fixture) -> (RpcProcess, Receiver<Vec<u8>>) {
    let release = fixture.work.join("release");
    let bash = json!({"command": format!(
        "{}; echo R1 >> '{}'; echo r1",
        wait_for_release(&release, 1500),
        fixture.work.join("counter.txt").display()
    )});
    let (port, requests) = spawn_scripted_provider(tool_batch_sse(&[
        ("rs_a", "bash", bash),
        ("rs_restart", "restart_self", json!({})),
    ]));
    prepare_auto_approved_provider(fixture, port);
    let private_bin = write_job_waiting_systemctl(fixture, &release, &fixture.work.join(JOB_FINISHED_MARKER));
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline", "--model", "demo/demo-model"])
        .env("PATH", path_with(&private_bin))
        .env_remove("PI_HEADLESS_TOOL_AUTO_DETACH_MS");
    let mut rpc = spawn_rpc_command(fixture, command);
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Run the batch"}));
    assert_eq!(rpc.response("prompt")["success"], true);
    wait_for_rpc_restart(&mut rpc);
    (rpc, requests)
}

/// QA r147 EEH F2: reopening a session whose bash call SIGTERM moved to the background, after the
/// job finished and left its notice pending, continues the restored batch first: the call gets
/// its real output and the model never sees `No result provided` for it. The job notice comes
/// after, and nothing is written to stderr.
#[test]
fn rpc_reopen_continues_the_restored_batch_before_the_pending_job_notice() {
    let fixture = fixture();
    let counter = fixture.work.join("counter.txt");
    let started = fixture.work.join("started");
    let release = fixture.work.join("release");
    let bash = gated_slow_call(&started, &release, &counter, 0);
    let (port, requests) = spawn_scripted_provider(tool_batch_sse(&[("t_slow", "bash", bash)]));
    prepare_auto_approved_provider(&fixture, port);
    let state = sigterm_during_bash_call(&fixture, &started, &[]);
    release_job_until_its_notice_is_pending(&fixture, &release, &requests);

    let session_id = state["sessionId"].as_str().expect("session ID");
    let mut reopened = spawn_rpc(&fixture, &["--session", session_id]);
    reopened.wait_for_frame("first turn after reopen", |frame| frame["type"] == "agent_settled");
    assert_real_result_precedes_the_notice(&wait_for_job_notice(&mut reopened));
    assert_model_requests_carry_the_real_result(&requests);
    let stderr = reopened.terminate_and_read_stderr();
    assert!(!stderr.contains(CONTINUATION_FAILURE), "{stderr}");
    assert_eq!(stderr, "");
    assert_eq!(std::fs::read_to_string(&counter).expect("counter"), "S\n");
}

/// A session stopped while a secret dialog is open asks again after reopening. The calls behind
/// the dialog run after the new answer and are not listed as started before it.
#[test]
fn rpc_reopen_asks_for_a_pending_secret_again() {
    let fixture = fixture();
    let secret = fixture.work.join("private/key");
    let note = fixture.work.join("note.txt");
    std::fs::write(&note, "note text").expect("write the note");
    let (port, _requests) = spawn_scripted_provider(tool_batch_sse(&[
        (
            "t_secret",
            "ask_secret",
            json!({"path": secret, "label": "Fixture passphrase"}),
        ),
        ("t_read", "read", json!({"path": note})),
    ]));
    prepare_auto_approved_provider(&fixture, port);
    let is_dialog = |frame: &Value| frame["type"] == "extension_ui_request" && frame["method"] == "input";
    let mut rpc = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Run the batch"}));
    let first = rpc.wait_for_frame("first secret dialog", is_dialog);
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");
    let session_id = state["data"]["sessionId"].as_str().expect("session ID").to_owned();
    rpc.terminate_and_read_stderr();

    let mut reopened = spawn_rpc(&fixture, &["--session", &session_id]);
    let second = reopened.wait_for_frame("second secret dialog", is_dialog);
    assert_ne!(second["id"], first["id"]);
    assert_eq!(second["title"], "Fixture passphrase");
    assert_eq!(second["secret"], true);
    reopened.send(json!({"id": "waiting", "type": "get_messages"}));
    let waiting = reopened.response("waiting");
    let starts = waiting["data"]["toolCallStarts"].as_object().expect("tool call starts");
    assert_eq!(starts.keys().collect::<Vec<_>>(), ["t_secret"]);

    reopened.send(json!({"type": "extension_ui_response", "id": second["id"], "value": "fixture-value"}));
    reopened.wait_for_frame("settled turn", |frame| frame["type"] == "agent_settled");
    assert_eq!(
        std::fs::read_to_string(&secret).expect("saved secret"),
        "fixture-value\n"
    );
    reopened.send(json!({"id": "messages", "type": "get_messages"}));
    let response = reopened.response("messages");
    let messages = response["data"]["messages"].as_array().expect("messages");
    assert_eq!(tool_result(messages, "t_read")["content"][0]["text"], "note text");
}

/// A message that arrives while a secret dialog is open waits; the dialog still takes the answer.
#[test]
fn rpc_steering_leaves_an_open_secret_dialog_answerable() {
    let fixture = fixture();
    let secret = fixture.work.join("private/key");
    let note = fixture.work.join("note.txt");
    std::fs::write(&note, "note text").expect("write the note");
    let (port, _requests) = spawn_scripted_provider(tool_batch_sse(&[
        ("t_read", "read", json!({"path": note})),
        (
            "t_secret",
            "ask_secret",
            json!({"path": secret, "label": "Fixture passphrase"}),
        ),
    ]));
    prepare_auto_approved_provider(&fixture, port);
    let mut rpc = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Run the batch"}));
    let dialog = rpc.wait_for_frame("secret dialog", |frame| {
        frame["type"] == "extension_ui_request" && frame["method"] == "input"
    });

    rpc.send(json!({"id": "steer", "type": "steer", "message": "A new message"}));
    assert_eq!(rpc.response("steer")["success"], true);
    rpc.send(json!({"type": "extension_ui_response", "id": dialog["id"], "value": "fixture-value"}));
    rpc.wait_for_frame("settled turn", |frame| frame["type"] == "agent_settled");

    assert_eq!(
        std::fs::read_to_string(&secret).expect("saved secret"),
        "fixture-value\n"
    );
}

/// QA r150: after reopening, the call and the job notice must agree on the command's exit code.
#[test]
fn rpc_reopen_keeps_the_exit_code_of_an_interrupted_bash_call_that_failed() {
    let fixture = fixture();
    let interrupted = interrupt_running_bash_call(&fixture, 37);
    let session_id = interrupted.state["sessionId"].as_str().expect("session ID");
    let mut reopened = spawn_rpc(&fixture, &["--session", session_id]);
    wait_for_restored_call_start(&reopened);
    std::fs::write(&interrupted.release, "").expect("release the job");
    let messages = wait_for_job_notice(&mut reopened);
    let result = tool_result(&messages, "t_slow");
    assert_eq!(
        result["content"][0]["text"], "slow\n\n\nCommand exited with code 37",
        "{result}"
    );
    assert_eq!(result["isError"], true, "{result}");
    let notice = messages
        .iter()
        .find(|message| is_job_notice(message))
        .expect("job notice");
    let notice_text = notice["content"].to_string();
    assert!(notice_text.contains("Process exited with exit code 37."), "{notice}");
}

/// QA r147 EEH F2, TUI path: `pi --continue` on a session whose parallel batch SIGTERM stopped
/// while its slow bash call ran, after that call's job finished and left its notice pending,
/// continues the restored batch first. The slow call gets its real output, the finished call does
/// not run again, the model never sees `No result provided`, the job notice comes after the
/// result, and the TUI shows no failed continuation.
#[test]
fn tui_continue_runs_the_restored_batch_before_the_pending_job_notice() {
    let fixture = fixture();
    let interrupted = interrupt_parallel_batch(&fixture);
    let environment = environment(&fixture, &fixture.package_dir);
    let tui = crate::shared_pty::spawn(
        env!("CARGO_BIN_EXE_pi").as_ref(),
        &["--continue"],
        &environment,
        &fixture.work,
    );
    interrupted.assert_restored_batch_precedes_the_notice(&fixture, &tui);
}

/// QA r147 EEH F2, TUI switch path: `/resume` of the same interrupted session from a running TUI
/// continues the restored batch before the pending job notice.
#[test]
fn tui_resume_runs_the_restored_batch_before_the_pending_job_notice() {
    let fixture = fixture();
    let interrupted = interrupt_parallel_batch(&fixture);
    let environment = environment(&fixture, &fixture.package_dir);
    let mut tui = crate::shared_pty::spawn(env!("CARGO_BIN_EXE_pi").as_ref(), &[], &environment, &fixture.work);
    tui.wait_for("demo-model", RPC_RESPONSE_TIMEOUT);
    tui.write_input("/resume");
    std::thread::sleep(Duration::from_millis(200));
    tui.write_input("\r");
    tui.wait_for("Run the batch", RPC_RESPONSE_TIMEOUT);
    std::thread::sleep(Duration::from_millis(200));
    tui.write_input("\r");
    interrupted.assert_restored_batch_precedes_the_notice(&fixture, &tui);
}

/// QA r148 EEJ F2 (supervisor decision 2026-12-11): an RPC `abort` of the restored continuation
/// while it waits for the bash job it adopted as the call cancels that job, as an abort of a live
/// foreground bash call kills it. The job ends `aborted` and its command never finishes.
#[test]
fn rpc_abort_cancels_the_bash_job_a_restored_batch_adopted() {
    let fixture = fixture();
    let interrupted = interrupt_running_bash_call(&fixture, 0);
    let session_id = interrupted.state["sessionId"].as_str().expect("session ID");
    let mut reopened = spawn_rpc(&fixture, &["--session", session_id]);
    wait_for_adopted_job(&reopened);
    reopened.send(json!({"id": "abort", "type": "abort"}));
    expect_confirmed_abort(&reopened, "abort");
    interrupted.assert_adopted_job_was_cancelled(&fixture);
}

/// QA r148 EEJ F2, switch path: `switch_session` away from the restored continuation while it
/// waits for its adopted bash job cancels that job.
#[test]
fn rpc_switch_away_cancels_the_bash_job_a_restored_batch_adopted() {
    let fixture = fixture();
    let interrupted = interrupt_running_bash_call(&fixture, 0);
    let mut rpc = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "hello B"}));
    assert_eq!(rpc.response("prompt")["success"], true);
    rpc.wait_for_frame("session B turn", |frame| frame["type"] == "agent_settled");
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let session_b = rpc.response("state")["data"]["sessionFile"].clone();
    let session_a = interrupted.state["sessionFile"].clone();
    rpc.send(json!({"id": "to_a", "type": "switch_session", "sessionPath": session_a}));
    assert_eq!(rpc.response("to_a")["success"], true);
    wait_for_adopted_job(&rpc);
    rpc.send(json!({"id": "to_b", "type": "switch_session", "sessionPath": session_b}));
    expect_confirmed_abort(&rpc, "to_b");
    interrupted.assert_adopted_job_was_cancelled(&fixture);
}

/// A session whose bash call `t_slow` SIGTERM moved to the background; its job waits up to 20 s
/// for `release`, then writes `S` to the counter. Without a release it exits 3 and writes
/// nothing, so a failed test leaves no runner behind.
struct RunningBashCall {
    state: Value,
    release: PathBuf,
    /// Stays open while the provider serves the later requests.
    _requests: Receiver<Vec<u8>>,
}

fn gated_slow_call(started: &Path, release: &Path, counter: &Path, exit_code: u8) -> Value {
    json!({"command": format!(
        "touch '{}'; {}; echo S >> '{}'; echo slow; exit {exit_code}",
        started.display(), wait_for_release(release, 1000), counter.display()
    )})
}

fn interrupt_running_bash_call(fixture: &Fixture, exit_code: u8) -> RunningBashCall {
    let started = fixture.work.join("started");
    let release = fixture.work.join("release");
    let bash = gated_slow_call(&started, &release, &fixture.work.join("counter.txt"), exit_code);
    let (port, requests) = spawn_scripted_provider(tool_batch_sse(&[("t_slow", "bash", bash)]));
    prepare_auto_approved_provider(fixture, port);
    let state = sigterm_during_bash_call(fixture, &started, &[]);
    RunningBashCall {
        state,
        release,
        _requests: requests,
    }
}

fn expect_confirmed_abort(rpc: &RpcProcess, response_id: &str) {
    let end = rpc.wait_for_frame("adopted job result before response", |frame| {
        frame["id"] == response_id || (frame["type"] == "tool_execution_end" && frame["toolCallId"] == "t_slow")
    });
    assert_eq!(end["result"]["content"][0]["text"], "Command aborted", "{end}");
    assert_eq!(rpc.response(response_id)["success"], true);
}

fn wait_for_restored_call_start(rpc: &RpcProcess) {
    rpc.wait_for_frame("restored t_slow", |frame| {
        frame["type"] == "tool_execution_start" && frame["toolCallId"] == "t_slow"
    });
}

/// No frame reports the adoption, which follows the start event within milliseconds. An abort
/// before it leaves the job running, as specified, so the abort tests wait longer than that.
fn wait_for_adopted_job(rpc: &RpcProcess) {
    wait_for_restored_call_start(rpc);
    std::thread::sleep(Duration::from_millis(500));
}

impl RunningBashCall {
    /// The job of `t_slow` ends `aborted` without a release, and its command never writes `S`.
    fn assert_adopted_job_was_cancelled(&self, fixture: &Fixture) {
        let control_db = fixture.state_dir.join("control.sqlite");
        assert_eq!(
            bash_job_lifecycle(&control_db, "t_slow").as_deref(),
            Some("aborted"),
            "the RPC response must not precede confirmation that the adopted job stopped"
        );
        std::fs::write(&self.release, "").expect("release the job");
        std::thread::sleep(Duration::from_millis(300));
        let counter = match std::fs::read_to_string(fixture.work.join("counter.txt")) {
            Ok(counter) => counter,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => panic!("read counter.txt: {error}"),
        };
        assert_eq!(counter, "", "the cancelled command ran to completion");
    }
}

/// The lifecycle of the bash job of `tool_call_id`; `None` when no job row exists. A running job
/// records the call in its worker, a finished one in its result.
fn bash_job_lifecycle(control_db: &Path, tool_call_id: &str) -> Option<String> {
    use rusqlite::OptionalExtension;
    let db = rusqlite::Connection::open(control_db).expect("open control.sqlite");
    db.query_row(
        "SELECT json_extract(data, '$.lifecycle') FROM multi_agent_agents \
         WHERE coalesce(json_extract(data, '$.worker.toolCallId'), json_extract(data, '$.result.toolCallId')) = ?",
        [tool_call_id],
        |row| row.get::<_, Option<String>>(0),
    )
    .optional()
    .expect("query the bash job lifecycle")
    .flatten()
}

/// A session whose parallel batch SIGTERM stopped while its slow bash call ran; the call's
/// detached job has finished and its notice is pending.
struct InterruptedBatch {
    state: Value,
    requests: Receiver<Vec<u8>>,
}

fn interrupt_parallel_batch(fixture: &Fixture) -> InterruptedBatch {
    let counter = fixture.work.join("counter.txt");
    let started = fixture.work.join("started");
    let release = fixture.work.join("release");
    let fast = json!({"command": format!("echo F >> '{}'; echo fast", counter.display())});
    let slow = gated_slow_call(&started, &release, &counter, 0);
    let batch = tool_batch_sse(&[("t_fast", "bash", fast), ("t_slow", "bash", slow)]);
    let (port, requests) = spawn_scripted_provider(batch);
    prepare_auto_approved_provider(fixture, port);
    let state = sigterm_during_bash_call(fixture, &started, &["t_fast"]);
    release_job_until_its_notice_is_pending(fixture, &release, &requests);
    InterruptedBatch { state, requests }
}

impl InterruptedBatch {
    /// The reopened session saved the slow call's real output before the job notice, ran
    /// neither call again, never sent `No result provided`, and showed no failed continuation.
    fn assert_restored_batch_precedes_the_notice(&self, fixture: &Fixture, tui: &crate::shared_pty::PtyChild) {
        let session_file = Path::new(self.state["sessionFile"].as_str().expect("session file"));
        assert_real_result_precedes_the_notice(&wait_for_saved_notice_turn(session_file));
        assert_model_requests_carry_the_real_result(&self.requests);
        let screen = tui.output();
        assert!(!screen.contains("Agent is already processing"), "{screen}");
        let counter = std::fs::read_to_string(fixture.work.join("counter.txt")).expect("counter");
        assert_eq!(counter, "F\nS\n");
    }
}

/// Lets the detached bash job finish, waits until its notice is pending, and discards the
/// provider requests made so far.
fn release_job_until_its_notice_is_pending(fixture: &Fixture, release: &Path, requests: &Receiver<Vec<u8>>) {
    std::fs::write(release, "").expect("release the detached job");
    wait_for_terminal_notice_status(&fixture.state_dir.join("control.sqlite"), Some("pending"));
    while requests.try_recv().is_ok() {}
}

/// Polls the session file until the job notice has been answered, and returns its messages.
fn wait_for_saved_notice_turn(session_file: &Path) -> Vec<Value> {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    loop {
        let messages = saved_messages(session_file);
        let answered = messages
            .iter()
            .skip_while(|message| !is_job_notice(message))
            .any(|message| message["role"] == "assistant");
        if answered {
            return messages;
        }
        assert!(Instant::now() < deadline, "no answered job notice: {messages:#?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn saved_messages(session_file: &Path) -> Vec<Value> {
    std::fs::read_to_string(session_file)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["type"] == "message")
        .map(|entry| entry["message"].clone())
        .collect()
}

/// Starts an owner session, prompts the scripted batch, waits for the results of `finished_calls`,
/// and sends SIGTERM once the slow bash call runs. Returns the session state; the slow call
/// continues as a detached job.
fn sigterm_during_bash_call(fixture: &Fixture, started: &Path, finished_calls: &[&str]) -> Value {
    let mut owner = spawn_rpc(fixture, &["--model", "demo/demo-model"]);
    owner.send(json!({"id": "state", "type": "get_state"}));
    let state = owner.response("state")["data"].clone();
    owner.send(json!({"id": "prompt", "type": "prompt", "message": "Run the batch"}));
    assert_eq!(owner.response("prompt")["success"], true);
    for call in finished_calls {
        owner.wait_for_frame(call, |frame| {
            frame["type"] == "message_end" && frame["message"]["toolCallId"] == *call
        });
    }
    wait_for_path(started);
    let pid = rustix::process::Pid::from_raw(owner.child.id() as i32).expect("owner pid");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM the owner");
    // `Child::wait` closes stdin, and Pi ends with 0 when that end of input overtakes the signal.
    let stdin = owner.child.stdin.take();
    let status = owner.child.wait().expect("owner exit");
    drop(stdin);
    assert_eq!(status.code(), Some(143));
    state
}

/// The bash call's transcript result is its real output, saved before the job notice.
fn assert_real_result_precedes_the_notice(messages: &[Value]) {
    let result = tool_result(messages, "t_slow");
    assert_eq!(result["content"][0]["text"], "slow\n", "{result}");
    let result_index = message_index(messages, |message| message["toolCallId"] == "t_slow");
    let notice_index = message_index(messages, is_job_notice);
    assert!(result_index < notice_index, "{messages:#?}");
}

/// Every model request after the reopen has the real output for the call, never `No result provided`.
fn assert_model_requests_carry_the_real_result(requests: &Receiver<Vec<u8>>) {
    let first = requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("the reopened session made no model request");
    for request in std::iter::once(first).chain(std::iter::from_fn(|| requests.try_recv().ok())) {
        let request = String::from_utf8_lossy(&request);
        assert!(request.contains(r"slow\n"), "{request}");
        assert!(!request.contains(NO_RESULT), "{request}");
    }
}

/// Polls `get_messages` until the job notice has been delivered, and returns the messages.
fn wait_for_job_notice(rpc: &mut RpcProcess) -> Vec<Value> {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    loop {
        let messages = rpc_messages(rpc);
        if messages.iter().any(is_job_notice) {
            return messages;
        }
        assert!(Instant::now() < deadline, "no job notice: {messages:#?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn is_job_notice(message: &Value) -> bool {
    message["role"] == "user"
        && message["content"].to_string().contains("Background job bash_")
        && message["content"].to_string().contains(" finished")
}

fn message_index(messages: &[Value], matches: impl Fn(&Value) -> bool) -> usize {
    messages
        .iter()
        .position(matches)
        .unwrap_or_else(|| panic!("message not found: {messages:#?}"))
}

fn rpc_messages(rpc: &mut RpcProcess) -> Vec<Value> {
    rpc.send(json!({"id": "messages", "type": "get_messages"}));
    rpc.response("messages")["data"]["messages"]
        .as_array()
        .expect("RPC messages")
        .clone()
}

/// The only tool result for `tool_call_id`.
fn tool_result(messages: &[Value], tool_call_id: &str) -> Value {
    let results = messages
        .iter()
        .filter(|message| message["role"] == "toolResult" && message["toolCallId"] == tool_call_id)
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 1, "{tool_call_id}: {messages:#?}");
    results[0].clone()
}

fn wait_for_path(path: &Path) {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} was not created", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn prepare_auto_approved_provider(fixture: &Fixture, port: u16) {
    write_models_with_api_key(fixture, port);
    write_isolated_tool_settings(fixture);
}

/// One assistant turn that calls every `(id, tool, arguments)` in a single parallel batch.
pub(super) fn tool_batch_sse(calls: &[(&str, &str, Value)]) -> String {
    let tool_calls = calls
        .iter()
        .enumerate()
        .map(|(index, (id, name, arguments))| {
            json!({"index": index, "id": id, "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()}})
        })
        .collect::<Vec<_>>();
    completion_sse(json!({"tool_calls": tool_calls}), "tool_calls")
}

/// Answers the first request with `first` and every later one with a reply that ends the turn,
/// and captures every request body.
pub(super) fn spawn_scripted_provider(first: String) -> (u16, Receiver<Vec<u8>>) {
    spawn_provider_with_replies(vec![first])
}

/// Like `spawn_scripted_provider`, with one reply of `replies` for each of the first requests.
pub(super) fn spawn_provider_with_replies(replies: Vec<String>) -> (u16, Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let body = replies.next().unwrap_or_else(|| SSE_BODY.to_owned());
            serve_sse(stream, Some(sender.clone()), &body);
        }
    });
    (port, requests)
}

/// A `systemctl --user show-environment` stub for the restart handoff: it releases the bash call,
/// waits until the job of `rs_a` is completed in the control DB, then reports an empty
/// environment. `finished` records that the job completed before the handoff went on.
fn write_job_waiting_systemctl(fixture: &Fixture, release: &Path, finished: &Path) -> PathBuf {
    let private_bin = fixture.work.join("private-bin");
    std::fs::create_dir_all(&private_bin).expect("private bin");
    let control_db = fixture.state_dir.join("control.sqlite");
    let script = format!(
        r#"#!/usr/bin/python3
import pathlib, sqlite3, sys, time
if sys.argv[1:] != ["--user", "show-environment"]:
    sys.exit(1)
pathlib.Path({release:?}).touch()
query = ("SELECT 1 FROM multi_agent_agents WHERE json_extract(data, '$.lifecycle') = 'completed' "
         "AND json_extract(data, '$.result.toolCallId') = 'rs_a'")
deadline = time.monotonic() + 4
while time.monotonic() < deadline:
    try:
        if sqlite3.connect({control_db:?}).execute(query).fetchone():
            pathlib.Path({finished:?}).touch()
            break
    except sqlite3.Error:
        pass
    time.sleep(0.02)
"#
    );
    crate::shared_executable_script::write_executable_script(&private_bin.join("systemctl"), &script);
    private_bin
}

fn path_with(directory: &Path) -> std::ffi::OsString {
    let mut search_path = vec![directory.to_path_buf()];
    search_path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(search_path).expect("fixture PATH")
}
