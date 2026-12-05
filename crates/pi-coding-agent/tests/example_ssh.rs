//! The actual SSH extension uses only an inert executable in a private child process.
#[path = "../examples/extensions/ssh.rs"]
mod example;
use crate::shared_executable_script as executable_script;
use crate::shared_extensions as support;
use crate::shared_tui_virtual_terminal as virtual_terminal;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, Theme};
use pi_js_compat::js_json::{JsString, JsValue};
use std::sync::Arc;

const CHILD: &str = "PI_TEST_SSH_ERROR_CHILD";
const FIXTURE: &str = r#"#!/usr/bin/python3
import base64, os, sys
command = sys.argv[2]
assert sys.argv[1] == 'fixture-host'
if command == 'pwd':
    print('/fixture/remote')
elif 'fail' in command:
    sys.stderr.write('scripted failure\n')
    sys.exit(7)
elif command.startswith('test -r ') or command.startswith('mkdir -p '):
    pass
elif command.startswith('file '):
    print('text/plain')
elif command.startswith('cat '):
    sys.stdout.buffer.write(b'\xffx')
elif command.startswith('echo '):
    data = command.split('"')[1]
    with open(os.environ['PI_TEST_SSH_WRITE_FILE'], 'wb') as output:
        output.write(base64.b64decode(data))
else:
    raise RuntimeError(command)
"#;

struct Ui(Arc<Theme>);
impl ExtensionUiContext for Ui {
    fn theme(&self) -> Result<Arc<Theme>, pi_ai::request::CallbackError> {
        Ok(self.0.clone())
    }
}

async fn create_runner(cwd: &str) -> ExtensionRunner {
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(|api| {
        let result = example::ssh_extension(api);
        Box::pin(async move { result })
    });
    let extension = load_extension_from_factory(
        factory,
        &cwd.into(),
        support::event_bus(),
        runtime.clone(),
        &"<example:ssh>".into(),
    )
    .await
    .unwrap();
    let model_registry = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(
        pi_coding_agent::core::auth_storage::AuthStorage::in_memory(pi_js_compat::js_json::JsObject::new()),
    )
    .unwrap();
    let mut runner = support::runner_for(vec![extension], cwd, runtime, Arc::new(model_registry));
    runner
        .bind_core(support::actions(), support::context_actions(), None)
        .unwrap();
    let theme = Arc::new(
        Theme::new(
            &[("accent".into(), ColorValue::Text("#abcdef".into()))],
            &[],
            ColorMode::Truecolor,
            None,
            None,
        )
        .unwrap(),
    );
    runner.set_ui_context(Some(Arc::new(Ui(theme))), ExtensionMode::Tui);
    runner.set_flag_value("ssh", FlagValue::String("fixture-host".into()));
    runner
        .emit(&mut ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        }))
        .await;
    runner
}

async fn execute(
    runner: &ExtensionRunner,
    tool: &str,
    params: JsValue,
) -> Result<pi_agent_core::AgentToolResult, HandlerError> {
    let definition = runner.get_tool_definition(tool).unwrap();
    (definition.execute)("fixture".into(), params, None, None, Some(runner.create_context())).await
}

fn assert_error_rendered(tool: &str, params: JsValue, message: &JsString, cwd: &str, expected: &str) {
    use pi_coding_agent::modes::interactive::components::tool_execution::{
        ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult,
    };
    use pi_coding_agent::modes::interactive::theme::{REQUIRED_COLORS, set_theme_instance};
    let colors = REQUIRED_COLORS
        .iter()
        .map(|key| (JsString::from(*key), ColorValue::Text("#abcdef".into())))
        .collect::<Vec<_>>();
    set_theme_instance(Arc::new(
        Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).unwrap(),
    ));
    let (terminal, term) = virtual_terminal::concrete(100, 24);
    let tui = pi_tui::tui::TuiRenderer::new(term);
    let execution = ToolExecutionComponent::new(
        tool,
        "fixture",
        params,
        ToolExecutionOptions::default(),
        None,
        Arc::new(|| {}),
        cwd,
    );
    execution.borrow_mut().update_result(
        ToolExecutionResult {
            content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                message.clone(),
            ))],
            details: None,
            is_error: true,
        },
        false,
        None,
    );
    let component: pi_tui::tui::ComponentRef = execution;
    pi_tui::tui::TuiExt::add_child(tui.as_ref(), component);
    pi_tui::tui::TuiExt::request_render(tui.as_ref(), false);
    pi_tui::tui::TuiExt::render_now(tui.as_ref(), false).unwrap();
    let viewport = terminal.borrow().viewport().join("\n");
    assert!(viewport.contains(expected), "{tool}: {viewport}");
}

async fn assert_remote_errors(runner: &ExtensionRunner, cwd: &str) {
    for (tool, params, expected) in [
        (
            "read",
            pi_js_compat::js_json!({"path":"fail.txt"}),
            "SSH failed (7): scripted failure\n",
        ),
        (
            "write",
            pi_js_compat::js_json!({"path":"fail.txt","content":"text"}),
            "SSH failed (7): scripted failure\n",
        ),
        (
            "edit",
            pi_js_compat::js_json!({"path":"fail.txt","edits":[{"oldText":"old","newText":"new"}]}),
            "Could not edit file: fail.txt. Error: SSH failed (7): scripted failure\n.",
        ),
        (
            "bash",
            pi_js_compat::js_json!({"command":"fail"}),
            "scripted failure\n\n\nCommand exited with code 7",
        ),
    ] {
        let error = execute(runner, tool, params.clone()).await.unwrap_err();
        assert_eq!(error.message, expected, "{tool}");
        assert_error_rendered(tool, params, &error.message, cwd, "scripted failure");
    }
}

#[tokio::test]
async fn remote_ssh_errors_render_and_invalid_utf16_projects_to_utf8_replacement() {
    if std::env::var_os(CHILD).is_none() {
        let temp = tempfile::tempdir().unwrap();
        executable_script::write_executable_script(&temp.path().join("ssh"), FIXTURE);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "example_ssh::remote_ssh_errors_render_and_invalid_utf16_projects_to_utf8_replacement",
            ])
            .env(CHILD, "1")
            .env("PATH", temp.path())
            .env("PI_TEST_SSH_WRITE_FILE", temp.path().join("written"))
            .current_dir(temp.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(stdout.contains("1 passed"), "{stdout}");
        return;
    }
    let cwd = std::env::current_dir().unwrap();
    let cwd = cwd.to_str().unwrap();
    let runner = create_runner(cwd).await;
    assert_remote_errors(&runner, cwd).await;
    let read = execute(&runner, "read", pi_js_compat::js_json!({"path":"invalid.txt"}))
        .await
        .unwrap();
    assert_eq!(
        read.content,
        vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
            "\u{fffd}x"
        ))]
    );
    let raw = JsString::from_utf16(vec![0x0041, 0xd800, 0x0042]);
    execute(
        &runner,
        "write",
        pi_js_compat::js_json!({"path":"remote.txt","content":raw}),
    )
    .await
    .unwrap();
    let path = std::env::var_os("PI_TEST_SSH_WRITE_FILE").unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"A\xef\xbf\xbdB");
}
