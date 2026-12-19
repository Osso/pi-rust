use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, stringify_lossless};
use tokio::process::Command;
use tokio::sync::oneshot;

use crate::cli::server_command::{Attachment, AttachmentMode, Client, SharedWorker};

use super::process::spawn_worker_command;
use super::rpc_command;

#[cfg(target_os = "linux")]
mod worker_hub;
#[cfg(target_os = "linux")]
mod worker_requests;

fn rpc_frame(kind: &str) -> JsObject {
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String(kind.into()));
    if kind == "get_state" {
        frame.insert("probe".into(), JsValue::String("round-trip".into()));
    }
    frame
}

async fn fixture_worker(mode: &str) -> SharedWorker {
    let executable = std::env::current_exe().expect("test executable path");
    let cwd = std::env::current_dir().expect("test current directory");
    let mut command = Command::new(executable);
    command
        .args([
            "--exact",
            "cli::server_worker::tests::worker_process_fixture",
            "--nocapture",
        ])
        .env("PI_SERVER_WORKER_FIXTURE", mode)
        .current_dir(&cwd);
    spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
        .expect("fixture worker starts")
}

#[tokio::test]
async fn a_failed_spawn_answers_the_first_command_with_the_node_spawn_error() {
    let cwd = std::env::current_dir().expect("test current directory");
    let mut command = Command::new("/pi-missing-worker");
    command.current_dir(&cwd);
    let worker = spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
        .expect("a failed spawn still yields a worker");
    let response = rpc_command(&worker, rpc_frame("get_state"))
        .await
        .expect("exit response");
    assert_eq!(response.get("success"), Some(&JsValue::Bool(false)));
    assert_eq!(
        response.get("error"),
        Some(&JsValue::String("spawn /pi-missing-worker ENOENT".into()))
    );
    assert_eq!(
        rpc_command(&worker, rpc_frame("get_state")).await,
        Err(JsString::from("RPC worker stdin is closed"))
    );
}

async fn attach_event_client(worker: &SharedWorker) -> oneshot::Receiver<JsValue> {
    let (sender, receiver) = oneshot::channel();
    let sender = Mutex::new(Some(sender));
    attach_fixture_client(
        worker,
        Arc::new(move |frame| {
            if let Some(sender) = sender.lock().expect("event sender lock").take() {
                let _ = sender.send(frame);
            }
        }),
    );
    receiver
}

fn attach_fixture_client(worker: &SharedWorker, send: crate::cli::server_command::ClientSend) {
    let mut attachments = IndexMap::new();
    attachments.insert(
        JsString::from("fixture-session"),
        Attachment {
            mode: AttachmentMode::Observe,
            runtime_instance_id: JsString::from("fixture-runtime"),
            buffering: false,
            events: Vec::new(),
        },
    );
    worker
        .lock()
        .expect("worker state lock")
        .clients
        .push(Arc::new(Mutex::new(Client {
            send,
            attachments: Mutex::new(attachments),
            subscriptions: Mutex::new(IndexSet::new()),
            hub_client: None,
            via_hub_link: false,
            peer: crate::cli::server_command::ClientPeer::User,
            peer_details: Default::default(),
        })));
}

/// A worker without a process whose stdout is the returned writer, with one attached client.
fn streaming_worker() -> (tokio::io::DuplexStream, tokio::sync::mpsc::UnboundedReceiver<JsValue>) {
    let worker =
        super::process::build_worker_state("/work".into(), None, "fixture-runtime".into(), None, None, "".into());
    worker.lock().unwrap().session_id = "fixture-session".into();
    let (sender, frames) = tokio::sync::mpsc::unbounded_channel();
    attach_fixture_client(
        &worker,
        Arc::new(move |frame| {
            let _ = sender.send(frame);
        }),
    );
    let (stdout, reader) = tokio::io::duplex(64 * 1024);
    super::process::spawn_stdout_reader(reader, worker);
    (stdout, frames)
}

#[tokio::test]
async fn non_project_worker_request_is_ignored_and_never_reaches_clients() {
    let (mut stdout, mut frames) = streaming_worker();
    let request = pi_js_compat::js_json!({"type":"worker_request","id":"private","method":"mailbox_list","payload":{}});
    write_worker_event(&mut stdout, &request).await;
    let visible = pi_js_compat::js_json!({"type":"agent_start"});
    write_worker_event(&mut stdout, &visible).await;
    assert_eq!(receive_event(&mut frames).await, visible);
}

fn streamed_text(text: &str) -> JsValue {
    pi_js_compat::js_json!({"role": "assistant", "content": [{"type": "text", "text": text}]})
}

/// The RPC wire shape: the cumulative message twice, as `message` and `partial`.
fn text_delta_update(text: &str, delta: &str) -> JsValue {
    let message = streamed_text(text);
    pi_js_compat::js_json!({
        "type": "message_update",
        "message": message.clone(),
        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": delta, "partial": message}
    })
}

async fn write_worker_event(stdout: &mut tokio::io::DuplexStream, event: &JsValue) {
    use tokio::io::AsyncWriteExt;
    let line = format!("{}\n", stringify_lossless(event));
    stdout
        .write_all(line.as_bytes())
        .await
        .expect("worker stdout accepts the line");
}

async fn receive_event(frames: &mut tokio::sync::mpsc::UnboundedReceiver<JsValue>) -> JsValue {
    let frame = frames.recv().await.expect("forwarded frame");
    frame.get("event").cloned().expect("session_event carries the event")
}

fn event_type(event: &JsValue) -> JsString {
    event
        .get("type")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default()
}

fn assert_partial_absent(update: &JsValue) {
    let assistant_event = update.get("assistantMessageEvent").expect("assistant event");
    assert_eq!(assistant_event.get("type"), Some(&JsValue::String("text_delta".into())));
    assert!(assistant_event.get("delta").is_some(), "delta is kept");
    assert!(assistant_event.get("partial").is_none(), "partial is removed");
}

/// Incident 2026-12-10: a ~6,000-delta reply overflowed the 64 MiB hub-link output queue.
#[tokio::test(start_paused = true)]
async fn a_long_streamed_reply_reaches_server_clients_as_bounded_updates_ending_in_the_final_message() {
    const DELTA_COUNT: usize = 6_000;
    let (mut stdout, mut frames) = streaming_worker();
    let started = tokio::time::Instant::now();
    let mut text = String::new();
    for delta in std::iter::repeat_n("word ", DELTA_COUNT) {
        text.push_str(delta);
        write_worker_event(&mut stdout, &text_delta_update(&text, delta)).await;
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    let message_end = pi_js_compat::js_json!({"type": "message_end", "message": streamed_text(&text)});
    write_worker_event(&mut stdout, &message_end).await;
    let elapsed_intervals = (started.elapsed().as_millis() / 100) as usize;
    let mut updates = Vec::new();
    let mut forwarded_bytes = 0;
    let last = loop {
        let event = receive_event(&mut frames).await;
        forwarded_bytes += stringify_lossless(&event).len();
        if event_type(&event) != "message_update" {
            break event;
        }
        assert_partial_absent(&event);
        updates.push(event);
    };
    assert_eq!(last, message_end, "message_end follows the updates");
    assert!(
        (elapsed_intervals / 2..=elapsed_intervals + 2).contains(&updates.len()),
        "{} updates in {elapsed_intervals} intervals",
        updates.len()
    );
    let final_update = updates.last().expect("at least one update");
    assert_eq!(final_update.get("message"), Some(&streamed_text(&text)));
    assert!(forwarded_bytes < 4 * 1024 * 1024, "{forwarded_bytes} bytes forwarded");
}

#[tokio::test(start_paused = true)]
async fn a_held_message_update_is_sent_before_the_next_event_and_when_its_interval_ends() {
    let (mut stdout, mut frames) = streaming_worker();
    write_worker_event(&mut stdout, &text_delta_update("a", "a")).await;
    assert_eq!(
        receive_event(&mut frames).await.get("message"),
        Some(&streamed_text("a"))
    );
    write_worker_event(&mut stdout, &text_delta_update("ab", "b")).await;
    write_worker_event(&mut stdout, &text_delta_update("abc", "c")).await;
    let tool_start = pi_js_compat::js_json!({"type": "tool_execution_start", "toolCallId": "call-1"});
    write_worker_event(&mut stdout, &tool_start).await;
    let held = receive_event(&mut frames).await;
    assert_eq!(held.get("message"), Some(&streamed_text("abc")), "latest held update");
    assert_partial_absent(&held);
    assert_eq!(receive_event(&mut frames).await, tool_start);

    write_worker_event(&mut stdout, &text_delta_update("abcd", "d")).await;
    tokio::time::sleep(Duration::from_millis(99)).await;
    assert!(frames.try_recv().is_err(), "the update waits for its interval to end");
    let trailing = tokio::time::timeout(Duration::from_millis(2), receive_event(&mut frames)).await;
    let trailing = trailing.expect("the held update is sent when its interval ends");
    assert_eq!(trailing.get("message"), Some(&streamed_text("abcd")));
}

#[cfg(target_os = "linux")]
fn peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    peak.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn holding_a_large_tool_update_bounds_peak_memory() {
    // VmHWM is process-wide. Keep other tests out of this measurement.
    const PROBE: &str = "PI_HELD_UPDATE_PEAK";
    if std::env::var_os(PROBE).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(
            child.status.success() && stderr.contains("held update peak:"),
            "{stderr}"
        );
        eprint!("{stderr}");
        return;
    }
    const COUNT: usize = 131_072;
    let values = "0,".repeat(COUNT - 1) + "7";
    let message = format!(
        r#"{{"role":"assistant","content":[{{"type":"toolCall","id":"call","name":"plot","arguments":{{"values":[{values}]}}}}]}}"#
    );
    let line = format!(
        r#"{{"type":"message_update","message":{message},"assistantMessageEvent":{{"type":"toolcall_delta","contentIndex":0,"delta":"7","partial":{message}}}}}"#
    );
    let worker = super::test_worker();
    worker.lock().unwrap().session_id = "fixture-session".into();
    let (send, mut frames) = tokio::sync::mpsc::unbounded_channel();
    attach_fixture_client(&worker, Arc::new(move |frame| send.send(frame).unwrap()));
    let mut worker = worker.lock().unwrap();
    super::parse_worker_line(&mut worker, &stringify_lossless(&text_delta_update("start", "start")));
    frames.try_recv().unwrap();
    let before = peak_kib();
    super::parse_worker_line(&mut worker, &line);
    let growth = peak_kib().saturating_sub(before);
    eprintln!("held update peak: +{growth} KiB");
    assert!(frames.try_recv().is_err());
    super::parse_worker_line(&mut worker, r#"{"type":"message_end"}"#);
    let delivered = peak_kib().saturating_sub(before);
    eprintln!("through delivery: +{delivered} KiB");
    let packet = frames.try_recv().unwrap();
    let update = &packet["event"];
    let delta = &update["assistantMessageEvent"];
    assert!(delta.get("partial").is_none());
    assert_eq!(delta["delta"].as_string().unwrap(), "7");
    let args = &update["message"]["content"].as_array().unwrap()[0]["arguments"];
    let numbers = args["values"].as_array().unwrap();
    assert_eq!(numbers.len(), COUNT);
    assert_eq!(numbers[COUNT - 1], JsValue::Number(7.0));
    assert!(growth < 32 * 1024, "held update exceeded 32 MiB");
    assert!(delivered < 32 * 1024, "delivery exceeded 32 MiB");
}

/// A relocation moves the transcript; capability checks (browser use, computer use, local
/// network) read `session_path`, so it must follow the move and stay off the client wire.
#[test]
fn session_rebound_moves_the_worker_session_path() {
    let worker = super::test_worker();
    let (send, mut frames) = tokio::sync::mpsc::unbounded_channel();
    {
        let mut row = worker.lock().unwrap();
        row.session_id = "s1".into();
        row.session_path = Some("/old/s1.jsonl".into());
    }
    attach_fixture_client(&worker, Arc::new(move |frame| send.send(frame).unwrap()));
    let mut row = worker.lock().unwrap();
    super::parse_worker_line(
        &mut row,
        r#"{"type":"session_rebound","sessionId":"other","sessionFile":"/x/other.jsonl"}"#,
    );
    assert_eq!(row.session_path, Some("/old/s1.jsonl".into()), "another session's move");
    super::parse_worker_line(
        &mut row,
        r#"{"type":"session_rebound","sessionId":"s1","sessionFile":"/new/s1.jsonl"}"#,
    );
    assert_eq!(row.session_path, Some("/new/s1.jsonl".into()));
    assert!(frames.try_recv().is_err(), "the frame is not forwarded to clients");
}

#[tokio::test(start_paused = true)]
async fn startup_get_state_waits_past_the_normal_deadline_for_a_real_worker() {
    let worker = fixture_worker("deferred-start").await;
    worker.lock().unwrap().session_id = "fixture-session".into();
    let event_receiver = attach_event_client(&worker).await;
    let pending_worker = Arc::clone(&worker);
    let pending =
        tokio::spawn(async move { super::rpc_command_until_exit(&pending_worker, rpc_frame("get_state")).await });
    let _received = event_receiver.await.unwrap();
    tokio::time::advance(Duration::from_secs(32)).await;
    tokio::task::yield_now().await;
    assert!(!pending.is_finished());
    super::write_worker_line(&worker, JsValue::Object(rpc_frame("release-start")))
        .await
        .unwrap();
    let response = pending.await.unwrap().unwrap();
    assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    assert_eq!(
        response.get("id").and_then(JsValue::as_string),
        Some(&"server-1".into())
    );
    let child = worker.lock().unwrap().child.clone().unwrap();
    assert!(child.kill().await);
}

#[tokio::test]
async fn a_worker_that_closed_its_stdin_reports_it_as_closed() {
    let cwd = std::env::current_dir().expect("test current directory");
    let mut command = Command::new("sh");
    command.args(["-c", "exec 0<&-; sleep 30"]).current_dir(&cwd);
    let worker = spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
        .expect("worker starts");
    let frame = JsValue::Object(rpc_frame("get_state"));
    let error = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            // The first writes can land in the pipe before the shell closes its end.
            if let Err(error) = super::write_worker_line(&worker, frame.clone()).await {
                return error;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("write fails once the worker closed stdin");
    assert_eq!(error, JsString::from("RPC worker stdin is closed"));
    let child = worker
        .lock()
        .expect("worker state lock")
        .child
        .clone()
        .expect("worker process handle");
    assert!(child.kill().await, "fixture process stops");
}

#[tokio::test]
async fn a_silently_exiting_worker_fails_the_pending_command_with_its_own_name() {
    let cwd = std::env::current_dir().expect("test current directory");
    let mut command = Command::new("sh");
    command.args(["-c", "read -r line; exit 0"]).current_dir(&cwd);
    let worker = spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
        .expect("worker starts");
    let response = rpc_command(&worker, rpc_frame("get_commands"))
        .await
        .expect("exit response");
    assert_eq!(
        response,
        JsValue::object([
            ("type", JsValue::String("response".into())),
            ("command", JsValue::String("get_commands".into())),
            ("success", JsValue::Bool(false)),
            ("error", JsValue::String("RPC worker exited".into())),
        ])
    );
    assert!(worker.lock().expect("worker state lock").pending.is_empty());
}

#[tokio::test(start_paused = true)]
async fn bounded_rpc_times_out_and_removes_its_pending_entry() {
    let worker = fixture_worker("silent").await;
    worker.lock().expect("worker state lock").session_id = JsString::from("fixture-session");
    let event_receiver = attach_event_client(&worker).await;
    let pending_worker = Arc::clone(&worker);
    let pending = tokio::spawn(async move { rpc_command(&pending_worker, rpc_frame("get_state")).await });
    let _event = event_receiver.await.expect("worker received bounded command");
    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::task::yield_now().await;
    let error = pending
        .await
        .expect("RPC task completes")
        .expect_err("unanswered bounded command times out");
    assert_eq!(error, JsString::from("RPC worker did not answer within 30 seconds"));
    assert!(worker.lock().expect("worker state lock").pending.is_empty());
    let child = worker
        .lock()
        .expect("worker state lock")
        .child
        .clone()
        .expect("worker process handle");
    assert!(child.kill().await, "fixture process stops");
}

/// Summaries are model-written and remote tool calls run as long as their tool; both often
/// take longer than 30 s. 2026-12-06: Desktop's /compact and host="aso" tool calls reported
/// a timeout while the worker went on to finish them.
#[tokio::test(start_paused = true)]
async fn long_running_commands_wait_past_normal_rpc_deadline() {
    for kind in ["compact", "materialize_compaction_summary", "call_tool"] {
        let worker = fixture_worker("silent").await;
        worker.lock().unwrap().session_id = "fixture-session".into();
        let event_receiver = attach_event_client(&worker).await;
        let pending_worker = Arc::clone(&worker);
        let pending = tokio::spawn(async move { rpc_command(&pending_worker, rpc_frame(kind)).await });
        event_receiver.await.unwrap();
        tokio::time::advance(Duration::from_secs(32)).await;
        tokio::task::yield_now().await;
        let still_waiting = !pending.is_finished();
        let child = worker.lock().unwrap().child.clone().unwrap();
        assert!(child.kill().await);
        let response = pending.await.expect("RPC task completes").expect("exit response");
        assert!(still_waiting, "{kind} timed out before its worker answered");
        // A worker that dies still fails the waiting command.
        assert_eq!(response.get("success"), Some(&JsValue::Bool(false)), "{kind}");
        assert_eq!(response.get("command"), Some(&JsValue::String(kind.into())), "{kind}");
    }
}

#[test]
fn worker_process_fixture() {
    let Some(mode) = std::env::var_os("PI_SERVER_WORKER_FIXTURE") else {
        return;
    };
    let stdin = std::io::stdin();
    let mut startup_request = None;
    for line in stdin.lock().lines() {
        let line = line.expect("read worker frame");
        let frame = pi_js_compat::js_json::parse_lossless(line).expect("request frame is valid JSON");
        let kind = frame
            .get("type")
            .and_then(JsValue::as_string)
            .map(JsString::to_utf8_lossy)
            .unwrap_or_default();
        let id = frame.get("id").cloned().unwrap_or(JsValue::Null);
        if mode == "deferred-start" && kind == "get_state" {
            startup_request = Some(id.clone());
        }
        let response = if mode == "deferred-start" && kind == "release-start" {
            JsValue::object([
                ("type", JsValue::String("response".into())),
                ("id", startup_request.take().unwrap()),
                ("command", JsValue::String("get_state".into())),
                ("success", JsValue::Bool(true)),
            ])
        } else if mode == "interactive" && kind == "get_state" {
            JsValue::object([
                ("type", JsValue::String("response".into())),
                ("id", id),
                ("command", JsValue::String(kind.into())),
                ("success", JsValue::Bool(true)),
                ("data", frame),
            ])
        } else {
            JsValue::object([("type", JsValue::String("fixture_waiting".into())), ("id", id)])
        };
        writeln!(std::io::stdout(), "{}", stringify_lossless(&response)).expect("write worker frame");
        std::io::stdout().flush().expect("flush worker frame");
    }
}
