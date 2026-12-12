//! A restored child must wait for the original foreground evaluation, not start a second one.

use super::*;
use serde_json::json;

const CHILD_PROMPT: &str = "durable-child-alpha";

/// Only the first child request starts an evaluation. Capture its next model request.
fn child_provider(release: &Path) -> (u16, Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, requests) = channel();
    let mut first = Some(pyrun_tool_call_sse("jobprobe", &format!("wait:{}", release.display())));
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let Some(body) = read_provider_request(&mut stream) else {
                continue;
            };
            let request: Value = serde_json::from_slice(&body).unwrap();
            let messages = &request["messages"];
            let child = messages
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "user" && message["content"].to_string().contains(CHILD_PROMPT));
            if child {
                if let Some(call) = first.take() {
                    write_sse(&mut stream, &call);
                    continue;
                }
                write_sse(&mut stream, SSE_BODY);
                sender.send(messages.clone()).unwrap();
                break;
            }
            write_sse(&mut stream, SSE_BODY);
        }
    });
    (port, requests)
}

fn interrupt_child(fixture: &Fixture, started: &Path) -> String {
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
    parent.terminate_and_read_stderr();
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
fn rpc_reopen_recovers_a_child_foreground_pyrun_result_once() {
    let fixture = fixture();
    let release = fixture.work.join("release");
    let started = fixture.work.join("release.started");
    let (port, requests) = child_provider(&release);
    part_4::write_models_with_api_key(&fixture, port);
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
    let session = interrupt_child(&fixture, &started);
    let mut reopened = spawn_counting_pyrun_rpc(&fixture, &["--session", &session, "--model", "demo/demo-model"]);
    reopened.send(json!({"id":"agents","type":"get_agents"}));
    let agents = reopened.response("agents");
    assert_eq!(agents["data"]["agents"][0]["agentType"], "probe", "{agents}");
    wait_for_observer(&mut reopened, &agents["data"]["agents"][0]);
    std::fs::write(release, "").unwrap();
    let messages = requests.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("child continuation");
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
