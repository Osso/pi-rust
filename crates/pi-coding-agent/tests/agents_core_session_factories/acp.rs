//! Child agents that run in an external program through the Agent Client Protocol.

use super::*;
use pi_coding_agent::bundled_extensions::agents_core::shared::ChildAgentSessionFactory;
use pi_coding_agent::core::extensions::types::{ExtensionMode, ExtensionUiContext, ExtensionUiDialogOptions};
use pi_js_compat::callback_error::CallbackError;

/// Reads the task, asks a permission for an edit, and reports the answer it got.
const FAKE_AGENT: &str = r#"
import json, os, subprocess, sys, time
def send(message): print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)
def update(**fields): send({"method": "session/update", "params": {"sessionId": "s1", "update": fields}})
helper = subprocess.Popen(["sleep", "300"])
open("pids", "w").write(f"{os.getpid()} {helper.pid}")
for line in sys.stdin:
    message = json.loads(line)
    method, params = message.get("method"), message.get("params")
    if method == "initialize":
        send({"id": message["id"], "result": {"protocolVersion": 1}})
    elif method == "session/new":
        if os.path.exists("logged-out"):
            send({"id": message["id"], "error": {"code": -32000, "message": "Authentication required"}})
        else:
            send({"id": message["id"], "result": {"sessionId": "s1"}})
    elif method == "session/prompt":
        prompt = message["id"]
        task = params["prompt"][0]["text"]
        update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": "I read "})
        update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": "first."})
        update(sessionUpdate="tool_call", toolCallId="t1", title="read_file", kind="read", status="pending", rawInput={"path": "a.txt"})
        if task == "crash":
            sys.stderr.write("disk is full\n"); sys.stderr.flush(); helper.kill(); sys.exit(3)
        if task == "silent":
            update(sessionUpdate="tool_call_update", toolCallId="t1", status="completed")
            send({"id": prompt, "result": {"stopReason": "end_turn"}})
            continue
        if task == "hang":
            update(sessionUpdate="tool_call_update", toolCallId="t1", status="in_progress")
            continue
        update(sessionUpdate="tool_call_update", toolCallId="t1", status="in_progress")
        update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": "Reading now."})
        update(sessionUpdate="tool_call_update", toolCallId="t1", status="completed", content=[{"type": "content", "content": {"type": "text", "text": "file text"}}])
        call = {"toolCallId": "t2", "title": "edit_file", "kind": "edit", "status": "pending", "rawInput": {"path": "b.txt", "new": "tea", "mode": "fast"}, "content": [{"type": "diff", "path": "b.txt", "oldText": "coffee", "newText": "tea"}]}
        options = [{"optionId": "always", "name": "Always", "kind": "allow_always"}, {"optionId": "once", "name": "Once", "kind": "allow_once"}, {"optionId": "no", "name": "No", "kind": "reject_once"}]
        send({"id": "p1", "method": "session/request_permission", "params": {"sessionId": "s1", "toolCall": call, "options": options}})
    elif message.get("id") == "p1":
        chosen = message["result"]["outcome"]["optionId"]
        update(sessionUpdate="tool_call_update", toolCallId="t2", status="completed" if chosen == "once" else "failed")
        update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": "Permission: " + chosen})
        send({"id": prompt, "result": {"stopReason": "end_turn", "usage": {"inputTokens": 7, "outputTokens": 3, "totalTokens": 10}}})
"#;

struct AnsweringUi {
    answer: &'static str,
    titles: Arc<Mutex<Vec<JsString>>>,
}

impl ExtensionUiContext for AnsweringUi {
    fn select<'a>(
        &'a self,
        title: &JsString,
        _options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        self.titles.lock().expect("titles").push(title.clone());
        Box::pin(async { Ok(Some(self.answer.into())) })
    }
}

async fn acp_env() -> TestEnv {
    let command = json!(["python3", "-c", FAKE_AGENT]);
    test_env_with_settings(Some(json!({"agents": {"agy": {"acp": command}}}))).await
}

async fn start(env: &TestEnv, ui: Option<Arc<dyn ExtensionUiContext>>) -> Result<Arc<dyn ChildAgentSession>, JsString> {
    let factory = create_production_child_agent_session_factory(child_options(env, Default::default(), None, None));
    start_with(&factory, env, ui).await
}

async fn start_with(
    factory: &ChildAgentSessionFactory,
    env: &TestEnv,
    ui: Option<Arc<dyn ExtensionUiContext>>,
) -> Result<Arc<dyn ChildAgentSession>, JsString> {
    let mut agent = child_agent(env, "agent_1", "Reader");
    agent.agent_type = "agy".into();
    agent.model = Some(AgentModel {
        provider_id: "acp".to_owned(),
        model_id: "agy".to_owned(),
        thinking_level: None,
    });
    let mut runner = env.session.extension_runner();
    if ui.is_some() {
        runner.set_ui_context(ui, ExtensionMode::Rpc);
    }
    let mut input = child_input(env, agent, SpawnContext::Fresh, "task");
    input.ctx = runner.create_context();
    factory.call(input).await
}

/// Role, text, and tool calls of each message.
fn outline(messages: &[Arc<AgentMessage>]) -> Vec<String> {
    let describe = |message: &Arc<AgentMessage>| match message.as_ref() {
        AgentMessage::ToolResult(result) => format!("result {} error={}", result.tool_call_id, result.is_error),
        AgentMessage::Assistant(assistant) => {
            let calls = assistant.content.iter().filter_map(|part| match part {
                pi_ai::types::AssistantContent::ToolCall(call) => Some(format!("[{} {}]", call.name, call.id)),
                _ => None,
            });
            format!(
                "assistant {}{}",
                message_text(message).to_utf8_lossy(),
                calls.collect::<String>()
            )
        }
        _ => format!("user {}", message_text(message).to_utf8_lossy()),
    };
    messages.iter().map(describe).collect()
}

fn process_ids(env: &TestEnv) -> Vec<u32> {
    let pids = std::fs::read_to_string(std::path::Path::new(&env.cwd).join("pids")).expect("pids");
    pids.split(' ').map(|pid| pid.parse().expect("pid")).collect()
}

/// A stopped process can stay as a zombie until its new parent reaps it.
async fn assert_stopped(pids: Vec<u32>) {
    for pid in pids {
        let stopped = || match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.contains(") Z "),
            Err(_) => true,
        };
        // A killed process can need seconds to exit on a loaded CI machine.
        for _ in 0..2000 {
            if stopped() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(stopped(), "process {pid} still runs");
    }
}

#[tokio::test]
async fn acp_agent_records_its_tools_and_edits_only_with_the_users_permission() {
    for (answer, chosen, failed) in [("Allow once", "once", false), ("Deny", "no", true)] {
        let env = acp_env().await;
        let titles = Arc::new(Mutex::new(Vec::new()));
        let ui = AnsweringUi {
            answer,
            titles: Arc::clone(&titles),
        };
        let session = start(&env, Some(Arc::new(ui))).await.expect("ACP session");
        session.prompt("edit it".into(), false).await.expect("turn");

        assert_eq!(
            outline(&session.messages()),
            [
                "user edit it".to_owned(),
                "assistant I read first.[read t1]".to_owned(),
                "result t1 error=false".to_owned(),
                "assistant Reading now.[edit t2]".to_owned(),
                format!("result t2 error={failed}"),
                format!("assistant Permission: {chosen}"),
            ]
        );
        let title = titles.lock().expect("titles")[0].to_utf8_lossy();
        assert!(
            title.starts_with(
                "Approve edit_file for agent Reader?\n\nEdit b.txt\n\nOld text:\ncoffee\n\nNew text:\ntea\n\nmode: fast\n\n"
            ),
            "{title}"
        );

        let path = session
            .transcript()
            .and_then(|transcript| transcript.path)
            .expect("transcript");
        let saved = std::fs::read_to_string(path.to_utf8_lossy()).expect("saved transcript");
        assert!(saved.contains("file text") && saved.contains(&format!("Permission: {chosen}")));
        session.dispose().await.expect("dispose");
        assert_stopped(process_ids(&env)).await;
    }
}

#[tokio::test]
async fn allowing_an_acp_program_for_the_session_covers_its_later_agents_in_that_session_only() {
    let env = acp_env().await;
    let factory = create_production_child_agent_session_factory(child_options(&env, Default::default(), None, None));
    let titles = Arc::new(Mutex::new(Vec::new()));
    let ui: Arc<dyn ExtensionUiContext> = Arc::new(AnsweringUi {
        answer: "Allow for this pi session",
        titles: Arc::clone(&titles),
    });
    let other_env = acp_env().await;
    for (env, dialogs) in [(&env, 1), (&env, 1), (&other_env, 2)] {
        let session = start_with(&factory, env, Some(Arc::clone(&ui)))
            .await
            .expect("ACP session");
        session.prompt("edit it".into(), false).await.expect("turn");
        // The program still gets its one-time option, so it stores no lasting permission.
        assert_eq!(
            outline(&session.messages()).last().expect("report"),
            "assistant Permission: once"
        );
        assert_eq!(titles.lock().expect("titles").len(), dialogs);
        session.dispose().await.expect("dispose");
    }
}

#[tokio::test]
async fn acp_agent_without_a_user_interface_gets_no_permission() {
    let env = acp_env().await;
    let session = start(&env, None).await.expect("ACP session");
    session.prompt("edit it".into(), false).await.expect("turn");
    assert_eq!(
        outline(&session.messages()).last().expect("report"),
        "assistant Permission: no"
    );
    session.dispose().await.expect("dispose");
}

#[tokio::test]
async fn aborted_acp_agent_stops_its_program_and_the_commands_it_started() {
    let env = acp_env().await;
    let session = start(&env, None).await.expect("ACP session");
    let turn = tokio::spawn(session.prompt("hang".into(), false));
    while session.messages().len() < 2 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    session.abort();
    session.dispose().await.expect("dispose");
    assert!(turn.await.expect("join").is_err());
    assert_eq!(
        outline(&session.messages()).last().expect("result"),
        "result t1 error=true"
    );
    assert_stopped(process_ids(&env)).await;
}

#[tokio::test]
async fn acp_agent_that_ends_without_a_report_fails() {
    let env = acp_env().await;
    let session = start(&env, None).await.expect("ACP session");
    let error = session.prompt("silent".into(), false).await.expect_err("no report");
    assert_eq!(
        error,
        "The ACP program ended its turn without a report after its last tool call"
    );
    session.dispose().await.expect("dispose");
}

#[tokio::test]
async fn acp_agent_reports_a_missing_login_and_an_exit_as_errors() {
    let env = acp_env().await;
    let session = start(&env, None).await.expect("ACP session");
    let error = session.prompt("crash".into(), false).await.expect_err("exit");
    let error = error.to_utf8_lossy();
    assert!(
        error.contains("exit status: 3") && error.contains("disk is full"),
        "{error}"
    );
    assert_eq!(outline(&session.messages()), ["user crash", "assistant I read first."]);

    std::fs::write(std::path::Path::new(&env.cwd).join("logged-out"), "").expect("marker");
    let error = start(&env, None).await.err().expect("login error").to_utf8_lossy();
    assert!(
        error.contains("Authentication required") && error.contains("agy acp --login"),
        "{error}"
    );
    assert_stopped(process_ids(&env)).await;
}
