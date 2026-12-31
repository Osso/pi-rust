use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{ImageContent, TextOrImageContent};
use pi_coding_agent::core::extensions::types::ToolDefinition;
use pi_coding_agent::core::tools::tool_definition_wrapper::{
    ToolOutputSpill, cap_tool_result_output, create_tool_definition_from_agent_tool, wrap_agent_tool, wrap_definition,
};
use pi_coding_agent::core::tools::truncate::{DEFAULT_MAX_BYTES, TruncationOptions, truncate_tail};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use serde_json::Value;

struct StubTool {
    parameters: Value,
    result: AgentToolResult,
}

impl AgentTool for StubTool {
    fn name(&self) -> &str {
        "stub"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "stub description".into()
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "stub label".into()
    }

    fn prepare_execution(&self) -> Option<pi_agent_core::agent::types::AgentToolPrepareExecution> {
        Some(Arc::new(|_, _| {
            Box::pin(async { Err(ToolError::new("prepare rejected")) })
        }))
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<AbortSignal>,
        on_update: AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let result = self.result.clone();
        Box::pin(async move {
            (on_update)(result.clone())?;
            Ok(result)
        })
    }
}

struct RetainedUpdateTool {
    parameters: Value,
    result: AgentToolResult,
    callback: Arc<Mutex<Option<AgentToolUpdateCallback>>>,
}

impl AgentTool for RetainedUpdateTool {
    fn name(&self) -> &str {
        "retained_update"
    }

    fn description(&self) -> JsString {
        "retained update".into()
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn label(&self) -> JsString {
        "retained update".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<AbortSignal>,
        on_update: AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        *self.callback.lock().expect("callback lock") = Some(on_update);
        let result = self.result.clone();
        Box::pin(async move { Ok(result) })
    }
}

fn result_text(result: &AgentToolResult) -> JsString {
    JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    )
}

struct PrepareTool {
    parameters: Value,
}

impl AgentTool for PrepareTool {
    fn name(&self) -> &str {
        "prepare"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        JsString::from_utf16(vec![0xd800, 0x61])
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        JsString::from_utf16(vec![0xdc00, 0x62])
    }

    fn prepare_arguments(&self, args: JsValue) -> Result<JsValue, ToolError> {
        Ok(json!({"prepared": args}))
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<AbortSignal>,
        _on_update: AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        Box::pin(async { Ok(AgentToolResult::text_without_details("done")) })
    }
}

#[test]
fn definitions_from_agent_tools_forward_prepare_arguments() {
    let definition = create_tool_definition_from_agent_tool(Arc::new(PrepareTool {
        parameters: serde_json::json!({"type": "object"}),
    }));
    assert_eq!(definition.description.units(), &[0xd800, 0x61]);
    assert_eq!(definition.label.units(), &[0xdc00, 0x62]);
    let prepare = definition.prepare_arguments.expect("prepare arguments forwarded");
    assert_eq!(
        prepare(&json!({"value": 1})).expect("prepare arguments"),
        json!({"prepared": {"value": 1}})
    );
}

#[test]
fn small_results_pass_through_unchanged() {
    let mut spill = ToolOutputSpill::default();
    let result = AgentToolResult::text_without_details("hello");
    let capped = cap_tool_result_output(result.clone(), &mut spill).expect("cap result");
    assert_eq!(capped.content, result.content);
    assert_eq!(capped.details, None);
    assert!(spill.full_output_path.is_none());
}

#[test]
fn already_capped_text_with_continuation_notice_is_not_recapped() {
    let text = format!(
        "[The first 38.8KB of 48.8KB are missing here. Full output: /tmp/pi-tool-0123456789abcdef.log]\n\n{}",
        "x".repeat(DEFAULT_MAX_BYTES)
    );
    let text = JsString::from(text);
    assert!(!pi_agent_core::is_tool_result_text_too_large(&text));
    assert!(truncate_tail(&text, TruncationOptions::default()).truncated);

    let mut result = AgentToolResult::text_without_details(text.to_utf8().unwrap());
    result.details = Some(json!({}));
    let expected = result.clone();
    let mut spill = ToolOutputSpill::default();
    let capped = cap_tool_result_output(result, &mut spill).expect("cap result");
    let spill_path = spill.full_output_path.clone();
    if let Some(path) = spill_path.as_ref() {
        std::fs::remove_file(encode_node_utf8(path)).expect("remove unexpected spill");
    }

    assert!(spill_path.is_none(), "already-capped text must not spill again");
    assert_eq!(capped.content, expected.content);
    assert_eq!(capped.details, expected.details);
}

#[test]
fn oversized_results_spill_the_full_text_and_keep_the_tail() {
    let lines = (0..2500).map(|index| format!("line {index}")).collect::<Vec<_>>();
    let full_text = lines.join("\n");
    let mut spill = ToolOutputSpill::default();
    let capped = cap_tool_result_output(AgentToolResult::text_without_details(full_text.clone()), &mut spill)
        .expect("cap result");

    let path = spill.full_output_path.clone().expect("spill path");
    assert_eq!(
        std::fs::read_to_string(encode_node_utf8(&path)).expect("spill file"),
        full_text
    );
    let text = result_text(&capped);
    let notice_end = pi_js_compat::js_format!(
        " (lines 1-1476) are missing here. Full output: {}]\n\nline 1476\n",
        path
    );
    assert!(text.starts_with("[The first "), "{text:?}");
    assert!(text.contains(&notice_end), "{text:?}");
    assert!(text.ends_with("line 2499"), "{text:?}");
    let details = capped.details.expect("details");
    assert_eq!(details["fullOutputPath"], json!(path));
    assert_eq!(details["truncation"]["truncated"], json!(true));
    let _ = std::fs::remove_file(encode_node_utf8(&path));
}

#[test]
fn capped_results_preserve_non_text_content_and_non_object_details() {
    let image = TextOrImageContent::Image(ImageContent::new("AQID", "image/png"));
    let mut result = AgentToolResult::text_without_details("x".repeat(12_000));
    result.content.push(image.clone());
    let mut spill = ToolOutputSpill::default();
    let capped = cap_tool_result_output(result, &mut spill).expect("cap mixed result");
    assert_eq!(capped.content.len(), 2);
    assert_eq!(capped.content[1], image);
    let spill_path = spill.full_output_path.clone().expect("spill path");
    std::fs::remove_file(encode_node_utf8(&spill_path)).expect("remove spill");

    for details in [
        JsValue::Array(vec![JsValue::String("alpha".into()), JsValue::String("omega".into())]),
        JsValue::Number(42.0),
        JsValue::Bool(true),
    ] {
        let mut result = AgentToolResult::text_without_details("y".repeat(12_000));
        result.details = Some(details.clone());
        let mut spill = ToolOutputSpill::default();
        let capped = cap_tool_result_output(result, &mut spill).expect("cap non-object details");
        assert_eq!(capped.details, Some(details));
        let path = spill.full_output_path.expect("spill path");
        std::fs::remove_file(encode_node_utf8(&path)).expect("remove spill");
    }
}

#[tokio::test]
async fn ignores_progress_updates_after_the_tool_returns() {
    let callback = Arc::new(Mutex::new(None));
    let inner = Arc::new(RetainedUpdateTool {
        parameters: serde_json::json!({"type": "object"}),
        result: AgentToolResult::text_without_details(format!("{}final", "x".repeat(12_000))),
        callback: Arc::clone(&callback),
    });
    let tool = wrap_agent_tool(inner);
    let forwarded = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&forwarded);
    let on_update: AgentToolUpdateCallback = Arc::new(move |result| {
        captured.lock().expect("forwarded updates").push(result);
        Ok(())
    });
    let result = tool
        .execute("late-update".into(), json!({}), None, on_update, None)
        .await
        .expect("wrapped result");
    let spill_path = result.details.as_ref().expect("details")["fullOutputPath"]
        .as_string()
        .expect("path")
        .clone();
    let full_output = format!("{}final", "x".repeat(12_000));
    assert_eq!(
        std::fs::read_to_string(encode_node_utf8(&spill_path)).unwrap(),
        full_output
    );

    callback
        .lock()
        .expect("callback lock")
        .as_ref()
        .expect("saved callback")(AgentToolResult::text_without_details(format!(
        "{}late",
        "y".repeat(12_000)
    )))
    .expect("ignored callback succeeds");

    assert!(forwarded.lock().expect("forwarded updates").is_empty());
    assert_eq!(
        std::fs::read_to_string(encode_node_utf8(&spill_path)).unwrap(),
        full_output
    );
    std::fs::remove_file(encode_node_utf8(&spill_path)).expect("remove spill");
}

#[tokio::test]
async fn definition_wrapper_ignores_updates_after_the_tool_returns() {
    let retained = Arc::new(Mutex::new(None));
    let retained_for_definition = Arc::clone(&retained);
    let result = AgentToolResult::text_without_details(format!("{}final", "x".repeat(12_000)));
    let definition = ToolDefinition {
        name: "late_definition".to_owned(),
        label: "late definition".into(),
        description: "retains its update callback".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: serde_json::json!({"type": "object"}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |_, _, _, on_update, _| {
            if let Some(on_update) = on_update {
                *retained_for_definition.lock().expect("retained callback") = Some(on_update);
            }
            let result = result.clone();
            Box::pin(async move { Ok(result) })
        }),
        render_call: None,
        render_result: None,
    };
    let tool = wrap_definition(definition, None);
    let forwarded = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&forwarded);
    let on_update: AgentToolUpdateCallback = Arc::new(move |result| {
        capture.lock().expect("forwarded updates").push(result);
        Ok(())
    });
    let final_result = tool
        .execute("late-definition".into(), json!({}), None, on_update, None)
        .await
        .expect("definition result");
    let spill_path = final_result.details.as_ref().expect("details")["fullOutputPath"]
        .as_string()
        .expect("spill path")
        .clone();
    let full_output = format!("{}final", "x".repeat(12_000));
    assert_eq!(
        std::fs::read_to_string(encode_node_utf8(&spill_path)).unwrap(),
        full_output
    );

    retained
        .lock()
        .expect("retained callback")
        .as_ref()
        .expect("saved update callback")(AgentToolResult::text_without_details(format!(
        "{}late",
        "y".repeat(12_000)
    )))
    .expect("ignored callback succeeds");

    assert!(forwarded.lock().expect("forwarded updates").is_empty());
    assert_eq!(
        std::fs::read_to_string(encode_node_utf8(&spill_path)).unwrap(),
        full_output
    );
    std::fs::remove_file(encode_node_utf8(&spill_path)).expect("remove spill");
}

#[test]
fn existing_output_details_are_never_recapped() {
    let lines = (0..2500).map(|index| format!("line {index}")).collect::<Vec<_>>();
    let mut result = AgentToolResult::text_without_details(lines.join("\n"));
    result.details = Some(json!(json!({"fullOutputPath": "/tmp/existing.log"})));
    let mut spill = ToolOutputSpill::default();
    let capped = cap_tool_result_output(result.clone(), &mut spill).expect("cap result");
    assert_eq!(capped.content, result.content);
    assert_eq!(capped.details, result.details);
    assert!(spill.full_output_path.is_none());
}

#[test]
fn wrapped_tools_cap_partial_updates_and_reuse_one_spill_file() {
    let lines = (0..2500).map(|index| format!("line {index}")).collect::<Vec<_>>();
    let inner: Arc<dyn AgentTool> = Arc::new(StubTool {
        parameters: serde_json::json!({"type": "object"}),
        result: AgentToolResult::text_without_details(lines.join("\n")),
    });
    let tool = wrap_agent_tool(inner);
    assert_eq!(tool.name(), "stub");
    assert_eq!(tool.description(), "stub description");
    assert_eq!(tool.label(), "stub label");

    let updates = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&updates);
    let callback: AgentToolUpdateCallback = Arc::new(move |result| {
        captured.lock().expect("updates lock").push(result);
        Ok(())
    });
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let final_result = runtime
        .block_on(tool.execute("call".to_owned(), json!(json!({})), None, callback, None))
        .expect("tool result");

    let updates = updates.lock().expect("updates lock");
    assert_eq!(updates.len(), 1);
    let update_path = updates[0].details.as_ref().expect("update details")["fullOutputPath"].clone();
    let final_path = final_result.details.as_ref().expect("final details")["fullOutputPath"].clone();
    assert_eq!(update_path, final_path);
    let path = final_path.as_string().expect("path string").to_owned();
    let _ = std::fs::remove_file(encode_node_utf8(&path));
}

#[test]
fn spill_write_failure_returns_the_node_error() {
    let lines = (0..2500).map(|index| format!("line {index}")).collect::<Vec<_>>();
    let path = std::env::temp_dir()
        .join(format!("pi-missing-dir-{}", std::process::id()))
        .join("spill.log");
    let mut spill = ToolOutputSpill {
        full_output_path: Some(path.to_str().expect("utf-8 test path").to_owned().into()),
        ..Default::default()
    };
    let error = cap_tool_result_output(AgentToolResult::text_without_details(lines.join("\n")), &mut spill)
        .expect_err("unwritable spill path must fail");
    assert_eq!(
        error.message,
        format!("ENOENT: no such file or directory, open '{}'", path.display())
    );
}

#[tokio::test]
async fn wrapped_agent_tools_keep_spills_local_to_each_execution() {
    let tool = wrap_agent_tool(Arc::new(StubTool {
        parameters: serde_json::json!({}),
        result: AgentToolResult::text_without_details("line\n".repeat(2500)),
    }));
    let mut paths = Vec::new();
    for _ in 0..2 {
        let result = tool
            .execute("call".into(), json!({}), None, Arc::new(|_| Ok(())), None)
            .await
            .unwrap();
        paths.push(result.details.unwrap()["fullOutputPath"].as_string().unwrap().clone());
    }
    assert_ne!(paths[0], paths[1], "one spill per invocation, not per tool instance");
    for path in &paths {
        std::fs::remove_file(encode_node_utf8(path)).unwrap();
    }
}

#[tokio::test]
async fn wrapped_agent_tools_forward_prepare_execution_failure() {
    let tool = wrap_agent_tool(Arc::new(StubTool {
        parameters: serde_json::json!({}),
        result: AgentToolResult::text_without_details("done"),
    }));
    let error = tool.prepare_execution().expect("prepare hook")("call".into(), None)
        .await
        .expect_err("prepare must be forwarded");
    assert_eq!(error.message, "prepare rejected");
}

#[test]
fn spill_names_use_random_bytes_without_a_uuid_version_nibble() {
    let mut observed = std::collections::BTreeSet::new();
    for _ in 0..32 {
        let mut spill = ToolOutputSpill::default();
        cap_tool_result_output(AgentToolResult::text_without_details("line\n".repeat(2500)), &mut spill).unwrap();
        let path = encode_node_utf8(&spill.full_output_path.unwrap());
        let name = std::path::Path::new(&path).file_name().unwrap().to_str().unwrap();
        let id = name.strip_prefix("pi-tool-").unwrap().strip_suffix(".log").unwrap();
        assert_eq!(id.len(), 16);
        assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        observed.insert(id.as_bytes()[12]);
        std::fs::remove_file(path).unwrap();
    }
    assert!(observed.len() > 1, "randomBytes does not force UUID version bits");
}

#[tokio::test]
async fn default_agent_tool_preparation_does_not_create_context() {
    use pi_coding_agent::core::tools::tool_definition_wrapper::wrap_definition;
    let definition = create_tool_definition_from_agent_tool(Arc::new(PrepareTool {
        parameters: serde_json::json!({}),
    }));
    let tool = wrap_definition(
        definition,
        Some(Arc::new(|| panic!("absent preparation must not invoke ctxFactory"))),
    );
    let result = match tool.prepare_execution() {
        Some(prepare) => prepare("call".into(), None).await.unwrap(),
        None => None,
    };
    assert!(result.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn masks_the_values_in_the_host_file_and_sees_a_change_at_the_next_call() {
    use std::os::unix::fs::PermissionsExt;
    const OLD: &str = "file-old-secret-51c0de77";
    const NEW: &str = "file-new-secret-82beef19";
    assert!(
        std::env::var_os("PI_TEST_GUARD_NESTED").is_some(),
        "needs the isolated state directory of the test runner"
    );
    let state = encode_node_utf8(&pi_coding_agent::config::get_user_state_root().unwrap());
    std::fs::create_dir_all(&state).unwrap();
    let file = std::path::Path::new(&state).join("secret-values");
    let shown = async || {
        let tool = wrap_agent_tool(Arc::new(StubTool {
            parameters: serde_json::json!({}),
            result: AgentToolResult::text(format!("{OLD} {NEW}")),
        }));
        let on_update: AgentToolUpdateCallback = Arc::new(|_| Ok(()));
        let result = tool.execute("call".into(), JsValue::Null, None, on_update, None).await;
        result_text(&result.unwrap()).to_utf8_lossy()
    };
    assert_eq!(shown().await, format!("{OLD} {NEW}"));

    std::fs::write(&file, format!("ROTATED_TOKEN={OLD}\n")).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(shown().await, format!("[secret:ROTATED_TOKEN]** {NEW}"));

    // A second value of the same name, after a line that is not usable.
    std::fs::write(&file, format!("ROTATED_TOKEN={OLD}\nnot usable\nROTATED_TOKEN={NEW}\n")).unwrap();
    assert_eq!(shown().await, "[secret:ROTATED_TOKEN]** [secret:ROTATED_TOKEN]**");
    std::fs::remove_file(&file).unwrap();
}

#[tokio::test]
async fn masks_secret_values_before_the_output_is_cut_and_saved() {
    const SECRET: &str = "wrapper-secret-9d41c07b2e";
    pi_js_compat::process_env::set("WRAPPER_TEST_TOKEN", SECRET);
    // The cut at DEFAULT_MAX_BYTES goes through this value.
    let long_text =
        format!("{SECRET}{}", "x".repeat(DEFAULT_MAX_BYTES * 3)) + SECRET + &"y".repeat(DEFAULT_MAX_BYTES - 9);
    let mut result = AgentToolResult::text(long_text);
    result.details = Some(pi_js_compat::js_json!({"nested": [format!("token {SECRET}")]}));
    let updates = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&updates);
    let tool = wrap_agent_tool(Arc::new(StubTool {
        parameters: serde_json::json!({}),
        result,
    }));
    let on_update: AgentToolUpdateCallback = Arc::new(move |update| {
        seen.lock().unwrap().push(update);
        Ok(())
    });
    let result = tool
        .execute("call".into(), JsValue::Null, None, on_update, None)
        .await
        .unwrap();
    pi_js_compat::process_env::remove("WRAPPER_TEST_TOKEN");

    let details = result.details.clone().unwrap();
    assert_eq!(
        details["nested"][0],
        JsValue::String("token [secret:WRAPPER_TEST_TOKE".into())
    );
    let path = encode_node_utf8(details["fullOutputPath"].as_string().unwrap());
    let saved = std::fs::read_to_string(&path).unwrap();
    assert_eq!(saved.matches("[secret:WRAPPER_TEST_TOKE").count(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let updates = updates.lock().unwrap();
    for shown in updates.iter().chain([&result]) {
        let shown = result_text(shown).to_utf8_lossy();
        assert!(
            !shown.contains("9d41c07b2e"),
            "a part of the value stayed after the cut"
        );
    }
    assert!(!saved.contains(SECRET));
}
