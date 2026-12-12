//! Restore one interrupted assignment and one already saved task across a real parent restart.
use super::*;
use serde_json::json;

const PARENT: &str = "persist-parent-for-assignment-recovery";
const ALPHA: &str = "Read only: inspect the sort order. Do not edit.";
const BETA: &str = "Search only: find the label. Do not edit.";

type Request = (TcpStream, Value);

/// Hold each child's first provider connection open. Neither child receives a reply.
fn provider() -> (u16, Receiver<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let mut remaining = 5;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let Some(body) = read_provider_request(&mut stream) else {
                continue;
            };
            let request: Value = serde_json::from_slice(&body).unwrap();
            if request["messages"].to_string().contains(PARENT) {
                write_sse(&mut stream, SSE_BODY);
                continue;
            }
            if sender.send((stream, request)).is_err() {
                break;
            }
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    });
    (port, receiver)
}

fn spawn_child(rpc: &mut RpcProcess, profile: &str, prompt: &str) -> PathBuf {
    rpc.send(json!({"id":profile, "type":"call_tool", "toolName":"spawn_agent",
        "params":{"agentType":profile, "context":"fresh", "prompt":prompt}}));
    let response = rpc.response(profile);
    let agent = &response["data"]["result"]["details"]["agent"];
    assert_eq!(agent["lifecycle"], "running", "{response}");
    PathBuf::from(agent["transcript"]["path"].as_str().expect("child transcript path"))
}

fn truncate_before_first_user(path: &Path) {
    let text = std::fs::read_to_string(path).unwrap();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let record: Value = serde_json::from_str(line).unwrap();
        if record["message"]["role"] == "user" {
            assert!(record["message"]["content"].to_string().contains(ALPHA));
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(offset)
                .unwrap();
            return;
        }
        offset += line.len() as u64;
    }
    panic!("no saved child user message");
}

fn check_siblings(requests: &Receiver<Request>, phase: &str) -> [TcpStream; 2] {
    let mut seen = Vec::new();
    let held = std::array::from_fn(|_| {
        let (stream, request) = requests.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("child request");
        let mut names: Vec<_> = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        names.sort();
        let (own, sibling, tool) = if names.contains(&"read") {
            (ALPHA, BETA, "read")
        } else {
            (BETA, ALPHA, "grep")
        };
        assert_eq!(
            names,
            [
                "ask_questions",
                "contact_parent",
                "end_turn",
                tool,
                "send_agent_message",
                "spawn_agent"
            ]
        );
        let messages = &request["messages"];
        let user_text = messages
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "user")
            .map(|m| m["content"].to_string())
            .collect::<String>();
        assert_eq!(user_text.matches(own).count(), 1, "{phase}: {tool}: {user_text}");
        assert!(!messages.to_string().contains(sibling));
        eprintln!("{phase}: {tool} assignment once, sibling absent, tools {names:?}");
        seen.push(tool);
        stream
    });
    assert_ne!(seen[0], seen[1]);
    held
}

fn check_legacy_failure(rpc: &mut RpcProcess) {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    loop {
        rpc.send(json!({"id":"children", "type":"get_agents"}));
        let response = rpc.response("children");
        let children = response["data"]["agents"].as_array().expect("child records");
        let legacy = children.iter().find(|child| child["agentType"] == "legacy").unwrap();
        if legacy["lifecycle"] == "failed" {
            assert!(
                legacy["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("missing assignment")
            );
            eprintln!("parent observed legacy failure: {}", legacy["error"]["message"]);
            return;
        }
        assert!(Instant::now() < deadline, "legacy failure not reported: {legacy}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn rpc_reopen_restores_only_the_missing_child_assignment() {
    let fixture = fixture();
    let (port, requests) = provider();
    part_4::write_models_with_api_key(&fixture, port);
    let settings = json!({
        "agents": {
            "reader": {"model":"demo/demo-model", "tools":["read", "end_turn"]},
            "searcher": {"model":"demo/demo-model", "tools":["grep", "end_turn"]},
            "legacy": {"model":"demo/demo-model", "tools":["ls", "end_turn"]}
        },
        "approvalPreset":"auto-approve", "approvalPolicy":"auto-approve",
        "disabledExtensions":["claude-memory-enrich", "claude-memory-session-end"]
    });
    std::fs::write(fixture.agent_dir.join("settings.json"), settings.to_string()).unwrap();
    let mut parent = part_4::spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    parent.send(json!({"id":"prompt", "type":"prompt", "message":PARENT}));
    assert_eq!(parent.response("prompt")["success"], true);
    parent.wait_for_frame("parent turn", |frame| frame["type"] == "agent_settled");
    parent.send(json!({"id":"state", "type":"get_state"}));
    let state = parent.response("state");
    let session = state["data"]["sessionId"].as_str().unwrap();
    let alpha = spawn_child(&mut parent, "reader", ALPHA);
    let beta = spawn_child(&mut parent, "searcher", BETA);
    assert_ne!(alpha, beta);
    let held = check_siblings(&requests, "initial");
    let legacy = spawn_child(&mut parent, "legacy", "List the project files.");
    let (connection, initial) = requests.recv_timeout(RPC_RESPONSE_TIMEOUT).unwrap();
    assert!(initial["messages"].to_string().contains("List the project files."));
    parent.terminate_and_read_stderr();
    drop((held, connection));
    // A legacy child could be published with only its header. Preserve that file on failure.
    let header = std::fs::read_to_string(&legacy)
        .unwrap()
        .split_inclusive('\n')
        .next()
        .unwrap()
        .to_owned();
    std::fs::write(&legacy, &header).unwrap();
    // Alpha has an assignment but no user message. Beta has both.
    truncate_before_first_user(&alpha);
    let mut reopened = part_4::spawn_rpc(&fixture, &["--session", session, "--model", "demo/demo-model"]);
    let _held = check_siblings(&requests, "reopened");
    check_legacy_failure(&mut reopened);
    assert_eq!(std::fs::read_to_string(&legacy).unwrap(), header);
    reopened.terminate_and_read_stderr();
}
