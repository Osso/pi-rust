use crate::shared_oracle as oracle;

use std::sync::Arc;

use pi_coding_agent::core::extensions::types::{ToolRenderContext, ToolRenderResultOptions, ToolRenderState};
use pi_coding_agent::core::runtime_message_markers::{
    RuntimeMessageMarker, is_duplicate_turn_assistant_message, is_duplicate_turn_guard_message,
};
use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme, load_theme_from_path, set_theme_instance};
use pi_coding_agent::supervisor::response_tool::{
    SUPERVISOR_RESPONSE_TOOL_NAME, create_supervisor_response_tool, format_supervisor_response,
    supervisor_response_parameters, supervisor_response_text,
};
use pi_coding_agent::utils::ansi::strip_ansi;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};

fn marker_name(marker: Option<RuntimeMessageMarker>) -> Option<&'static str> {
    marker.map(RuntimeMessageMarker::as_str)
}

#[test]
fn runtime_message_marker_predicates_match_the_pinned_typescript_source() {
    let mut oracle = oracle::TsOracle::spawn(
        "runtime-message-markers-oracle.ts",
        "packages/coding-agent/src/core/runtime-message-markers.ts",
    );

    for (id, marker) in [
        (28_400, None),
        (28_401, Some(RuntimeMessageMarker::DuplicateTurnAssistant)),
        (28_402, Some(RuntimeMessageMarker::DuplicateTurnGuard)),
    ] {
        let expected = oracle.request(&json!({
            "id": id,
            "operation": "predicates",
            "marker": marker_name(marker),
        }));
        let actual = json!({
            "id": id,
            "ok": true,
            "output": {
                "stored": Value::Null,
                "assistant": is_duplicate_turn_assistant_message(None, marker),
                "guard": is_duplicate_turn_guard_message(None, marker),
            },
        });
        assert_eq!(expected, actual, "marker: {marker:?}");
    }
}

#[test]
fn runtime_message_marker_literals_match_the_source() {
    assert_eq!(
        RuntimeMessageMarker::DuplicateTurnAssistant.as_str(),
        "duplicate_turn_assistant"
    );
    assert_eq!(
        RuntimeMessageMarker::DuplicateTurnGuard.as_str(),
        "duplicate_turn_guard"
    );
}

#[test]
fn stored_markers_are_honored_like_the_source_weak_map_lookup() {
    assert!(is_duplicate_turn_assistant_message(
        Some(RuntimeMessageMarker::DuplicateTurnAssistant),
        None
    ));
    assert!(!is_duplicate_turn_guard_message(
        Some(RuntimeMessageMarker::DuplicateTurnAssistant),
        None
    ));
    assert!(is_duplicate_turn_guard_message(
        Some(RuntimeMessageMarker::DuplicateTurnGuard),
        None
    ));
    assert!(!is_duplicate_turn_assistant_message(
        Some(RuntimeMessageMarker::DuplicateTurnGuard),
        None
    ));
}

#[test]
fn supervisor_response_metadata_matches_the_pinned_typescript_source() {
    let mut oracle = oracle::TsOracle::spawn(
        "supervisor-response-tool-oracle.ts",
        "packages/coding-agent/src/supervisor/response-tool.ts",
    );
    let expected = oracle.request(&json!({"id": 28_410, "operation": "metadata"}));

    let tool = create_supervisor_response_tool();
    let actual = json!({
        "id": 28_410,
        "ok": true,
        "output": {
            "constantName": SUPERVISOR_RESPONSE_TOOL_NAME,
            "name": tool.name,
            "label": tool.label,
            "description": tool.description,
            "promptSnippet": tool.prompt_snippet,
            "promptGuidelines": tool.prompt_guidelines,
            "parameters": supervisor_response_parameters(),
            "executionMode": tool.execution_mode.map(|mode| mode.as_str()),
        },
    });
    assert_eq!(expected, actual);
}

#[test]
fn supervisor_response_text_and_result_shape_match_the_pinned_typescript_source() {
    let mut oracle = oracle::TsOracle::spawn(
        "supervisor-response-tool-oracle.ts",
        "packages/coding-agent/src/supervisor/response-tool.ts",
    );

    let cases: Vec<(u64, Value)> = vec![
        (28_420, json!({"kind": "approve"})),
        (28_421, json!({"kind": "reject", "reason": "nope"})),
        (28_422, json!({"kind": "advisory", "answer": "  keep going  "})),
        (28_423, json!({"kind": "advisory", "answer": "   "})),
        (28_424, json!({"kind": "advisory"})),
        (28_425, json!({"kind": "set", "objective": "ship it"})),
        (28_426, json!({"kind": "error", "instructions": "fix the build"})),
    ];

    for (id, params) in cases {
        let expected = oracle.request(&json!({"id": id, "operation": "execute", "params": params}));
        let output = &expected["output"];
        let text = output["content"][0]["text"].as_string().expect("oracle text content");
        assert_eq!(*text, supervisor_response_text(&params), "params: {params:?}");
        assert_eq!(output["details"], params, "details: {params:?}");
        assert_eq!(output["terminate"], json!(true));
        assert_eq!(expected["ok"], json!(true));
    }
}

fn dark_theme() -> Arc<Theme> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    let theme = Arc::new(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("theme path is UTF-8")),
            Some(ColorMode::Truecolor),
        )
        .expect("built-in dark theme"),
    );
    set_theme_instance(Arc::clone(&theme));
    theme
}

fn render_context(args: Value) -> ToolRenderContext {
    ToolRenderContext {
        args,
        tool_call_id: "supervisor-response-render".to_owned(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: JsString::from("/repo"),
        execution_started: false,
        args_complete: true,
        is_partial: false,
        expanded: false,
        show_images: true,
        is_error: false,
    }
}

fn visible_response(params: &Value, theme: &Theme) -> String {
    let formatted = format_supervisor_response(params, theme);
    strip_ansi(&formatted)
        .to_utf8()
        .expect("rendered response text is UTF-8")
}

#[test]
fn supervisor_response_rendering_trims_text_fields_and_skips_an_empty_kind_like_frozen() {
    let theme = dark_theme();
    let advisory = json!({"kind":"advisory","answer":"\n  Use the existing API.\n","reason":" \t"});
    assert_eq!(
        visible_response(&advisory, &theme),
        "supervisor_response advisory\nUse the existing API."
    );
    let no_kind = json!({"kind":"","objective":"  Ship it  "});
    assert_eq!(visible_response(&no_kind, &theme), "supervisor_response\nShip it");
}

#[test]
fn supervisor_response_rendering_shows_the_decision_and_hides_answer_reasons() {
    let theme = dark_theme();
    let continue_args = json!({
        "kind":"continue",
        "reason":"The goal still has open items.",
        "instructions":"Finish the shapeTrace removal and commit it."
    });
    assert_eq!(
        visible_response(&continue_args, &theme),
        "supervisor_response continue\nThe goal still has open items.\nFinish the shapeTrace removal and commit it."
    );

    let answer_args = json!({
        "kind":"answer",
        "reason":"Both questions have evidence.",
        "answers":{
            "Which tag?":{"answer":"Compact tag","reason":"User chose it earlier."},
            "Which runner?":{"answer":"vitest","reason":"The repo uses it."}
        }
    });
    let rendered = visible_response(&answer_args, &theme);
    assert_eq!(rendered, "supervisor_response answer\n→ Compact tag\n→ vitest");
    for omitted in ["Which tag?", "User chose it earlier.", "Both questions have evidence."] {
        assert!(!rendered.contains(omitted));
    }

    let advisory_args = json!({"kind":"advisory","answer":"Delete the stale entry."});
    let advisory = visible_response(&advisory_args, &theme);
    assert_eq!(advisory.matches("Delete the stale entry.").count(), 1);

    let tool = create_supervisor_response_tool();
    let call = tool.render_call.as_ref().expect("response call renderer")(
        &continue_args,
        &theme,
        &render_context(continue_args.clone()),
    )
    .expect("rendered call");
    let rendered_call = call
        .borrow_mut()
        .render(120)
        .iter()
        .map(|line| strip_ansi(line).to_utf8().expect("call text is UTF-8"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered_call.contains("supervisor_response continue"));
    assert!(rendered_call.contains("Finish the shapeTrace removal and commit it."));

    let result = pi_agent_core::agent::AgentToolResult {
        content: Vec::new(),
        details: None,
        is_error: None,
        terminate: None,
    };
    let empty_result = tool.render_result.as_ref().expect("response result renderer")(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &render_context(advisory_args),
    )
    .expect("rendered result");
    assert!(empty_result.borrow_mut().render(120).iter().all(|line| line.is_empty()));
}
