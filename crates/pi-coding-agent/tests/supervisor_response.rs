use std::sync::Arc;

use pi_coding_agent::core::extensions::types::{ToolRenderContext, ToolRenderResultOptions, ToolRenderState};
use pi_coding_agent::core::runtime_message_markers::{
    RuntimeMessageMarker, is_duplicate_turn_assistant_message, is_duplicate_turn_guard_message,
};
use pi_coding_agent::modes::interactive::theme::{Theme, set_theme_instance};
use pi_coding_agent::supervisor::response_tool::{
    create_supervisor_response_tool, format_supervisor_response, supervisor_response_parameters,
};
use pi_coding_agent::utils::ansi::strip_ansi;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};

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

fn dark_theme() -> Arc<Theme> {
    let theme = crate::render_theme::dark_theme();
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
fn supervisor_response_schema_excludes_goal_rewrites() {
    let schema = supervisor_response_parameters();
    let fields = schema["properties"].as_object().unwrap();
    let kinds = fields["kind"]["anyOf"].as_array().unwrap();
    assert!(!kinds.iter().any(|kind| kind["const"] == "set"));
    assert!(!fields.contains_key("objective"));
}

#[test]
fn supervisor_response_rendering_trims_text_fields_and_skips_an_empty_kind_like_frozen() {
    let theme = dark_theme();
    let advisory = json!({"kind":"advisory","answer":"\n  Use the existing API.\n","reason":" \t"});
    assert_eq!(
        visible_response(&advisory, &theme),
        "supervisor_response advisory\nUse the existing API."
    );
    let no_kind = json!({"kind":"","instructions":"  Ship it  "});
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
    assert!(
        empty_result
            .borrow_mut()
            .render(120)
            .iter()
            .all(pi_js_compat::js_json::JsString::is_empty)
    );
}
