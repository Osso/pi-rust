#[path = "../examples/extensions/subagent/index.rs"]
pub mod subagent;
use crate::shared_extensions as support;
use pi_coding_agent::core::extensions::*;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct Ui {
    calls: Mutex<Vec<Value>>,
    answer: bool,
}
impl ExtensionUiContext for Ui {
    fn confirm<'a>(
        &'a self,
        title: &JsString,
        message: &JsString,
        _: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<bool, pi_ai::request::CallbackError>> {
        self.calls.lock().unwrap().push(json!([title, message]));
        let answer = self.answer;
        Box::pin(async move { Ok(answer) })
    }
}
fn fixture(root: &std::path::Path) -> (PathBuf, PathBuf) {
    let agent = root.join("agent");
    std::fs::create_dir_all(agent.join("agents")).unwrap();
    for (name, model) in [("scout", ""), ("fixed", "model: fixture/override\n")] {
        std::fs::write(
            agent.join("agents").join(format!("{name}.md")),
            format!(
                "---\nname: {name}\ndescription: Fixture {name}\ntools: read,bash\n{model}---\nPrivate system prompt\n"
            ),
        )
        .unwrap();
    }
    let local = root
        .join(pi_coding_agent::config::config_dir_name().to_utf8().unwrap())
        .join("agents");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(
        local.join("local.md"),
        "---\nname: local\ndescription: Local fixture\n---\nLocal prompt",
    )
    .unwrap();
    let script = root.join("child.py");
    std::fs::write(&script, include_str!("fixtures/subagent_child.py")).unwrap();
    (agent, script)
}
async fn runner(
    root: &std::path::Path,
    agent: PathBuf,
    program: PathBuf,
    prefix: Vec<String>,
    ui: Arc<Ui>,
) -> ExtensionRunner {
    let runtime = support::runtime();
    let mut registry = ExtensionRegistry::new();
    registry.register(
        "<example:subagent>",
        Arc::new(move |api| {
            let result = subagent::subagent_extension(
                api,
                agent.clone(),
                subagent::Invocation {
                    program: program.clone(),
                    prefix: prefix.clone().into_iter().map(JsString::from).collect::<Vec<_>>(),
                },
            );
            Box::pin(async move { result })
        }),
    );
    let extension = load_extension_from_factory(
        registry.get(&JsString::from("<example:subagent>")).unwrap().clone(),
        &JsString::from(root.to_str().unwrap()),
        support::event_bus(),
        runtime.clone(),
        &JsString::from("<example:subagent>"),
    )
    .await
    .unwrap();
    let mut runner = support::runner_for(
        vec![extension],
        root.to_str().unwrap(),
        runtime,
        support::model_registry().await,
    );
    let mut context = support::context_actions();
    context.get_model = Arc::new(|| {
        Some(serde_json::from_value(json!({"id":"inherited","provider":"fixture","api":"faux","baseUrl":"http://invalid","name":"fixture","reasoning":true,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":1000,"maxTokens":100})).unwrap())
    });
    context.get_thinking_level = Some(Arc::new(|| pi_agent_core::harness::ThinkingLevel::High));
    runner.bind_core(support::actions(), context, None).unwrap();
    runner.set_ui_context(Some(ui), ExtensionMode::Tui);
    runner
}

#[tokio::test]
async fn subagent_preview_preserves_split_surrogate_and_text_padding() {
    use pi_coding_agent::modes::interactive::theme::{ColorMode, load_theme_from_path};
    use pi_coding_agent::utils::ansi::strip_ansi;
    let temp = tempfile::tempdir().unwrap();
    let (agent, script) = fixture(temp.path());
    let runner = runner(temp.path(), agent, script, vec![], Arc::new(Ui::default())).await;
    let tool = runner.get_tool_definition("subagent").unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    let theme = load_theme_from_path(&path.to_str().unwrap().into(), Some(ColorMode::Truecolor)).unwrap();
    let task = format!("{}🚀Z", "x".repeat(59));
    let args = pi_js_compat::js_json!({"agent":"scout","task":task});
    let render_context = ToolRenderContext {
        args: args.clone(),
        tool_call_id: "fixture".into(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: temp.path().to_str().unwrap().into(),
        execution_started: false,
        args_complete: true,
        is_partial: false,
        expanded: false,
        show_images: false,
        is_error: false,
    };
    let component = tool.render_call.unwrap()(&args, &theme, &render_context).unwrap();
    let lines = component.borrow_mut().render(80);
    let expected = JsString::from_utf16(
        "  ".encode_utf16()
            .chain(std::iter::repeat_n(b'x' as u16, 59))
            .chain([0xd83d])
            .chain("...".encode_utf16())
            .chain(std::iter::repeat_n(b' ' as u16, 16)) // Unmatched units have zero display width.
            .collect::<Vec<_>>(),
    );
    assert_eq!(strip_ansi(&lines[1]), expected);
}

#[tokio::test]
async fn project_refusal_spawn_error_and_abort_use_private_children() {
    let temp = tempfile::tempdir().unwrap();
    let (agent, script) = fixture(temp.path());
    let ui = Arc::new(Ui::default());
    let runner = runner(
        temp.path(),
        agent.clone(),
        PathBuf::from("python3"),
        vec![script.to_str().unwrap().into()],
        ui,
    )
    .await;
    let tool = runner.get_tool_definition("subagent").unwrap();
    let result = (tool.execute)(
        "c".into(),
        JsValue::from(json!({"agentScope":"project","agent":"local","task":"x"})),
        None,
        None,
        Some(runner.create_context()),
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap()["content"][0]["text"],
        "Canceled: project-local agents not approved."
    );
    assert!(!temp.path().join("journal.jsonl").exists());
    let controller_token = pi_js_compat::abort::AbortController::new();
    let token = controller_token.signal();
    let controller_trigger = controller_token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        controller_trigger.abort(None);
    });
    let error = (tool.execute)(
        "c".into(),
        JsValue::from(json!({"agent":"scout","task":"SLOW"})),
        Some(token),
        None,
        Some(runner.create_context()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.message, "Subagent was aborted");
    let runner = crate::runner(
        temp.path(),
        agent,
        temp.path().join("missing-program"),
        vec![],
        Arc::new(Ui::default()),
    )
    .await;
    let result = (runner.get_tool_definition("subagent").unwrap().execute)(
        "c".into(),
        JsValue::from(json!({"agent":"scout","task":"x"})),
        None,
        None,
        Some(runner.create_context()),
    )
    .await
    .unwrap();
    assert_eq!(result.is_error, Some(true));
}

#[tokio::test]
async fn abort_escalates_to_sigkill_for_child_ignoring_sigterm() {
    let temp = tempfile::tempdir().unwrap();
    let (agent, _) = fixture(temp.path());
    let script = temp.path().join("stubborn_child.py");
    std::fs::write(
        &script,
        "import os, signal, time\nwith open('stubborn.pid', 'w') as f: f.write(str(os.getpid()))\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\nfor event in ('null', '[]', '17'): print(event, flush=True)\ntime.sleep(120)\n",
    )
    .unwrap();
    let runner = runner(
        temp.path(),
        agent,
        PathBuf::from("python3"),
        vec![script.to_str().expect("fixture script path must be UTF-8").to_owned()],
        Arc::new(Ui::default()),
    )
    .await;
    let tool = runner.get_tool_definition("subagent").unwrap();
    let controller = pi_js_compat::abort::AbortController::new();
    let signal = controller.signal();
    let trigger = controller.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        trigger.abort(None);
    });
    let execution = tokio::time::timeout(
        Duration::from_secs(8),
        (tool.execute)(
            "fixture".into(),
            JsValue::from(json!({"agent":"scout","task":"ignore termination"})),
            Some(signal),
            None,
            Some(runner.create_context()),
        ),
    )
    .await;
    if execution.is_err()
        && let Ok(pid) = std::fs::read_to_string(temp.path().join("stubborn.pid"))
        && let Ok(pid) = pid.parse::<i32>()
        && let Some(pid) = rustix::process::Pid::from_raw(pid)
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    let error = execution
        .expect("aborted child must exit after SIGKILL escalation")
        .unwrap_err();
    assert_eq!(error.message, "Subagent was aborted");
    let pid = std::fs::read_to_string(temp.path().join("stubborn.pid")).unwrap();
    let process_path = PathBuf::from(format!("/proc/{pid}"));
    assert!(!process_path.exists(), "child process {pid} must be reaped");
}

// Shared support is compiled once per integration target.
#[path = "support/extensions.rs"]
pub mod shared_extensions;
