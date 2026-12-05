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

#[test]
fn gap_interactive_hidden_results_keep_renderer_state_current() {
    let _theme = install_theme();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut definition = erring_definition();
    let observed = calls.clone();
    definition.render_result = Some(Arc::new(move |result, _, _, _| {
        observed.fetch_add(1, Ordering::SeqCst);
        let TextOrImageContent::Text(text) = &result.content[0] else {
            panic!("expected text")
        };
        Ok(Rc::new(RefCell::new(Text::new(text.text.clone(), 0, 0))))
    }));
    let component = ToolExecutionComponent::new(
        "erring_tool",
        "hidden",
        JsValue::from(json!({})),
        ToolExecutionOptions {
            hide_output: Some(true),
            ..Default::default()
        },
        Some(definition),
        Arc::new(|| {}),
        "/repo",
    );
    let mut component = component.borrow_mut();
    for text in ["partial output", "latest output"] {
        component.update_result(
            ToolExecutionResult {
                content: vec![TextOrImageContent::Text(TextContent::new(text.to_owned()))],
                details: None,
                is_error: false,
            },
            true,
            None,
        );
        let frame = plain(&component.render(80));
        assert!(frame.contains("erring_tool"), "{frame:?}");
        assert!(!frame.contains(text), "{frame:?}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    component.set_hide_output(false);
    let frame = plain(&component.render(80));
    assert!(frame.contains("latest output"), "{frame:?}");
    assert!(!frame.contains("partial output"), "{frame:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn gap_interactive_tool_rows_request_no_periodic_render() {
    use pi_coding_agent::modes::interactive::components::tool_execution::ToolExecutionStartOptions;
    let _theme = install_theme();
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    tokio::task::LocalSet::new()
        .run_until(async {
            let component = ToolExecutionComponent::new(
                "erring_tool",
                "timer",
                JsValue::from(json!({})),
                ToolExecutionOptions::default(),
                Some(erring_definition()),
                Arc::new(move || {
                    observed.fetch_add(1, Ordering::SeqCst);
                }),
                "/repo",
            );
            component.borrow_mut().mark_execution_started(
                0.0,
                ToolExecutionStartOptions {
                    show_live_elapsed: true,
                },
            );
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            tokio::time::advance(std::time::Duration::from_secs(60)).await;
            tokio::task::yield_now().await;
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            component.borrow_mut().set_args_complete();
            assert_eq!(requests.load(Ordering::SeqCst), 2);
        })
        .await;
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aTl0AAAAASUVORK5CYII=";
const GIF: &str = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

fn image_result(data: &str, mime_type: &str) -> ToolExecutionResult {
    ToolExecutionResult {
        content: vec![TextOrImageContent::Image(pi_ai::types::ImageContent::new(
            data, mime_type,
        ))],
        details: None,
        is_error: false,
    }
}

fn kitty_images() {
    pi_tui::set_capabilities(pi_tui::TerminalCapabilities {
        images: Some(pi_tui::ImageProtocol::Kitty),
        true_color: true,
        hyperlinks: false,
    });
    pi_tui::terminal_image::set_cell_dimensions(pi_tui::terminal_image::CellDimensions {
        width_px: 8,
        height_px: 16,
    });
}

fn kitty_row(component: &mut ToolExecutionComponent, width: usize) -> Option<JsString> {
    component
        .render(width)
        .into_iter()
        .find(|line| line.starts_with("\x1b_G"))
}

#[test]
fn gap_interactive_image_width_options_reach_kitty_protocol() {
    let _theme = install_theme();
    kitty_images();
    for (width, columns) in [(1.5, Some("c=1,")), (f64::INFINITY, Some("c=18,")), (f64::NAN, None)] {
        let component = ToolExecutionComponent::new(
            "erring_tool",
            "png",
            JsValue::from(json!({})),
            ToolExecutionOptions {
                image_width_cells: Some(width),
                show_images: Some(true),
                ..Default::default()
            },
            Some(erring_definition()),
            Arc::new(|| {}),
            "/repo",
        );
        let mut component = component.borrow_mut();
        component.update_result(image_result(PNG, "image/png"), true, None);
        let line = kitty_row(&mut component, 20).expect("PNG inline image");
        match columns {
            Some(columns) => assert!(line.contains(columns), "{line:?}"),
            None => assert!(!line.contains("c=") && !line.contains("r="), "{line:?}"),
        }
        assert!(line.contains(PNG));
    }
}

#[tokio::test(start_paused = true)]
async fn gap_interactive_kitty_async_replacement_duplicate_and_removed_row() {
    let _theme = install_theme();
    kitty_images();
    tokio::task::LocalSet::new()
        .run_until(async {
            for (replace, remove, data, expected) in [
                (false, false, GIF, 2),
                (false, true, GIF, 2),
                (true, false, GIF, 0),
                (false, false, "AAAA", 0),
            ] {
                let requests = Arc::new(AtomicUsize::new(0));
                let results = Arc::new(AtomicUsize::new(0));
                let counts = Arc::new(std::sync::Mutex::new(Vec::new()));
                let mut definition = erring_definition();
                let result_count = results.clone();
                definition.render_result = Some(Arc::new(move |_, _, _, _| {
                    result_count.fetch_add(1, Ordering::SeqCst);
                    Ok(Rc::new(RefCell::new(Text::new("rendered", 0, 0))))
                }));
                let observed = requests.clone();
                let observed_results = results.clone();
                let observed_counts = counts.clone();
                let component = ToolExecutionComponent::new(
                    "erring_tool",
                    "gif",
                    JsValue::from(json!({})),
                    ToolExecutionOptions {
                        show_images: Some(true),
                        ..Default::default()
                    },
                    Some(definition),
                    Arc::new(move || {
                        observed_counts
                            .lock()
                            .unwrap()
                            .push(observed_results.load(Ordering::SeqCst));
                        observed.fetch_add(1, Ordering::SeqCst);
                    }),
                    "/repo",
                );
                let weak = Rc::downgrade(&component);
                component
                    .borrow_mut()
                    .update_result(image_result(data, "image/gif"), true, None);
                assert!(kitty_row(&mut component.borrow_mut(), 30).is_none());
                let second = if replace {
                    image_result(PNG, "image/png")
                } else {
                    image_result(data, "image/gif")
                };
                component.borrow_mut().update_result(second, true, None);
                assert_eq!(requests.load(Ordering::SeqCst), 0);
                assert_eq!(results.load(Ordering::SeqCst), 2);
                let mut component = Some(component);
                if remove {
                    component.take();
                    assert!(weak.upgrade().is_some());
                }
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
                assert_eq!(requests.load(Ordering::SeqCst), expected);
                if expected == 2 {
                    assert_eq!(*counts.lock().unwrap(), vec![3, 4]);
                }
                if remove {
                    assert!(weak.upgrade().is_none());
                }
                if let Some(component) = component {
                    let image = kitty_row(&mut component.borrow_mut(), 30);
                    assert_eq!(image.is_some(), expected > 0 || replace);
                    if replace {
                        assert!(image.unwrap().contains(PNG));
                    }
                }
            }
        })
        .await;
}

#[path = "support/env_probe.rs"]
mod clock_probe;

#[test]
fn gap_interactive_tool_completion_clock_full_date_range() {
    let output = clock_probe::run_probe(
        "tool_execution_renderer_errors::completion_clock_child",
        &[("TZ", "UTC".into())],
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("completion_clock_child ... ok"));
}

#[test]
#[ignore = "child probe"]
fn completion_clock_child() {
    if !clock_probe::in_probe() {
        return;
    }
    let _theme = install_theme();
    let component = ToolExecutionComponent::new(
        "erring_tool",
        "clock",
        JsValue::from(json!({})),
        ToolExecutionOptions::default(),
        Some(erring_definition()),
        Arc::new(|| {}),
        "/repo",
    );
    for (timestamp, expected) in [
        (-8.64e15, "00:00:00"),
        (-8.64e15 + 3_661_000.0, "01:01:01"),
        (8.64e15 - 1000.0, "23:59:59"),
        (8.64e15, "00:00:00"),
        (8.64e15 + 1.0, "Invalid Date"),
    ] {
        let mut component = component.borrow_mut();
        component.update_result(
            ToolExecutionResult {
                content: vec![],
                details: None,
                is_error: false,
            },
            false,
            Some(timestamp),
        );
        let frame = plain(&component.render(80));
        assert!(frame.contains(expected), "{timestamp} {frame:?}");
    }
}
