//! A restored child must wait for the original foreground evaluation, not start a second one.

use super::*;
use serde_json::json;

const CHILD_PROMPT: &str = "durable-child-alpha";
const STEERING: &str = "check-alpha-result";

fn has_user_text(messages: &Value, text: &str) -> bool {
    messages
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "user" && message["content"].to_string().contains(text))
}

fn read_model_request(mut stream: TcpStream) -> Option<(TcpStream, Value)> {
    let body = read_provider_request(&mut stream)?;
    let request = serde_json::from_slice(&body).expect("model request");
    Some((stream, request))
}

/// Only the first child request starts an evaluation. The detach test holds the next reply
/// until job completion because a child ending its turn cancels unfinished background work.
/// World of Osso, 2026-12-28: a verifier reported that it would check its compilation later, and its end
/// cancelled the compilation.
#[test]
fn a_child_that_ends_its_turn_with_a_running_job_is_told_once() {
    let fixture = fixture();
    let (mut rpc, child, requests) = reopen_after(&fixture, vec![], None, crash, None);
    wait_for_observer(&mut rpc, &child);
    rpc.send(json!({"id":"detach","type":"detach_agent_tool","agentId":child["id"],"toolCallId":"jobprobe"}));
    assert_eq!(rpc.response("detach")["success"], true);
    requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("request after the detach");

    let messages = requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("request after the first end");
    assert!(has_user_text(&messages, "still runs"), "{messages}");
    rpc.wait_for_frame("child end", |frame| {
        frame.to_string().contains(r#""lifecycle":"completed""#)
    });
    assert!(
        requests.recv_timeout(Duration::from_secs(1)).is_err(),
        "the second end is final"
    );
}

/// World of Osso, 2026-12-28T08:48:39Z: a pi-server restart cancelled the compilation of a sub-agent that
/// waited for it.
#[test]
fn an_orderly_shutdown_keeps_the_background_job_of_a_waiting_child_running() {
    let fixture = fixture();
    let wait = restart_batches::tool_batch_sse(&[("jobwait", "wait_agent", json!({}))]);
    let (_rpc, _child, requests) = reopen_after(&fixture, vec![wait], None, detach_then_shut_down, None);
    let deadline = std::time::Instant::now() + RPC_RESPONSE_TIMEOUT;
    // Only a job that still runs and is not cancelled gives this reminder.
    while !has_user_text(
        &requests
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("the child continues and still owns its job"),
        "still runs",
    ) {}
}

/// Live check of 2026-12-28T09:03:34Z: the main session's wait took the result of the child's job, and the
/// child was recorded as completed with its first report while it still worked.
#[test]
fn a_reminded_child_gets_its_job_result_and_reports_again() {
    let fixture = fixture();
    let wait = restart_batches::tool_batch_sse(&[("jobwait", "wait_agent", json!({}))]);
    let text = |text: &str| support_1::completion_sse(json!({"role":"assistant","content":text}), "stop");
    let replies = vec![text("first report"), text("steer report"), wait, text("final report")];
    let (mut rpc, child, requests) = reopen_after(&fixture, replies, None, crash, None);
    wait_for_observer(&mut rpc, &child);
    rpc.send(json!({"id":"steer","type":"call_tool","toolName":"steer_agent",
        "params":{"agentId":child["id"],"message":"steer probe"}}));
    assert_eq!(rpc.response("steer")["success"], true);
    rpc.send(json!({"id":"detach","type":"detach_agent_tool","agentId":child["id"],"toolCallId":"jobprobe"}));
    assert_eq!(rpc.response("detach")["success"], true);
    let next = |event: &str| requests.recv_timeout(RPC_RESPONSE_TIMEOUT).expect(event);
    next("request after the detach");
    assert!(has_user_text(&next("steer"), "steer probe"));
    assert!(has_user_text(&next("reminder"), "still runs"));
    rpc.send(json!({"id":"steerwake","type":"call_tool","toolName":"wait_agent","params":{}}));
    assert!(rpc.response("steerwake").to_string().contains("after steering"));
    rpc.send(json!({"id":"mainwait","type":"call_tool","toolName":"wait_agent","params":{}}));
    std::thread::sleep(Duration::from_secs(1));
    std::fs::write(fixture.work.join("release"), "").unwrap();

    let messages = next("request after the job end");
    assert!(has_user_text(&messages, "finished (completed)"), "{messages}");
    let reported = rpc.response("mainwait").to_string();
    assert!(reported.contains("final report"), "{reported}");
    assert!(!reported.contains("Pyrun evaluation"), "{reported}");
}

fn detach_then_shut_down(rpc: &mut RpcProcess) {
    rpc.send(json!({"id":"agents","type":"get_agents"}));
    let child = rpc.response("agents")["data"]["agents"][0]["id"].clone();
    rpc.send(json!({"id":"detach","type":"detach_agent_tool","agentId":child,"toolCallId":"jobprobe"}));
    assert_eq!(rpc.response("detach")["success"], true);
    // The model answers the detach with `wait_agent`.
    std::thread::sleep(Duration::from_secs(1));
    shut_down(rpc);
}

fn child_provider(first_call: String, replies: Vec<String>, finish: Option<Receiver<()>>) -> (u16, Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, requests) = channel();
    let mut first = Some(first_call);
    let mut replies = replies.into_iter();
    std::thread::spawn(move || {
        for (mut stream, request) in listener.incoming().flatten().filter_map(read_model_request) {
            let messages = &request["messages"];
            if !has_user_text(messages, CHILD_PROMPT) {
                write_sse(&mut stream, SSE_BODY);
                continue;
            }
            if let Some(call) = first.take() {
                write_sse(&mut stream, &call);
                continue;
            }
            sender.send(messages.clone()).unwrap();
            if let Some(call) = replies.next() {
                write_sse(&mut stream, &call);
                continue;
            }
            if let Some(finish) = &finish {
                finish.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("job completion");
            }
            write_sse(&mut stream, SSE_BODY);
            if finish.is_some() || has_user_text(messages, STEERING) {
                break;
            }
        }
    });
    (port, requests)
}

/// Stops the worker as a daemon restart does: its stdin closes and it shuts down by itself.
pub(super) fn shut_down(rpc: &mut RpcProcess) {
    drop(rpc.child.stdin.take());
    rpc.child.wait().expect("wait for RPC shutdown");
}

fn crash(rpc: &mut RpcProcess) {
    rpc.terminate_and_read_stderr();
}

fn interrupt_child(fixture: &Fixture, started: &Path, stop: fn(&mut RpcProcess)) -> String {
    let mut parent = spawn_counting_pyrun_rpc(fixture, &["--model", "demo/demo-model"]);
    parent.send(json!({"id":"prompt","type":"prompt","message":"persist parent"}));
    assert_eq!(parent.response("prompt")["success"], true);
    parent.wait_for_frame("parent turn", |frame| frame["type"] == "agent_settled");
    parent.send(json!({"id":"state","type":"get_state"}));
    let session = parent.response("state")["data"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    parent.send(json!({"id":"spawn","type":"call_tool","toolName":"spawn_agent",
        "params":{"agentType":"probe","context":"fresh","prompt":CHILD_PROMPT}}));
    let spawn = parent.response("spawn");
    assert_eq!(
        spawn["data"]["result"]["details"]["agent"]["lifecycle"], "running",
        "{spawn}"
    );
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    while !started.exists() {
        assert!(Instant::now() < deadline, "child evaluation did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    stop(&mut parent);
    session
}

fn wait_for_observer(reopened: &mut RpcProcess, child: &Value) {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    loop {
        reopened.send(json!({"id":"child","type":"get_agent_messages","agentId":child["id"]}));
        let response = reopened.response("child");
        assert_eq!(response["success"], true, "{response}");
        if response["data"]["detachableToolCallIds"] == json!(["jobprobe"]) {
            return;
        }
        assert!(Instant::now() < deadline, "no live observer for jobprobe");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn rpc_reopen_settles_bridge_request_claimed_by_a_dead_observer() {
    let fixture = fixture();
    let port = spawn_sse_server(pyrun_tool_call_sse("bridge-call", "question"));
    part_4::write_models_with_api_key(&fixture, port);
    write_isolated_tool_settings(&fixture);
    crate::shared_executable_script::write_executable_script(
        &fixture.work.join("counting-pyrun"),
        r#"#!/usr/bin/python3
import json, os, pathlib, select, sys
request = json.loads(sys.stdin.readline())
with open('launch-count','a') as count:
    print(os.getpid(), file=count)
params = {'name':'ask_questions', 'params':{'blocking':True,'questions':[{'question':'Private bridge probe?'}]}}
print(json.dumps({'type':'pi_request','id':1,'method':'tools.call','params':params}), flush=True)
reply = sys.stdin.readline() if select.select([sys.stdin], [], [], 6)[0] else 'no reply'
pathlib.Path('bridge-reply').write_text(reply)
print(json.dumps({'type':'completed','executed':request['code'],'value':reply}), flush=True)
"#,
    );
    let mut parent = spawn_counting_pyrun_rpc(&fixture, &["--model", "demo/demo-model"]);
    parent.send(json!({"id":"start","type":"prompt","message":"exercise the bridge"}));
    assert_eq!(parent.response("start")["success"], true);
    let dialog = parent.wait_for_frame("bridge dialog", |frame| {
        frame["method"] == "questions" || frame["type"] == "tool_execution_end"
    });
    assert_eq!(dialog["method"], "questions", "{dialog}");
    parent.send(json!({"id":"state","type":"get_state"}));
    let state = parent.response("state");
    let session = state["data"]["sessionId"].as_str().unwrap();
    parent.terminate_and_read_stderr();
    let reopened = spawn_counting_pyrun_rpc(&fixture, &["--session", session, "--model", "demo/demo-model"]);
    let frame = reopened.wait_for_frame("restored bridge result", |frame| {
        frame["method"] == "questions" || frame["type"] == "tool_execution_end"
    });
    assert_eq!(frame["type"], "tool_execution_end", "repeated the request: {frame}");
    let launches = std::fs::read_to_string(fixture.work.join("launch-count")).unwrap();
    assert_eq!(launches.lines().count(), 1);
    let reply = std::fs::read_to_string(fixture.work.join("bridge-reply")).unwrap();
    let response: Value = serde_json::from_str(&reply).expect("original bridge caller received no reply");
    assert_eq!(
        response,
        json!({"error":"Pi bridge worker exited before replying; outcome unknown. The operation may have taken effect.","id":1})
    );
}

fn reopen_child(
    fixture: &Fixture,
    finish: Option<Receiver<()>>,
    host: Option<&str>,
) -> (RpcProcess, Value, Receiver<Value>) {
    let (mut reopened, child, requests) = reopen_after(fixture, vec![], finish, crash, host);
    wait_for_observer(&mut reopened, &child);
    (reopened, child["id"].clone(), requests)
}

fn reopen_after(
    fixture: &Fixture,
    replies: Vec<String>,
    finish: Option<Receiver<()>>,
    stop: fn(&mut RpcProcess),
    host: Option<&str>,
) -> (RpcProcess, Value, Receiver<Value>) {
    let release = fixture.work.join("release");
    let started = fixture.work.join("release.started");
    let mut arguments = json!({"code": format!("wait:{}", release.display())});
    if let Some(host) = host {
        arguments["host"] = json!(host);
    }
    let first_call = pyrun_params_call_sse("jobprobe", &arguments);
    let (port, requests) = child_provider(first_call, replies, finish);
    write_child_fixture(fixture, port);
    let session = interrupt_child(fixture, &started, stop);
    let mut reopened = spawn_counting_pyrun_rpc(fixture, &["--session", &session, "--model", "demo/demo-model"]);
    reopened.send(json!({"id":"agents","type":"get_agents"}));
    let agents = reopened.response("agents");
    assert_eq!(agents["data"]["agents"][0]["agentType"], "probe", "{agents}");
    let child = agents["data"]["agents"][0].clone();
    (reopened, child, requests)
}

fn write_child_fixture(fixture: &Fixture, port: u16) {
    part_4::write_models_with_api_key(fixture, port);
    crate::shared_executable_script::write_executable_script(
        &fixture.work.join("counting-pyrun"),
        COUNTING_PYRUN_RUNNER,
    );
    let settings = json!({
        "agents":{"probe":{"model":"demo/demo-model", "tools":["pyrun_eval", "end_turn"]}},
        "approvalPreset":"auto-approve", "approvalPolicy":"auto-approve",
        "disabledExtensions":["claude-memory-enrich", "claude-memory-session-end"]
    });
    std::fs::write(fixture.agent_dir.join("settings.json"), settings.to_string()).unwrap();
}

#[test]
fn an_orderly_shutdown_keeps_the_evaluation_of_a_child_running() {
    let fixture = fixture();
    let (mut rpc, child, requests) = reopen_after(&fixture, vec![], None, shut_down, None);
    wait_for_observer(&mut rpc, &child);
    std::fs::write(fixture.work.join("release"), "").unwrap();
    let messages = requests.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("child continuation");
    let results: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool" && message["tool_call_id"] == "jobprobe")
        .map(|message| message["content"].to_string())
        .collect();
    assert_eq!(results.len(), 1, "{messages}");
    assert!(results[0].contains("calls=1"), "{results:?}");
    let starts = std::fs::read_to_string(fixture.work.join("release.started")).unwrap();
    assert_eq!(starts.lines().count(), 1, "evaluation ran twice");
}

#[test]
fn rpc_detaches_the_original_child_evaluation_after_reopen() {
    let fixture = fixture();
    let (finish, hold) = channel();
    let (mut rpc, child_id, requests) = reopen_child(&fixture, Some(hold), None);
    let detach = |call: &str| json!({"id":"detach","type":"detach_agent_tool","agentId":child_id,"toolCallId":call});
    rpc.send(detach("other"));
    assert_eq!(rpc.response("detach")["error"], "No active detachable tool call: other");
    rpc.send(detach("jobprobe"));
    let detached = rpc.response("detach");
    assert_eq!(detached["success"], true, "{detached}");
    assert!(detached.get("data").is_none());
    let messages = requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("child continues before runner release");
    rpc.send(json!({"id":"jobs","type":"get_agents"}));
    let jobs = rpc.response("jobs");
    let job = jobs["data"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["worker"]["toolCallId"] == "jobprobe")
        .expect("background job");
    assert_eq!(job["parentId"], child_id);
    assert_eq!(job["lifecycle"], "running");
    assert_eq!(job["detached"], true);
    let job_id = job["id"].as_str().unwrap();
    let expected = format!("Pyrun evaluation moved to background as job {job_id}.");
    assert!(messages.as_array().unwrap().iter().any(|message| {
        message["role"] == "tool"
            && message["tool_call_id"] == "jobprobe"
            && message["content"].to_string().contains(&expected)
    }));
    std::fs::write(fixture.work.join("release"), "").unwrap();
    let terminal = rpc.wait_for_frame("original child job settles", |frame| {
        let agent = &frame["agent"];
        frame["type"] == "agent_updated"
            && agent["id"] == job_id
            && matches!(agent["lifecycle"].as_str(), Some("completed" | "failed" | "aborted"))
    });
    assert_eq!(terminal["agent"]["lifecycle"], "completed", "{terminal}");
    finish.send(()).unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.work.join("release.started"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn rpc_reopen_recovers_a_child_foreground_pyrun_result_once() {
    assert_foreground_result_once(None);
}

#[test]
fn rpc_reopen_recovers_a_child_foreground_pyrun_result_once_with_explicit_local_host() {
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    assert_foreground_result_once(Some(&host));
}

fn assert_foreground_result_once(host: Option<&str>) {
    let fixture = fixture();
    let release = fixture.work.join("release");
    let started = fixture.work.join("release.started");
    let (mut reopened, child_id, requests) = reopen_child(&fixture, None, host);
    reopened.send(json!({"id":"steer","type":"steer_agent","agentId":child_id,"message":STEERING}));
    let steer = reopened.response("steer");
    assert_eq!(steer["success"], true, "{steer}");
    // Wake the child mailbox without waiting for its 30-second poll.
    assert!(
        Command::new("kill")
            .arg("-USR2")
            .arg(reopened.child.id().to_string())
            .status()
            .unwrap()
            .success()
    );
    let premature = requests.recv_timeout(Duration::from_secs(1));
    std::fs::write(release, "").unwrap();
    assert!(
        matches!(premature, Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
        "steering started a model call before the foreground result"
    );
    let messages = requests.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("child continuation");
    if !has_user_text(&messages, STEERING) {
        let steered = requests.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("steered child turn");
        assert!(has_user_text(&steered, STEERING), "steering was lost");
    }
    let output: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool" && m["tool_call_id"] == "jobprobe")
        .map(|m| m["content"].to_string())
        .collect();
    assert_eq!(output.len(), 1);
    assert!(
        output[0].contains("calls=1"),
        "missing original foreground result: {output:?}"
    );
    assert_eq!(
        std::fs::read_to_string(started).unwrap().lines().count(),
        1,
        "evaluation ran twice"
    );
}

/// World of Osso, 2026-12-28: lanes polled their build logs, because `wait_agent` was not available to a
/// sub-agent and the end of its turn cancels its jobs.
#[test]
fn a_child_waits_for_its_own_background_job_within_its_turn() {
    let fixture = fixture();
    let wait = restart_batches::tool_batch_sse(&[("jobwait", "wait_agent", json!({}))]);
    let (mut rpc, child, requests) = reopen_after(&fixture, vec![wait], None, crash, None);
    wait_for_observer(&mut rpc, &child);
    rpc.send(json!({"id":"detach","type":"detach_agent_tool","agentId":child["id"],"toolCallId":"jobprobe"}));
    assert_eq!(rpc.response("detach")["success"], true);
    requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("request after the detach");
    assert!(
        requests.recv_timeout(Duration::from_secs(3)).is_err(),
        "the wait must last while the job runs"
    );

    std::fs::write(fixture.work.join("release"), "").unwrap();
    let messages = requests
        .recv_timeout(RPC_RESPONSE_TIMEOUT)
        .expect("request after the job end");
    assert!(
        messages.as_array().unwrap().iter().any(|message| {
            message["tool_call_id"] == "jobwait" && message["content"].to_string().contains("A message for you arrived")
        }),
        "{messages}"
    );
    assert!(has_user_text(&messages, "finished (completed)"), "{messages}");
}
