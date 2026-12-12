use super::*;

#[tokio::test]
async fn clone_sends_the_clone_command_and_returns_cancelled() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_script(
        &dir,
        r#"import { createInterface } from "node:readline";
const lines = createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const command = JSON.parse(line);
  process.stdout.write(JSON.stringify({ type: "echo", line }) + "\n");
  process.stdout.write(JSON.stringify({
    id: command.id,
    type: "response",
    command: "clone",
    success: true,
    data: { cancelled: false }
  }) + "\n");
});
"#,
    );
    let client = RpcClient::new(options(script));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let _subscription = client.on_event(move |event| {
        let _ = sender.send(event.clone());
        Ok(())
    });
    client.start().await.expect("client must start");

    let result = client.clone_session().await.expect("clone must succeed");
    assert!(!result.cancelled);

    let event = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("event must arrive")
        .expect("event channel must stay open");
    assert_eq!(
        event,
        JsValue::from(json!({"type": "echo", "line": "{\"type\":\"clone\",\"id\":\"req_1\"}"}))
    );

    client.stop().await.expect("client must stop");
}

#[tokio::test]
async fn treats_responses_with_an_empty_id_as_events() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_script(
        &dir,
        r#"process.stdout.write(JSON.stringify({ type: "response", id: "", command: "x", success: true }) + "\n");
process.stdin.resume();
setInterval(() => {}, 1000);
"#,
    );
    let client = RpcClient::new(options(script));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let _subscription = client.on_event(move |event| {
        let _ = sender.send(event.clone());
        Ok(())
    });
    client.start().await.expect("client must start");

    let event = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("event must arrive")
        .expect("event channel must stay open");
    assert_eq!(event["id"], JsValue::from(json!("")));

    client.stop().await.expect("client must stop");
}

#[tokio::test]
async fn compact_sends_custom_instructions_and_returns_the_result() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_script(
        &dir,
        r#"import { createInterface } from "node:readline";
const lines = createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const command = JSON.parse(line);
  process.stdout.write(JSON.stringify({ type: "echo", line }) + "\n");
  process.stdout.write(JSON.stringify({
    id: command.id,
    type: "response",
    command: "compact",
    success: true,
    data: {
      summary: "Condensed",
      firstKeptEntryId: "entry-2",
      tokensBefore: 1200,
      durationMs: 35,
      estimatedTokensAfter: 300
    }
  }) + "\n");
});
"#,
    );
    let client = RpcClient::new(options(script));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let _subscription = client.on_event(move |event| {
        let _ = sender.send(event.clone());
        Ok(())
    });
    client.start().await.expect("client must start");

    let result = client
        .compact(Some(JsString::from("Keep decisions")))
        .await
        .expect("compact must succeed");
    assert_eq!(result.summary, "Condensed");
    assert_eq!(result.first_kept_entry_id, "entry-2");
    assert_eq!(result.tokens_before, 1200.0);
    assert_eq!(result.duration_ms, Some(35.0));
    assert_eq!(result.estimated_tokens_after, Some(300.0));

    let event = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("event must arrive")
        .expect("event channel must stay open");
    assert_eq!(
        event,
        JsValue::from(json!({
            "type": "echo",
            "line": "{\"type\":\"compact\",\"customInstructions\":\"Keep decisions\",\"id\":\"req_1\"}"
        }))
    );

    client.stop().await.expect("client must stop");
}

#[tokio::test]
async fn compact_omits_absent_custom_instructions() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_script(
        &dir,
        r#"import { createInterface } from "node:readline";
const lines = createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const command = JSON.parse(line);
  process.stdout.write(JSON.stringify({ type: "echo", line }) + "\n");
  process.stdout.write(JSON.stringify({
    id: command.id,
    type: "response",
    command: "compact",
    success: true,
    data: { summary: "s", firstKeptEntryId: "e", tokensBefore: 1 }
  }) + "\n");
});
"#,
    );
    let client = RpcClient::new(options(script));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let _subscription = client.on_event(move |event| {
        let _ = sender.send(event.clone());
        Ok(())
    });
    client.start().await.expect("client must start");

    let result = client.compact(None).await.expect("compact must succeed");
    assert_eq!(result.duration_ms, None);

    let event = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("event must arrive")
        .expect("event channel must stay open");
    assert_eq!(
        event,
        JsValue::from(json!({"type": "echo", "line": "{\"type\":\"compact\",\"id\":\"req_1\"}"}))
    );

    client.stop().await.expect("client must stop");
}

#[tokio::test]
async fn get_session_stats_returns_the_stats_payload() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_script(
        &dir,
        r#"import { createInterface } from "node:readline";
const lines = createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const command = JSON.parse(line);
  process.stdout.write(JSON.stringify({ type: "echo", line }) + "\n");
  process.stdout.write(JSON.stringify({
    id: command.id,
    type: "response",
    command: "get_session_stats",
    success: true,
    data: {
      sessionFile: "/tmp/session.jsonl",
      sessionId: "session-1",
      userMessages: 2,
      assistantMessages: 1,
      toolCalls: 3,
      toolResults: 3,
      totalMessages: 6,
      tokens: { input: 10, output: 20, cacheRead: 1, cacheWrite: 2, total: 33 },
      cost: 0.5,
      contextUsage: { tokens: 100, contextWindow: 1000, percent: 10 }
    }
  }) + "\n");
});
"#,
    );
    let client = RpcClient::new(options(script));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let _subscription = client.on_event(move |event| {
        let _ = sender.send(event.clone());
        Ok(())
    });
    client.start().await.expect("client must start");

    let stats = client.get_session_stats().await.expect("stats must succeed");
    assert_eq!(stats.session_file.as_ref(), Some(&JsString::from("/tmp/session.jsonl")));
    assert_eq!(stats.session_id, "session-1");
    assert_eq!(stats.user_messages, 2);
    assert_eq!(stats.assistant_messages, 1);
    assert_eq!(stats.tool_calls, 3);
    assert_eq!(stats.tool_results, 3);
    assert_eq!(stats.total_messages, 6);
    assert_eq!(stats.tokens.total, 33.0);
    assert_eq!(stats.cost, 0.5);
    assert_eq!(stats.context_usage.expect("context usage").percent, 10.0);

    let event = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("event must arrive")
        .expect("event channel must stay open");
    assert_eq!(
        event,
        JsValue::from(json!({"type": "echo", "line": "{\"type\":\"get_session_stats\",\"id\":\"req_1\"}"}))
    );

    client.stop().await.expect("client must stop");
}

#[tokio::test]
async fn bash_sends_the_command_and_returns_the_result() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_script(
        &dir,
        r#"import { createInterface } from "node:readline";
const lines = createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const command = JSON.parse(line);
  process.stdout.write(JSON.stringify({ type: "echo", line }) + "\n");
  process.stdout.write(JSON.stringify({
    id: command.id,
    type: "response",
    command: "bash",
    success: true,
    data: { output: "hello\n", exitCode: 0, cancelled: false, truncated: false }
  }) + "\n");
});
"#,
    );
    let client = RpcClient::new(options(script));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let _subscription = client.on_event(move |event| {
        let _ = sender.send(event.clone());
        Ok(())
    });
    client.start().await.expect("client must start");

    let result = client.bash("echo hello").await.expect("bash must succeed");
    assert_eq!(result.output, "hello\n");
    assert_eq!(result.exit_code, Some(0.0));
    assert!(!result.cancelled);
    assert!(!result.truncated);
    assert_eq!(result.full_output_path, None);

    let event = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("event must arrive")
        .expect("event channel must stay open");
    assert_eq!(
        event,
        JsValue::from(json!({
            "type": "echo",
            "line": "{\"type\":\"bash\",\"command\":\"echo hello\",\"id\":\"req_1\"}"
        }))
    );

    client.stop().await.expect("client must stop");
}

/// A linear session has one tree level per entry; real sessions reach 200k entries. The real RPC
/// server and the client must both handle the depth (the debug build aborted on stack overflow at
/// 3,000 entries when tree serde, JSON parse/stringify and drop recursed per level).
#[tokio::test]
async fn get_tree_round_trips_a_long_linear_session_through_the_real_rpc_server() {
    const ENTRIES: usize = 20_000;
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("home");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(home.join("agent")).expect("agent directory");
    std::fs::write(
        home.join("agent/settings.json"),
        r#"{"disabledExtensions":["claude-memory-enrich","claude-memory-session-end"]}"#,
    )
    .expect("disable memory hooks");
    std::fs::create_dir_all(&cwd).expect("cwd");
    let session = dir.path().join("deep.jsonl");
    let mut lines = vec![
        json!({"type":"session","version":3,"id":"deep","timestamp":"2026-11-29T00:00:00.000Z","cwd":cwd}).to_string(),
    ];
    for index in 0..ENTRIES {
        let parent = index.checked_sub(1).map(|parent| format!("e{parent}"));
        lines.push(
            json!({
                "type": "message",
                "id": format!("e{index}"),
                "parentId": parent,
                "timestamp": "2026-11-29T00:00:00.000Z",
                "message": {"role": "user", "content": [{"type": "text", "text": "hi"}], "timestamp": 0}
            })
            .to_string(),
        );
    }
    std::fs::write(&session, lines.join("\n") + "\n").expect("session file");
    let wrapper = dir.path().join("pi.sh");
    std::fs::write(&wrapper, format!("exec '{}' \"$@\"\n", env!("CARGO_BIN_EXE_pi"))).expect("wrapper");
    let path = |path: &Path| JsString::from(path.to_str().expect("UTF-8 fixture path"));
    let mut env = indexmap::IndexMap::new();
    env.insert("HOME".into(), path(&home));
    env.insert("PI_CODING_AGENT_DIR".into(), path(&home.join("agent")));
    env.insert("PI_CODING_AGENT_STATE_DIR".into(), path(&home.join("state")));
    env.insert("PI_OFFLINE".into(), "1".into());
    let client = RpcClient::new(RpcClientOptions {
        executable_path: Some("/bin/sh".into()),
        cli_path: Some(path(&wrapper)),
        cwd: Some(path(&cwd)),
        env,
        args: vec!["--session".into(), path(&session)],
        ..RpcClientOptions::default()
    });
    client.start().await.expect("client must start");

    let result = client.get_tree().await.expect("deep tree must decode");

    // Startup may append entries (for example the model choice) below the fixture leaf.
    let mut chain = vec![result.tree.as_slice()];
    while let [node] = chain.last().expect("chain") {
        chain.push(node.children.as_slice());
    }
    let chain: Vec<_> = chain.iter().filter_map(|level| level.first()).collect();
    assert!(chain.len() >= ENTRIES, "depth {}", chain.len());
    assert_eq!(
        chain[ENTRIES - 1].entry.id(),
        Some(&JsString::from(format!("e{}", ENTRIES - 1)))
    );
    assert!(chain.last().expect("leaf").children.is_empty());
    assert_eq!(result.leaf_id.as_ref(), chain.last().expect("leaf").entry.id());
    client.stop().await.expect("client must stop");
}
