//! `tool-execution.ts` wraps `renderCall`/`renderResult` in `try/catch` and falls
//! back when a renderer throws. Rust renderers return `Result`; an `Err` must take
//! the same fallback path.

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use pi_agent_core::agent::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_coding_agent::core::extensions::types::{
    HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions,
};
use pi_coding_agent::modes::interactive::components::tool_execution::{
    ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult,
};
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme, set_theme_instance};
use pi_tui::utils::strip_terminal_sequences;
use pi_tui::{Component, Text};
use serde_json::json;

fn install_theme() -> Arc<Theme> {
    let colors: Vec<(JsString, ColorValue)> = REQUIRED_COLORS
        .iter()
        .enumerate()
        .map(|(index, key)| {
            (
                JsString::from(*key),
                ColorValue::Text(JsString::from(format!(
                    "#{:02x}{:02x}{:02x}",
                    index % 256,
                    (index * 3) % 256,
                    (index * 7) % 256
                ))),
            )
        })
        .collect();
    let theme = Arc::new(Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).expect("test theme"));
    set_theme_instance(theme.clone());
    theme
}

fn erring_definition() -> ToolDefinition {
    ToolDefinition {
        name: "erring_tool".to_owned(),
        label: "Erring tool".into(),
        description: "Renderer failures".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type": "object"}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(|_tool_call_id, _params, _signal, _on_update, _context| {
            Box::pin(async {
                Ok(AgentToolResult {
                    content: vec![],
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        render_call: Some(Arc::new(|_args, _theme, _context| {
            Err(HandlerError::new("call renderer failed"))
        })),
        render_result: Some(Arc::new(
            |_result: &AgentToolResult,
             _options: &ToolRenderResultOptions,
             _theme: &Theme,
             _context: &ToolRenderContext| { Err(HandlerError::new("result renderer failed")) },
        )),
    }
}

fn plain(lines: &[JsString]) -> JsString {
    JsString::join(lines.iter().map(strip_terminal_sequences), "\n")
}

#[test]
fn failing_call_and_result_renderers_use_the_typescript_fallbacks() {
    let _theme = install_theme();
    let component = ToolExecutionComponent::new(
        "erring_tool",
        "call-1",
        JsValue::from(json!({"value": 1})),
        ToolExecutionOptions::default(),
        Some(erring_definition()),
        Arc::new(|| {}),
        "/repo",
    );
    let mut component = component.borrow_mut();

    let call_text = plain(&component.render(80));
    assert_eq!(call_text.trim(), "erring_tool");
    assert!(!call_text.contains("call renderer failed"), "{call_text:?}");

    component.update_result(
        ToolExecutionResult {
            content: vec![TextOrImageContent::Text(TextContent::new("result output".to_owned()))],
            details: None,
            is_error: false,
        },
        false,
        None,
    );
    let result_text = plain(&component.render(80));
    assert!(result_text.contains("erring_tool"), "{result_text:?}");
    assert!(result_text.contains("result output"), "{result_text:?}");
    assert!(!result_text.contains("result renderer failed"), "{result_text:?}");
}

#[test]
fn failed_result_renderer_does_not_pass_fallback_as_last_component() {
    let _theme = install_theme();
    let mut definition = erring_definition();
    let calls = Arc::new(AtomicUsize::new(0));
    let renderer_calls = Arc::clone(&calls);
    definition.render_result = Some(Arc::new(move |_result, _options, _theme, context| {
        let call = renderer_calls.fetch_add(1, Ordering::SeqCst);
        if call == 1 || (call == 2 && context.last_component.is_some()) {
            return Err(HandlerError::new("result renderer failed"));
        }
        let text = if call == 0 {
            "Summary: first"
        } else {
            "Summary: finished"
        };
        let component: pi_tui::tui::ComponentRef = Rc::new(RefCell::new(Text::new(text, 0, 0)));
        Ok(component)
    }));
    let component = ToolExecutionComponent::new(
        "erring_tool",
        "call-recovered",
        JsValue::from(json!({})),
        ToolExecutionOptions::default(),
        Some(definition),
        Arc::new(|| {}),
        "/repo",
    );
    let mut component = component.borrow_mut();
    let progress = ToolExecutionResult {
        content: vec![TextOrImageContent::Text(TextContent::new("progress".to_owned()))],
        details: None,
        is_error: false,
    };
    component.update_result(progress.clone(), true, None);
    component.update_result(progress.clone(), true, None);
    component.update_result(progress, false, None);

    let rendered = plain(&component.render(80));
    assert!(rendered.contains("Summary: finished"), "{rendered:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}
