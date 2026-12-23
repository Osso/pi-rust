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
fn child_provider(first_call: String, finish: Option<Receiver<()>>) -> (u16, Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, requests) = channel();
    let mut first = Some(first_call);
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
fn shut_down(rpc: &mut RpcProcess) {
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

fn reopen_child(fixture: &Fixture, finish: Option<Receiver<()>>) -> (RpcProcess, Value, Receiver<Value>) {
    let (mut reopened, child, requests) = reopen_after(fixture, finish, crash);
    wait_for_observer(&mut reopened, &child);
    (reopened, child["id"].clone(), requests)
}

fn reopen_after(
    fixture: &Fixture,
    finish: Option<Receiver<()>>,
    stop: fn(&mut RpcProcess),
) -> (RpcProcess, Value, Receiver<Value>) {
    let release = fixture.work.join("release");
    let started = fixture.work.join("release.started");
    let first_call = pyrun_tool_call_sse("jobprobe", &format!("wait:{}", release.display()));
    let (port, requests) = child_provider(first_call, finish);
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

/// A parent and its child after each evaluated once under the name `work` in the same directory.
#[cfg(target_os = "linux")]
struct NamedContexts {
    fixture: Fixture,
    parent: RpcProcess,
    child_id: Value,
}

#[cfg(target_os = "linux")]
impl NamedContexts {
    /// `finish` holds the child's last model reply, so the child stays active until it is sent.
    fn start(finish: Option<Receiver<()>>) -> Self {
        let fixture = fixture();
        // The runner writes its PID for a `wait:` evaluation; the release file already exists.
        let named_wait = |name: &str| {
            let release = fixture.work.join(name);
            std::fs::write(&release, "").unwrap();
            json!({"code":format!("wait:{}", release.display()),"session_id":"work"})
        };
        let (port, requests) = child_provider(pyrun_params_call_sse("jobprobe", &named_wait("child")), finish);
        write_child_fixture(&fixture, port);
        let mut parent = spawn_counting_pyrun_rpc(&fixture, &["--model", "demo/demo-model"]);
        parent.send(json!({"id":"prompt","type":"prompt","message":"persist parent"}));
        assert_eq!(parent.response("prompt")["success"], true);
        parent.wait_for_frame("parent turn", |frame| frame["type"] == "agent_settled");
        let first = rpc_pyrun(&mut parent, "parent-1", named_wait("parent"));
        assert!(rpc_pyrun_text(&first).contains("calls=1"), "{first}");

        parent.send(json!({"id":"spawn","type":"call_tool","toolName":"spawn_agent",
            "params":{"agentType":"probe","context":"fresh","prompt":CHILD_PROMPT}}));
        let spawn = parent.response("spawn");
        let child_id = spawn["data"]["result"]["details"]["agent"]["id"].clone();
        let messages = requests.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("child continuation");
        assert!(
            messages.to_string().contains("calls=1"),
            "shared the parent's context: {messages}"
        );
        Self {
            fixture,
            parent,
            child_id,
        }
    }

    fn process_of(&self, name: &str) -> PathBuf {
        let pid = std::fs::read_to_string(self.fixture.work.join(format!("{name}.started"))).unwrap();
        PathBuf::from(format!("/proc/{}", pid.trim()))
    }

    fn assert_only_the_child_context_ends(mut self) {
        let child = self.process_of("child");
        let deadline = Instant::now() + Duration::from_secs(10);
        while child.exists() {
            assert!(Instant::now() < deadline, "the ended child's Python still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(self.process_of("parent").exists());
        let second = rpc_pyrun(
            &mut self.parent,
            "parent-2",
            json!({"code":"count","session_id":"work"}),
        );
        assert!(rpc_pyrun_text(&second).contains("calls=2"), "{second}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_completed_child_loses_its_named_pyrun_context_and_the_parent_keeps_its_own() {
    let contexts = NamedContexts::start(None);
    contexts.parent.wait_for_frame("child completion", |frame| {
        frame["type"] == "agent_updated"
            && frame["agent"]["agentType"] == "probe"
            && frame["agent"]["lifecycle"] == "completed"
    });
    contexts.assert_only_the_child_context_ends();
}

#[cfg(target_os = "linux")]
#[test]
fn a_closed_child_loses_its_named_pyrun_context_and_the_parent_keeps_its_own() {
    let (_finish, hold) = channel();
    let mut contexts = NamedContexts::start(Some(hold));
    assert!(contexts.process_of("child").exists());
    contexts
        .parent
        .send(json!({"id":"close","type":"call_tool","toolName":"close_agent",
        "params":{"agentId":contexts.child_id}}));
    let close = contexts.parent.response("close");
    assert_eq!(close["success"], true, "{close}");
    contexts.assert_only_the_child_context_ends();
}

#[test]
fn an_orderly_shutdown_keeps_the_evaluation_of_a_child_running() {
    let fixture = fixture();
    let (mut rpc, child, requests) = reopen_after(&fixture, None, shut_down);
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
    let (mut rpc, child_id, requests) = reopen_child(&fixture, Some(hold));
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
    let fixture = fixture();
    let release = fixture.work.join("release");
    let started = fixture.work.join("release.started");
    let (mut reopened, child_id, requests) = reopen_child(&fixture, None);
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
