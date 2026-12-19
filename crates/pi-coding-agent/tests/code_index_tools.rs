use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::code_index::{
    CodeIndexCommandResult, CodeIndexOperations, CodeIndexToolOptions, OutlineTool, ReferencesTool, SymbolTool,
};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

fn execute(tool: &dyn AgentTool, params: JsValue) -> Result<AgentToolResult, JsString> {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute("call".into(), params, None, Arc::new(|_result| Ok(())), None))
        .map_err(|error| error.message)
}

fn text(result: &AgentToolResult) -> JsString {
    JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    )
}

#[derive(Default)]
struct RecordingOperations {
    calls: Mutex<Vec<Vec<JsString>>>,
    stdout: JsString,
    stderr: JsString,
    exit_code: i32,
}

impl CodeIndexOperations for RecordingOperations {
    fn run<'a>(
        &'a self,
        args: &'a [JsString],
        cwd: &'a JsString,
        _signal: Option<&'a pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'a, std::io::Result<CodeIndexCommandResult>> {
        assert_eq!(cwd, "/repo");
        self.calls.lock().expect("calls").push(args.to_vec());
        Box::pin(async move {
            Ok(CodeIndexCommandResult {
                stdout: self.stdout.clone(),
                stderr: self.stderr.clone(),
                exit_code: Some(self.exit_code),
            })
        })
    }
}

fn options(operations: Arc<RecordingOperations>) -> CodeIndexToolOptions {
    CodeIndexToolOptions {
        operations: Some(operations),
    }
}

#[test]
fn outline_passes_optional_flags_and_trims_output() {
    let operations = Arc::new(RecordingOperations {
        stdout: "outline output\n".into(),
        ..Default::default()
    });
    let tool = OutlineTool::with_options("/repo", options(Arc::clone(&operations)));
    let result = execute(
        &tool,
        json!({"path": "src", "digest": true, "glob": "**/*.ts", "show": "createTool"}),
    )
    .expect("outline result");
    assert_eq!(text(&result), "outline output");
    assert_eq!(
        operations.calls.lock().expect("calls")[0],
        [
            "outline",
            "src",
            "--digest",
            "--glob",
            "**/*.ts",
            "--show",
            "createTool"
        ]
    );
}

#[test]
fn symbol_and_references_pass_filters_and_report_empty_projects() {
    let operations = Arc::new(RecordingOperations {
        stdout: "[]\n".into(),
        ..Default::default()
    });
    let symbol = SymbolTool::with_options("/repo", options(Arc::clone(&operations)));
    let symbol_result = execute(
        &symbol,
        json!({"name": "createTool", "kind": "function", "file": "src/core/tools", "path": "/other repo"}),
    )
    .expect("symbol result");
    let references = ReferencesTool::with_options("/repo", options(Arc::clone(&operations)));
    let references_result = execute(
        &references,
        json!({"name": "createTool", "kind": "call", "path": "/other repo"}),
    )
    .expect("references result");
    let calls = operations.calls.lock().expect("calls");
    assert_eq!(
        calls[0],
        [
            "symbol",
            "createTool",
            "--kind",
            "function",
            "--file",
            "src/core/tools",
            "--path",
            "/other repo"
        ]
    );
    assert_eq!(
        calls[1],
        ["references", "createTool", "--kind", "call", "--path", "/other repo"]
    );
    for (tool, result) in [
        (&symbol as &dyn AgentTool, symbol_result),
        (&references, references_result),
    ] {
        assert_eq!(tool.parameters()["properties"]["path"]["type"], "string");
        assert_eq!(tool.parameters()["required"], serde_json::json!(["name"]));
        assert_eq!(text(&result), "No results found in project: /other repo");
    }
}

fn index_fixture_repo(repo: &std::path::Path, name: &str) -> std::path::PathBuf {
    use std::process::Command;

    let src = repo.join("src");
    std::fs::create_dir_all(&src).expect("fixture source directory");
    let file = src.join(format!("{name}.rs"));
    std::fs::write(
        &file,
        format!("pub fn {name}() {{}}\npub fn caller() {{ {name}(); }}\n"),
    )
    .expect("fixture source file");
    for (command, args) in [("git", ["init", "-q"]), ("code-index", ["index", "--full"])] {
        let output = Command::new(command)
            .args(args)
            .current_dir(repo)
            .output()
            .expect(command);
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    file
}

fn search_code_index(tool: &dyn AgentTool, params: JsValue) -> String {
    text(&execute(tool, params).expect("code-index search")).to_utf8_lossy()
}

#[test]
#[ignore = "requires real code-index on the test process PATH"]
fn native_code_index_searches_default_and_explicit_projects() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let root = fixture.path().canonicalize().expect("absolute fixture path");
    let default = root.join("default");
    let other = root.join("other repo");
    let default_file = index_fixture_repo(&default, "default_target");
    let other_file = index_fixture_repo(&other, "other_target");
    let cwd = default.join("src");
    let cwd = cwd.to_str().expect("UTF-8 working directory");
    let symbol = SymbolTool::new(cwd);
    let references = ReferencesTool::new(cwd);
    let tools: [(&dyn AgentTool, &str); 2] = [(&symbol, "file_path"), (&references, "source_file")];

    let mut observed = Vec::new();
    let mut expected = Vec::new();
    for (tool, file_field) in tools {
        let default_match = search_code_index(tool, json!({"name": "default_target"}));
        let explicit_match = search_code_index(tool, json!({"name": "other_target", "path": "../../other repo"}));
        let default_empty = search_code_index(tool, json!({"name": "other_target"}));
        let explicit_empty = search_code_index(tool, json!({"name": "default_target", "path": "../../other repo"}));
        let match_file = |output: &str| {
            let result: serde_json::Value = serde_json::from_str(output).expect("JSON search matches");
            result[0][file_field].as_str().map(str::to_owned)
        };
        observed.push((
            tool.name(),
            match_file(&default_match),
            match_file(&explicit_match),
            default_empty,
            explicit_empty,
        ));
        expected.push((
            tool.name(),
            Some(default_file.to_str().expect("fixture file").to_owned()),
            Some(other_file.to_str().expect("fixture file").to_owned()),
            format!("No results found in project: {}", default.display()),
            format!("No results found in project: {}", other.display()),
        ));
    }
    assert_eq!(observed, expected);
}

#[test]
fn reports_stderr_on_failure() {
    let operations = Arc::new(RecordingOperations {
        stderr: "index unavailable\n".into(),
        exit_code: 1,
        ..Default::default()
    });
    let tool = SymbolTool::with_options("/repo", options(operations));
    let error = execute(&tool, json!({"name": "missing"})).expect_err("failure");
    assert_eq!(error, "index unavailable");
}

#[test]
fn empty_stdout_reports_no_results() {
    let operations = Arc::new(RecordingOperations::default());
    let tool = ReferencesTool::with_options("/repo", options(operations));
    let result = execute(&tool, json!({"name": "missing"})).expect("no results");
    assert_eq!(text(&result), "No results found in project: /repo");
}

#[test]
fn empty_optional_filters_are_omitted_like_js_falsy_values() {
    let operations = Arc::new(RecordingOperations::default());
    let outline = OutlineTool::with_options("/repo", options(Arc::clone(&operations)));
    execute(&outline, json!({"path": "src", "glob": "", "show": ""})).expect("outline result");
    let symbol = SymbolTool::with_options("/repo", options(Arc::clone(&operations)));
    execute(&symbol, json!({"name": "createTool", "kind": "", "file": ""})).expect("symbol result");
    let references = ReferencesTool::with_options("/repo", options(Arc::clone(&operations)));
    execute(&references, json!({"name": "createTool", "kind": ""})).expect("references result");
    let calls = operations.calls.lock().expect("calls");
    assert_eq!(calls[0], ["outline", "src"]);
    assert_eq!(calls[1], ["symbol", "createTool"]);
    assert_eq!(calls[2], ["references", "createTool"]);
}

#[test]
fn collapsed_result_separates_the_expand_hint_with_a_space() {
    use pi_coding_agent::core::extensions::types::{ToolRenderContext, ToolRenderResultOptions, ToolRenderState};
    use pi_coding_agent::modes::interactive::theme::{current_theme, init_theme};

    init_theme(None, false).expect("theme");
    pi_coding_agent::core::keybindings::KeybindingsManager::new(Default::default(), None).install();
    let theme = current_theme();
    let definition =
        pi_coding_agent::core::tools::code_index::create_outline_tool_definition("/repo", Default::default());
    let renderer = definition.render_result.expect("result renderer");
    let output = (1..=25)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let result: AgentToolResult =
        json::from_value(&json!({"content": [{"type": "text", "text": output}]})).expect("result");
    let context = ToolRenderContext {
        args: json!({"path": "src"}),
        tool_call_id: "outline".into(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: "/repo".into(),
        execution_started: true,
        args_complete: true,
        is_partial: false,
        expanded: false,
        show_images: false,
        is_error: false,
    };
    let component = renderer(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &context,
    )
    .expect("rendered");
    let rendered = JsString::join(component.borrow_mut().render(120), "\n");
    let plain = pi_coding_agent::utils::ansi::strip_ansi(&rendered).to_utf8_lossy();
    assert!(plain.contains("... (5 more lines, ctrl+o to expand)"), "{plain}");
}

/// Frozen abort sends SIGTERM (`child.kill()`) and rejects without waiting, so the CLI can clean up.
#[test]
fn abort_sends_sigterm_and_rejects_without_waiting_for_exit() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().expect("temp dir");
    let marker = directory.path().join("terminated");
    let script = directory.path().join("code-index");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ntrap 'echo term > {}; sleep 1; exit 0' TERM\nwhile :; do sleep 0.05; done\n",
            marker.display()
        ),
    )
    .expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let mut path = directory.path().as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    crate::ask_questions_tool::env_probe::run_probe(
        "code_index_tools::abort_probe_child",
        &[
            ("PATH", path),
            ("PI_PROBE_DIR", directory.path().as_os_str().to_owned()),
        ],
    );
    assert!(marker.exists(), "child ran its SIGTERM trap");
}

#[ignore = "child process probe"]
#[test]
fn abort_probe_child() {
    use pi_coding_agent::core::tools::code_index::{CodeIndexOperations, LocalCodeIndexOperations};

    if !crate::ask_questions_tool::env_probe::in_probe() {
        return;
    }
    let directory = std::path::PathBuf::from(std::env::var_os("PI_PROBE_DIR").expect("probe dir"));
    let marker = directory.join("terminated");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let controller = pi_js_compat::abort::AbortController::new();
        let signal = controller.signal();
        let cwd = JsString::from(directory.to_str().expect("utf-8 path"));
        let args = [JsString::from("outline")];
        let run = LocalCodeIndexOperations.run(&args, &cwd, Some(&signal));
        tokio::pin!(run);
        tokio::select! {
            _ = &mut run => panic!("code-index finished before abort"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
        }
        let aborted_at = std::time::Instant::now();
        controller.abort(None);
        let error = run.await.expect_err("aborted");
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        assert!(
            aborted_at.elapsed() < std::time::Duration::from_millis(500),
            "rejects before the child exits"
        );
        for _ in 0..100 {
            if marker.exists() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("child never ran its SIGTERM trap");
    });
}
