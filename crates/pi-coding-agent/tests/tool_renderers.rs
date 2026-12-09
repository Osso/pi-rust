use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::sync::Arc;

use pi_coding_agent::core::extensions::types::ToolRenderContext;
use pi_coding_agent::core::tools::bash::{
    BashToolOptions, create_bash_tool_definition, render_call as bash_render_call,
};
use pi_coding_agent::core::tools::code_index::{
    CodeIndexToolOptions, create_outline_tool_definition, create_references_tool_definition,
    create_symbol_tool_definition,
};
use pi_coding_agent::core::tools::edit::{
    EditToolOptions, create_edit_tool_definition, render_call as edit_render_call,
};
use pi_coding_agent::core::tools::find::{FindToolOptions, create_find_tool_definition};
use pi_coding_agent::core::tools::grep::{GrepToolOptions, create_grep_tool_definition};
use pi_coding_agent::core::tools::ls::{LsToolOptions, create_ls_tool_definition};
use pi_coding_agent::core::tools::read::{ReadToolOptions, create_read_tool_definition};
use pi_coding_agent::core::tools::write::{WriteToolOptions, create_write_tool_definition};
use serde_json::json;

fn dark_theme() -> std::sync::Arc<pi_coding_agent::modes::interactive::theme::Theme> {
    use pi_coding_agent::modes::interactive::theme::{ColorMode, load_theme_from_path, set_theme_instance};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    let theme = std::sync::Arc::new(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
            Some(ColorMode::Truecolor),
        )
        .expect("built-in dark theme"),
    );
    set_theme_instance(std::sync::Arc::clone(&theme));
    theme
}

fn tool_title(text: &str) -> String {
    format!("\x1b[38;2;212;212;212m{text}\x1b[39m")
}

fn tool_output(text: &str) -> String {
    format!("\x1b[38;2;128;128;128m{text}\x1b[39m")
}

fn muted(text: &str) -> String {
    format!("\x1b[38;2;128;128;128m{text}\x1b[39m")
}

fn error(text: &str) -> String {
    format!("\x1b[38;2;204;102;102m{text}\x1b[39m")
}

/// Chalk level is plain when stdout is not a TTY, matching the oracle subprocess.
fn bold(text: &str) -> String {
    text.to_owned()
}

fn context() -> ToolRenderContext {
    ToolRenderContext {
        args: pi_js_compat::js_json!({}),
        tool_call_id: "call".to_owned(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: pi_coding_agent::core::extensions::types::ToolRenderState::new(),
        cwd: JsString::from("/repo"),
        execution_started: false,
        args_complete: true,
        is_partial: false,
        expanded: true,
        show_images: true,
        is_error: false,
    }
}

#[test]
fn bash_render_call_formats_command_and_timeout() {
    let theme = dark_theme();
    let component = bash_render_call(
        &JsValue::from(json!({"command": "echo hi", "timeout": 5})),
        &theme,
        &context(),
    )
    .expect("bash renderer");
    let lines = component.borrow_mut().render(80);
    assert_eq!(
        lines[0].trim_end(),
        tool_title(&bold("$ echo hi")) + &muted(" (timeout 5s)")
    );

    let component =
        bash_render_call(&JsValue::from(json!({"command": ""})), &theme, &context()).expect("bash renderer");
    let lines = component.borrow_mut().render(80);
    assert_eq!(
        lines[0].trim_end(),
        tool_title(&bold(&format!("$ {}", tool_output("..."))))
    );

    let component =
        bash_render_call(&JsValue::from(json!({"command": null})), &theme, &context()).expect("bash renderer");
    let lines = component.borrow_mut().render(80);
    assert_eq!(
        lines[0].trim_end(),
        tool_title(&bold(&format!("$ {}", tool_output("..."))))
    );

    let component =
        bash_render_call(&JsValue::from(json!({"command": 42})), &theme, &context()).expect("bash renderer");
    let lines = component.borrow_mut().render(80);
    assert_eq!(
        lines[0].trim_end(),
        tool_title(&bold(&format!("$ {}", error("[invalid arg]"))))
    );
}

#[test]
fn tool_definitions_expose_renderers() {
    let definitions = vec![
        create_read_tool_definition("/repo", ReadToolOptions::default()),
        create_write_tool_definition("/repo", WriteToolOptions::default()),
        create_edit_tool_definition("/repo", EditToolOptions::default()),
        create_ls_tool_definition("/repo", LsToolOptions::default()),
        create_grep_tool_definition("/repo", GrepToolOptions::default()),
        create_find_tool_definition("/repo", FindToolOptions::default()),
        create_outline_tool_definition("/repo", CodeIndexToolOptions::default()),
        create_symbol_tool_definition("/repo", CodeIndexToolOptions::default()),
        create_references_tool_definition("/repo", CodeIndexToolOptions::default()),
        create_bash_tool_definition("/repo", BashToolOptions::default()),
    ];
    for definition in definitions {
        assert!(definition.render_call.is_some(), "{}", definition.name);
        assert!(definition.render_result.is_some(), "{}", definition.name);
    }
}

/// Frozen `formatEditCall`: an edit call without a path shows `...`, not `[invalid arg]`.
#[test]
fn edit_render_call_without_path_shows_placeholder() {
    let theme = dark_theme();
    let args = JsValue::from(json!({"edits": [{"oldText": "a", "newText": "b"}]}));
    let component = edit_render_call(&args, &theme, &context()).expect("edit renderer");
    let lines = component.borrow_mut().render(80);
    let title = format!(" {} {} ", tool_title(&bold("edit")), tool_output("..."));
    assert!(lines[0].to_utf8_lossy().contains(&title), "{:?}", lines[0]);

    let args = JsValue::from(json!({"path": 42}));
    let component = edit_render_call(&args, &theme, &context()).expect("edit renderer");
    let lines = component.borrow_mut().render(80);
    let title = format!(" {} {} ", tool_title(&bold("edit")), error("[invalid arg]"));
    assert!(lines[0].to_utf8_lossy().contains(&title), "{:?}", lines[0]);
}

fn find_display_lines(component: &pi_tui::tui::ComponentRef) -> Vec<JsString> {
    component
        .borrow_mut()
        .render(100)
        .iter()
        .map(|line| pi_coding_agent::utils::ansi::strip_ansi(line).trim_end())
        .collect()
}

fn find_render_result(value: JsValue) -> pi_agent_core::agent::AgentToolResult {
    pi_js_compat::js_json::from_value(&value).unwrap()
}

#[test]
fn find_renderer_reuses_call_component_and_recovers_from_incompatible_prior() {
    use pi_coding_agent::core::tools::find::render_call;
    let theme = dark_theme();
    let mut ctx = context();
    let first = render_call(&pi_js_compat::js_json!({"pattern":"*.rs","limit":3}), &theme, &ctx).unwrap();
    assert_eq!(find_display_lines(&first), ["find *.rs in . (limit 3)"]);
    ctx.last_component = Some(first.clone());
    let second = render_call(&pi_js_compat::js_json!({"pattern":"*.txt","limit":2}), &theme, &ctx).unwrap();
    assert!(std::rc::Rc::ptr_eq(&first, &second));
    assert_eq!(find_display_lines(&second), ["find *.txt in . (limit 2)"]);
    ctx.last_component = Some(std::rc::Rc::new(std::cell::RefCell::new(pi_tui::Container::new())));
    let error = render_call(&pi_js_compat::js_json!({"pattern":"*.png"}), &theme, &ctx)
        .err()
        .unwrap();
    assert_find_wrong_component_error(&error);
    assert_eq!(find_display_lines(&first), ["find *.txt in . (limit 2)"]);
    ctx.last_component = Some(first.clone());
    let recovered = render_call(&pi_js_compat::js_json!({"pattern":"*.md"}), &theme, &ctx).unwrap();
    assert!(std::rc::Rc::ptr_eq(&first, &recovered));
    assert_eq!(find_display_lines(&recovered), ["find *.md in ."]);
}

fn assert_find_wrong_component_error(error: &pi_coding_agent::core::extensions::types::HandlerError) {
    let source = std::error::Error::source(error).unwrap();
    let source = source
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .unwrap();
    assert_eq!(source.name, "TypeError");
    assert_eq!(error.message, "text.setText is not a function");
    assert_eq!(source.message, "text.setText is not a function");
}

#[test]
fn find_renderer_reuses_result_for_collapsed_and_expanded_output() {
    use pi_coding_agent::core::extensions::types::ToolRenderResultOptions;
    use pi_coding_agent::core::keybindings::keybindings;
    use pi_coding_agent::core::tools::find::render_result;
    pi_tui::set_keybindings(pi_tui::KeybindingsManager::new(keybindings(), Vec::new()));
    let theme = dark_theme();
    let mut ctx = context();
    let value = find_render_result(pi_js_compat::js_json!({"content":[{"type":"text","text":"line\n".repeat(22)}]}));
    let collapsed = ToolRenderResultOptions {
        expanded: false,
        is_partial: false,
    };
    let first = render_result(&value, &collapsed, &theme, &ctx).unwrap();
    let lines = find_display_lines(&first);
    assert_eq!(lines.len(), 22);
    assert_eq!(lines[0], "");
    assert_eq!(lines[1..21], vec![JsString::from("line"); 20]);
    assert_eq!(lines[21], "... (2 more lines, ctrl+o to expand)");
    ctx.last_component = Some(first.clone());
    let expanded = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let second = render_result(&value, &expanded, &theme, &ctx).unwrap();
    assert!(std::rc::Rc::ptr_eq(&first, &second));
    let lines = find_display_lines(&second);
    assert_eq!(lines.len(), 23);
    assert_eq!(lines[0], "");
    assert_eq!(lines[1..], vec![JsString::from("line"); 22]);
    ctx.last_component = Some(std::rc::Rc::new(std::cell::RefCell::new(pi_tui::Container::new())));
    let error = render_result(&value, &collapsed, &theme, &ctx).err().unwrap();
    assert_find_wrong_component_error(&error);
    assert_eq!(find_display_lines(&first), lines);
    ctx.last_component = Some(first.clone());
    let recovered = render_result(&value, &collapsed, &theme, &ctx).unwrap();
    assert!(std::rc::Rc::ptr_eq(&first, &recovered));
    assert_eq!(
        find_display_lines(&recovered)[21],
        "... (2 more lines, ctrl+o to expand)"
    );
}

#[test]
fn find_renderer_preserves_image_fallback_and_lossless_text_and_warning_order() {
    use pi_coding_agent::core::extensions::types::ToolRenderResultOptions;
    use pi_coding_agent::core::tools::find::render_result;
    use pi_coding_agent::core::tools::truncate::{TruncationOptions, truncate_head};
    let theme = dark_theme();
    let mut ctx = context();
    ctx.show_images = false;
    let raw = JsString::from("raw-") + JsString::from_utf16(vec![0xd800]);
    let mut result = find_render_result(
        pi_js_compat::js_json!({"content":[{"type":"image","data":"AA==","mimeType":"image/png"},{"type":"text","text":raw}]}),
    );
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let component = render_result(&result, &options, &theme, &ctx).unwrap();
    assert_eq!(
        find_display_lines(&component),
        [JsString::from(""), raw.clone(), "[Image: [image/png]]".into()]
    );
    let truncation = truncate_head(JsString::from("x".repeat(12000)), TruncationOptions::default());
    result.details = Some(pi_js_compat::js_json!({"resultLimitReached":2,"truncation":truncation}));
    let component = render_result(&result, &options, &theme, &ctx).unwrap();
    let lines = find_display_lines(&component);
    assert_eq!(
        lines,
        [
            JsString::from(""),
            raw,
            "[Image: [image/png]]".into(),
            "[Truncated: 2 results limit, 10.0KB limit]".into()
        ]
    );
}

/// read-tool.md: the unsupported-model image warning shows on the collapsed
/// card; the hide-tool-output setting still hides it with the rest of the result.
#[test]
fn collapsed_read_card_shows_the_unsupported_image_model_warning() {
    use pi_ai::types::{ImageContent, TextContent, TextOrImageContent};
    use pi_coding_agent::modes::interactive::components::tool_execution::{
        ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult,
    };
    use pi_tui::Component;
    dark_theme();
    let render_card = |hide_output: bool| {
        let component = ToolExecutionComponent::new(
            "read",
            "read-image",
            JsValue::from(json!({"path": "red.png"})),
            ToolExecutionOptions {
                hide_output: Some(hide_output),
                ..Default::default()
            },
            Some(create_read_tool_definition("/repo", ReadToolOptions::default())),
            Arc::new(|| {}),
            JsString::from("/repo"),
        );
        let mut component = component.borrow_mut();
        component.update_result(
            ToolExecutionResult {
                content: vec![
                    TextOrImageContent::Text(TextContent::new("Read image file [image/png]")),
                    TextOrImageContent::Image(ImageContent::new("iVBORw0KGgo=", "image/png")),
                ],
                details: Some(JsValue::from(json!({"imageUnsupportedByModel": "text-only"}))),
                is_error: false,
            },
            false,
            None,
        );
        JsString::join(
            component
                .render(80)
                .iter()
                .map(pi_coding_agent::utils::ansi::strip_ansi),
            "\n",
        )
        .to_utf8_lossy()
    };
    let warning = "[text-only does not support images; it saw a placeholder instead]";
    let visible = render_card(false);
    assert!(visible.contains("read red.png"), "{visible}");
    assert!(visible.contains(warning), "{visible}");
    let hidden = render_card(true);
    assert!(hidden.contains("read red.png"), "{hidden}");
    assert!(!hidden.contains(warning), "{hidden}");
}
