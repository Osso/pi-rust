//! Behavioral tests for the edit on-disk preview and Bash result timing,
//! both of which keep mutable state across `renderCall`/`renderResult` calls.

pub use crate::shared_render_owner as render_owner;

use pi_agent_core::agent::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_coding_agent::core::extensions::types::{ToolRenderContext, ToolRenderResultOptions, ToolRenderState};
use pi_coding_agent::core::tools::bash::{create_bash_tool_definition, render_call as bash_render_call};
use pi_coding_agent::core::tools::edit::{
    create_edit_tool_definition, render_call as edit_render_call, render_result as edit_render_result,
};
use pi_coding_agent::modes::interactive::components::tool_execution::{
    ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult, ToolExecutionStartOptions,
};
use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme, ThemeBg, load_theme_from_path, set_theme_instance};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use pi_tui::Component;
use pi_tui::tui::ComponentRef;
use pi_tui::utils::strip_terminal_sequences;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn theme() -> Arc<Theme> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    let theme = Arc::new(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("utf-8 theme path")),
            Some(ColorMode::Truecolor),
        )
        .expect("built-in dark theme"),
    );
    set_theme_instance(Arc::clone(&theme));
    theme
}

fn context(args: Value, cwd: &str, state: ToolRenderState) -> ToolRenderContext {
    ToolRenderContext {
        args,
        tool_call_id: "preview-call".into(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state,
        cwd: cwd.into(),
        execution_started: false,
        args_complete: true,
        is_partial: false,
        expanded: false,
        show_images: true,
        is_error: false,
    }
}

fn plain(lines: &[JsString]) -> JsString {
    JsString::join(lines.iter().map(strip_terminal_sequences), "\n")
}

fn wait_for_preview(state: &ToolRenderState, owner: &render_owner::RenderOwner) -> Value {
    owner.wait_for(|| state.get().get("preview").is_some());
    state.get()["preview"].clone()
}

fn result(content: impl Into<JsString>, details: Option<Value>, is_error: bool) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(content))],
        details,
        is_error: Some(is_error),
        terminate: None,
    }
}

#[test]
fn edit_call_renders_the_pending_header_then_the_on_disk_preview() {
    let theme = theme();
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("note.txt"), "hello world\n").expect("fixture");
    let state = ToolRenderState::new();
    let owner = render_owner::RenderOwner::new();
    owner.bind(&state);
    let args = json!({"path": "note.txt", "edits": [{"oldText": "hello", "newText": "goodbye"}]});
    let context = context(
        args.clone(),
        temp.path().to_str().expect("utf-8 test path"),
        state.clone(),
    );

    let pending = edit_render_call(&args, &theme, &context).expect("call renderer");
    let pending_lines = pending.borrow_mut().render(80);
    assert_eq!(pending_lines.len(), 1);
    assert_eq!(plain(&pending_lines).trim(), "edit note.txt");
    assert!(
        pending_lines
            .iter()
            .any(|line| line.contains(theme.get_bg_ansi(ThemeBg::ToolPendingBg)))
    );

    let preview = wait_for_preview(&state, &owner);
    let preview_diff = preview["diff"].as_string().expect("diff").to_owned();

    let rendered = edit_render_call(&args, &theme, &context).expect("call renderer");
    let rendered_lines = rendered.borrow_mut().render(80);
    let text = plain(&rendered_lines);
    assert!(text.contains("edit note.txt"), "{text:?}");
    assert!(text.contains("-1 hello world"), "{text:?}");
    assert!(text.contains("+1 goodbye world"), "{text:?}");
    assert!(
        rendered_lines
            .iter()
            .any(|line| line.contains(theme.get_bg_ansi(ThemeBg::ToolSuccessBg)))
    );

    let result = result(
        "Successfully replaced 1 block(s) in note.txt.",
        Some(json!({"diff": preview_diff, "patch": "@@", "firstChangedLine": 1})),
        false,
    );
    let mut result_context = context.clone();
    result_context.call_component = Some(Rc::clone(&rendered));
    let result_component = edit_render_result(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &result_context,
    )
    .expect("result renderer");
    assert!(result_component.borrow_mut().render(80).is_empty());
}

#[test]
fn settled_error_overrides_a_successful_edit_preview_background() {
    let theme = theme();
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("note.txt"), "hello world\n").expect("fixture");
    let state = ToolRenderState::new();
    let owner = render_owner::RenderOwner::new();
    owner.bind(&state);
    let args = json!({"path": "note.txt", "edits": [{"oldText": "hello", "newText": "goodbye"}]});
    let context = context(
        args.clone(),
        temp.path().to_str().expect("utf-8 test path"),
        state.clone(),
    );

    let _ = edit_render_call(&args, &theme, &context).expect("call renderer");
    wait_for_preview(&state, &owner);
    let rendered = edit_render_call(&args, &theme, &context).expect("call renderer");

    let mut error_context = context.clone();
    error_context.call_component = Some(Rc::clone(&rendered));
    error_context.is_error = true;
    let result = result("write failed", None, true);
    edit_render_result(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &error_context,
    )
    .expect("result renderer");

    let settled = edit_render_call(&args, &theme, &context).expect("settled call renderer");
    let lines = settled.borrow_mut().render(80);
    assert!(
        lines
            .iter()
            .any(|line| line.contains(theme.get_bg_ansi(ThemeBg::ToolErrorBg)))
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains(theme.get_bg_ansi(ThemeBg::ToolSuccessBg)))
    );
}

#[test]
fn edit_preview_errors_render_in_the_call_header_and_suppress_duplicate_result_text() {
    let theme = theme();
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("note.txt"), "hello world\n").expect("fixture");
    let state = ToolRenderState::new();
    let owner = render_owner::RenderOwner::new();
    owner.bind(&state);
    let args = json!({"path": "note.txt", "edits": [{"oldText": "missing", "newText": "x"}]});
    let context = context(
        args.clone(),
        temp.path().to_str().expect("utf-8 test path"),
        state.clone(),
    );

    let _ = edit_render_call(&args, &theme, &context).expect("call renderer");
    let preview = wait_for_preview(&state, &owner);
    let preview_error = preview["error"].as_string().expect("error").to_owned();

    let rendered = edit_render_call(&args, &theme, &context).expect("call renderer");
    let rendered_lines = rendered.borrow_mut().render(80);
    let rendered_text = plain(&rendered_lines);
    assert!(
        rendered_text.contains("Could not find the exact text in note.txt."),
        "{rendered_lines:?}"
    );
    assert!(
        rendered_text.contains("including all whitespace and newlines."),
        "{rendered_lines:?}"
    );
    assert!(
        rendered_lines
            .iter()
            .any(|line| line.contains(theme.get_bg_ansi(ThemeBg::ToolErrorBg)))
    );

    let mut error_context = context.clone();
    error_context.is_error = true;
    error_context.call_component = Some(Rc::clone(&rendered));
    let result = result(&preview_error, None, true);
    let result_component = edit_render_result(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &error_context,
    )
    .expect("result renderer");
    assert!(result_component.borrow_mut().render(80).is_empty());
}

#[test]
fn edit_args_change_discards_the_previous_preview() {
    let theme = theme();
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("note.txt"), "hello world\n").expect("fixture");
    let state = ToolRenderState::new();
    let owner = render_owner::RenderOwner::new();
    owner.bind(&state);
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    let first_args = json!({"path": "note.txt", "edits": [{"oldText": "hello", "newText": "goodbye"}]});
    let first_context = context(first_args.clone(), &cwd, state.clone());
    let _ = edit_render_call(&first_args, &theme, &first_context).expect("call renderer");
    wait_for_preview(&state, &owner);

    let second_args = json!({"path": "note.txt", "edits": [{"oldText": "world", "newText": "earth"}]});
    let second_context = context(second_args.clone(), &cwd, state.clone());
    let reset = edit_render_call(&second_args, &theme, &second_context).expect("call renderer");
    let reset_text = plain(&reset.borrow_mut().render(80));
    assert_eq!(reset_text.trim(), "edit note.txt");

    let preview = wait_for_preview(&state, &owner);
    assert!(preview["diff"].as_string().expect("diff").contains("+1 hello earth"));
}

#[test]
fn edit_settled_result_reconstructs_the_preview_without_complete_args() {
    let theme = theme();
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("note.txt"), "hello world\n").expect("fixture");
    let state = ToolRenderState::new();
    let args = json!({"path": "note.txt", "edits": [{"oldText": "hello", "newText": "goodbye"}]});
    let mut context = context(args.clone(), temp.path().to_str().expect("utf-8 test path"), state);
    context.args_complete = false;

    let pending = edit_render_call(&args, &theme, &context).expect("call renderer");
    assert_eq!(plain(&pending.borrow_mut().render(80)).trim(), "edit note.txt");
    let mut result_context = context.clone();
    result_context.call_component = Some(Rc::clone(&pending));

    let diff = "@@ -1,1 +1,1 @@\n-1 hello world\n+1 goodbye world";
    let result = result(
        "Successfully replaced 1 block(s) in note.txt.",
        Some(json!({"diff": diff, "firstChangedLine": 1})),
        false,
    );
    let result_component = edit_render_result(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &result_context,
    )
    .expect("result renderer");
    assert!(result_component.borrow_mut().render(80).is_empty());

    let settled = edit_render_call(&args, &theme, &context).expect("call renderer");
    let text = plain(&settled.borrow_mut().render(80));
    assert!(text.contains("-1 hello world"), "{text:?}");
    assert!(text.contains("+1 goodbye world"), "{text:?}");
}

#[test]
fn edit_call_falls_back_to_path_for_a_null_file_path() {
    let theme = theme();
    let state = ToolRenderState::new();
    let mut context = context(json!({}), "/repo", state);
    context.args_complete = false;

    let args = json!({"file_path": "notes.txt", "edits": [{"oldText": "a", "newText": "b"}]});
    let rendered = edit_render_call(&args, &theme, &context).expect("call renderer");
    assert_eq!(plain(&rendered.borrow_mut().render(80)).trim(), "edit notes.txt");

    let args = json!({"file_path": null, "path": "notes.txt", "edits": [{"oldText": "a", "newText": "b"}]});
    let rendered = edit_render_call(&args, &theme, &context).expect("call renderer");
    assert_eq!(plain(&rendered.borrow_mut().render(80)).trim(), "edit notes.txt");
}

fn visible_lines(component: &ComponentRef) -> Vec<JsString> {
    component
        .borrow_mut()
        .render(100)
        .iter()
        .map(|line| strip_terminal_sequences(line).trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

struct PreviewOwner {
    owner: render_owner::RenderOwner,
    submitted: mpsc::Receiver<()>,
    invalidations: Arc<AtomicUsize>,
}

impl PreviewOwner {
    fn bind(context: &mut ToolRenderContext) -> Self {
        let owner = render_owner::RenderOwner::new();
        let executor = owner.executor();
        let (send, submitted) = mpsc::channel();
        context.state.set_completion_executor(Some(Arc::new(move |completion| {
            executor(completion);
            let _ = send.send(());
        })));
        let invalidations = Arc::new(AtomicUsize::new(0));
        let count = invalidations.clone();
        context.invalidate = Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        Self {
            owner,
            submitted,
            invalidations,
        }
    }

    fn count(&self) -> usize {
        self.invalidations.load(Ordering::SeqCst)
    }

    fn wait_for_io(&self) {
        self.submitted
            .recv_timeout(Duration::from_secs(5))
            .expect("preview IO did not finish");
    }

    fn assert_no_request(&self) {
        assert_eq!(
            self.submitted.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
    }

    fn apply_until(&self, count: usize) {
        self.owner.wait_for(|| self.count() >= count);
        assert_eq!(self.count(), count);
    }
}

#[test]
fn edit_preview_uses_complete_renderable_args_and_invalidates_only_current_requests() {
    let theme = theme();
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    std::fs::write(temp.path().join("note.txt"), "alpha\nbeta\n").unwrap();
    let mut ctx = context(Value::Null, cwd, ToolRenderState::new());
    let owner = PreviewOwner::bind(&mut ctx);
    let obsolete = json!({"path":"note.txt","edits":[{"oldText":"alpha","newText":"obsolete"}]});
    let current = json!({"path":"note.txt","edits":[{"oldText":"alpha","newText":"current","extra":1}]});
    for (complete, args) in [
        (false, obsolete.clone()),
        (true, json!({"path":"note.txt","edits":[{"oldText":7,"newText":"bad"}]})),
    ] {
        ctx.args_complete = complete;
        let call = edit_render_call(&args, &theme, &ctx).unwrap();
        assert_eq!(visible_lines(&call), ["edit note.txt"]);
        owner.assert_no_request();
    }
    edit_render_call(&obsolete, &theme, &ctx).unwrap();
    owner.wait_for_io();
    edit_render_call(&current, &theme, &ctx).unwrap();
    owner.wait_for_io();
    owner.apply_until(1);
    assert_eq!(
        visible_lines(&edit_render_call(&current, &theme, &ctx).unwrap()),
        ["edit note.txt", "-1 alpha", "+1 current", "2 beta"]
    );

    let mut display_only = current.clone();
    display_only
        .as_object_mut()
        .unwrap()
        .insert("file_path".into(), json!("display.txt"));
    let call = edit_render_call(&display_only, &theme, &ctx).unwrap();
    assert_eq!(
        visible_lines(&call),
        ["edit display.txt", "-1 alpha", "+1 current", "2 beta"]
    );
    owner.assert_no_request();

    let reordered = json!({"path":"note.txt","edits":[{"extra":1,"oldText":"alpha","newText":"current"}]});
    assert_eq!(
        visible_lines(&edit_render_call(&reordered, &theme, &ctx).unwrap()),
        ["edit note.txt"]
    );
    owner.wait_for_io();
    owner.apply_until(2);
    let legacy = json!({"file_path":"note.txt","edits":"not an array","oldText":"beta","newText":"legacy"});
    edit_render_call(&legacy, &theme, &ctx).unwrap();
    owner.wait_for_io();
    owner.apply_until(3);
    assert_eq!(
        visible_lines(&edit_render_call(&legacy, &theme, &ctx).unwrap()),
        ["edit note.txt", "1 alpha", "-2 beta", "+2 legacy"]
    );
}

#[test]
fn edit_empty_primary_path_shows_alias_without_requesting_preview() {
    let theme = theme();
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("alias.txt"), "before\n").unwrap();
    let mut ctx = context(Value::Null, temp.path().to_str().unwrap(), ToolRenderState::new());
    let owner = PreviewOwner::bind(&mut ctx);
    let args = json!({"path":"","file_path":"alias.txt","edits":[{"oldText":"before","newText":"after"}]});
    let call = edit_render_call(&args, &theme, &ctx).unwrap();
    assert_eq!(visible_lines(&call), ["edit alias.txt"]);
    owner.assert_no_request();
    assert_eq!(owner.count(), 0);

    let alias_only = json!({"file_path":"alias.txt","edits":[{"oldText":"before","newText":"after"}]});
    edit_render_call(&alias_only, &theme, &ctx).unwrap();
    owner.wait_for_io();
    owner.apply_until(1);
    let call = edit_render_call(&alias_only, &theme, &ctx).unwrap();
    assert_eq!(visible_lines(&call), ["edit alias.txt", "-1 before", "+1 after"]);
}

#[test]
fn edit_preview_completion_waits_for_owner_across_synchronous_call_and_result_renders() {
    let theme = theme();
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("note.txt"), "before\n").unwrap();
    let args = json!({"path":"note.txt","edits":[{"oldText":"before","newText":"after"}]});
    let mut ctx = context(args.clone(), temp.path().to_str().unwrap(), ToolRenderState::new());
    let owner = PreviewOwner::bind(&mut ctx);
    let call = edit_render_call(&args, &theme, &ctx).unwrap();
    owner.wait_for_io();
    assert_eq!(visible_lines(&call), ["edit note.txt"]);
    assert_eq!(owner.count(), 0, "IO completed inside the synchronous render sequence");
    let mut result_ctx = ctx.clone();
    result_ctx.call_component = Some(call.clone());
    let opts = ToolRenderResultOptions {
        expanded: false,
        is_partial: true,
    };
    let rendered = edit_render_result(&result("", None, false), &opts, &theme, &result_ctx).unwrap();
    assert!(rendered.borrow_mut().render(100).is_empty());
    ctx.last_component = Some(call);
    let pending = edit_render_call(&args, &theme, &ctx).unwrap();
    assert_eq!(visible_lines(&pending), ["edit note.txt"]);
    assert_eq!(owner.count(), 0);

    owner.apply_until(1);
    let settled = edit_render_call(&args, &theme, &ctx).unwrap();
    assert_eq!(visible_lines(&settled), ["edit note.txt", "-1 before", "+1 after"]);
}

#[test]
fn edit_result_reuses_the_component_and_clears_stale_diff_and_error_output() {
    let theme = theme();
    let mut ctx = context(json!({"path":"note.txt"}), "/repo", ToolRenderState::new());
    let opts = ToolRenderResultOptions {
        expanded: false,
        is_partial: false,
    };
    let diff = result(
        "not shown",
        Some(json!({"diff":"-1 before\n+1 after","firstChangedLine":1})),
        false,
    );
    let component = edit_render_result(&diff, &opts, &theme, &ctx).unwrap();
    assert_eq!(visible_lines(&component), ["-1 before", "+1 after"]);
    ctx.last_component = Some(component.clone());
    let empty = result("not shown", None, false);
    let cleared = edit_render_result(&empty, &opts, &theme, &ctx).unwrap();
    assert!(Rc::ptr_eq(&component, &cleared));
    assert!(cleared.borrow_mut().render(100).is_empty());

    ctx.call_component = Some(edit_render_call(&ctx.args, &theme, &ctx).unwrap());
    ctx.is_error = true;
    let failed = edit_render_result(&result("disk full", None, true), &opts, &theme, &ctx).unwrap();
    assert!(Rc::ptr_eq(&component, &failed));
    assert_eq!(visible_lines(&failed), ["disk full"]);
    ctx.is_error = false;
    let moved = edit_render_result(&diff, &opts, &theme, &ctx).unwrap();
    assert!(Rc::ptr_eq(&component, &moved));
    assert!(moved.borrow_mut().render(100).is_empty());
    assert_eq!(
        visible_lines(ctx.call_component.as_ref().unwrap()),
        ["edit note.txt", "-1 before", "+1 after"]
    );
}

#[test]
fn bash_renderer_leaves_duration_state_to_the_shared_card() {
    let theme = theme();
    let state = ToolRenderState::new();
    let previous_end = 1234.0;
    state.update(|value| *value = json!({"endedAt": previous_end}));
    let args = json!({"command": "echo hi"});
    let mut context = context(args.clone(), "/repo", state.clone());
    context.execution_started = true;

    bash_render_call(&args, &theme, &context).expect("bash renderer");
    assert!(state.get()["startedAt"].as_f64().is_some(), "startedAt recorded");
    assert_eq!(state.get()["endedAt"].as_f64(), Some(previous_end));

    let partial = pi_coding_agent::core::tools::bash::render_result(
        &result("hi", None, false),
        &ToolRenderResultOptions {
            expanded: true,
            is_partial: true,
        },
        &theme,
        &context,
    )
    .expect("bash renderer");
    let partial_text = plain(&partial.borrow_mut().render(80));
    assert!(!partial_text.contains("Elapsed "), "{partial_text:?}");
    assert!(!partial_text.contains("Took "), "{partial_text:?}");
    assert_eq!(state.get()["endedAt"].as_f64(), Some(previous_end));

    let final_result = pi_coding_agent::core::tools::bash::render_result(
        &result("hi", None, false),
        &ToolRenderResultOptions {
            expanded: true,
            is_partial: false,
        },
        &theme,
        &context,
    )
    .expect("bash renderer");
    let final_text = plain(&final_result.borrow_mut().render(80));
    assert!(!final_text.contains("Elapsed "), "{final_text:?}");
    assert!(!final_text.contains("Took "), "{final_text:?}");
    assert_eq!(state.get()["endedAt"].as_f64(), Some(previous_end));
}

#[test]
fn bash_card_shows_only_the_shared_duration() {
    let _theme = theme();
    let finished_at = pi_js_compat::date::js_now_millis();

    for expanded in [false, true] {
        let component = ToolExecutionComponent::new(
            "bash",
            "bash-rebuilt",
            json!({"command": "echo done"}),
            ToolExecutionOptions::default(),
            Some(create_bash_tool_definition("/repo", Default::default())),
            Arc::new(|| {}),
            JsString::from("/repo"),
        );
        let mut component = component.borrow_mut();
        component.set_expanded(expanded);
        component.mark_execution_started(finished_at - 2000.0, ToolExecutionStartOptions::default());
        component.update_result(
            ToolExecutionResult {
                content: vec![TextOrImageContent::Text(TextContent::new("done"))],
                details: None,
                is_error: false,
            },
            false,
            Some(finished_at),
        );

        let rendered = plain(&component.render(80))
            .to_utf8()
            .expect("rendered Bash card is valid UTF-8");
        let duration_lines = rendered
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("Elapsed:") || line.starts_with("Took"))
            .collect::<Vec<_>>();
        assert_eq!(duration_lines.len(), 1, "expanded={expanded}: {rendered:?}");
        assert!(duration_lines[0].starts_with("Elapsed:"), "{rendered:?}");
    }
}

#[test]
fn edit_settled_result_rebuilds_the_rendered_call_component() {
    let _theme = theme();
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    std::fs::write(temp.path().join("note.txt"), "hello world\n").expect("fixture");
    let args = json!({"path": "note.txt", "edits": [{"oldText": "hello", "newText": "goodbye"}]});
    let definition = create_edit_tool_definition(JsString::from(&cwd), Default::default());
    let component = ToolExecutionComponent::new(
        "edit",
        "edit-call",
        args,
        ToolExecutionOptions::default(),
        Some(definition),
        Arc::new(|| {}),
        JsString::from(&cwd),
    );
    let mut component = component.borrow_mut();

    let pending = plain(&component.render(80));
    assert_eq!(pending.trim(), "edit note.txt");

    let diff = "@@ -1,1 +1,1 @@\n-1 hello world\n+1 goodbye world";
    component.update_result(
        ToolExecutionResult {
            content: vec![TextOrImageContent::Text(TextContent::new(
                "Successfully replaced 1 block(s) in note.txt.".to_owned(),
            ))],
            details: Some(json!({"diff": diff, "firstChangedLine": 1})),
            is_error: false,
        },
        false,
        None,
    );

    let settled = plain(&component.render(80));
    assert!(settled.contains("-1 hello world"), "{settled:?}");
    assert!(settled.contains("+1 goodbye world"), "{settled:?}");
    assert!(!settled.contains("Successfully replaced"), "{settled:?}");
}

#[test]
fn bash_gap_empty_full_output_path_keeps_footer_without_path_warning() {
    let theme = theme();
    let context = context(json!({}), "/repo", ToolRenderState::new());
    let result = result(
        "tail\n\n[Showing lines 2-3 of 3]",
        Some(json!({
            "fullOutputPath":"", "truncation": {
                "content":"tail", "truncated":true, "truncatedBy":"lines", "totalLines":3,
                "totalBytes":18, "outputLines":2, "outputBytes":4, "lastLinePartial":false,
                "firstLineExceedsLimit":false, "maxLines":2, "maxBytes":100
            }
        })),
        false,
    );
    let opts = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let component = pi_coding_agent::core::tools::bash::render_result(&result, &opts, &theme, &context).unwrap();
    let rendered = plain(&component.borrow_mut().render(80));
    assert!(rendered.contains("[Showing lines 2-3 of 3]"), "{rendered:?}");
    assert!(rendered.contains("[Truncated: showing 2 of 3 lines]"), "{rendered:?}");
    assert!(!rendered.contains("Full output:"), "{rendered:?}");
}

#[test]
fn bash_gap_call_component_reuse_and_type_error_recovery() {
    let theme = theme();
    let mut context = context(json!({}), "/repo", ToolRenderState::new());
    let first = bash_render_call(&json!({"command":"echo first"}), &theme, &context).unwrap();
    assert_eq!(plain(&first.borrow_mut().render(80)).trim(), "$ echo first");
    context.last_component = Some(Rc::new(std::cell::RefCell::new(pi_tui::Container::new())));
    let Err(error) = bash_render_call(&json!({"command":"wrong"}), &theme, &context) else {
        panic!("expected native type error");
    };
    let native = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .unwrap();
    assert_eq!(native.name, "TypeError");
    assert_eq!(error.message, "text.setText is not a function");
    context.last_component = Some(first.clone());
    let second = bash_render_call(&json!({"command":"echo second"}), &theme, &context).unwrap();
    assert!(Rc::ptr_eq(&first, &second));
    assert_eq!(plain(&second.borrow_mut().render(80)).trim(), "$ echo second");
}

#[test]
fn bash_gap_result_component_reuse_and_type_error_recovery() {
    use pi_coding_agent::core::tools::bash::render_result;
    let theme = theme();
    let mut context = context(json!({}), "/repo", ToolRenderState::new());
    let opts = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let first = render_result(&result("first", None, false), &opts, &theme, &context).unwrap();
    assert_eq!(plain(&first.borrow_mut().render(80)).trim(), "first");
    context.last_component = Some(Rc::new(std::cell::RefCell::new(pi_tui::Text::new("wrong", 0, 0))));
    let Err(error) = render_result(&result("wrong", None, false), &opts, &theme, &context) else {
        panic!("expected native type error");
    };
    let native = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .unwrap();
    assert_eq!(native.name, "TypeError");
    assert_eq!(error.message, "component.clear is not a function");
    context.last_component = Some(first.clone());
    let second = render_result(&result("second", None, false), &opts, &theme, &context).unwrap();
    assert!(Rc::ptr_eq(&first, &second));
    assert_eq!(plain(&second.borrow_mut().render(80)).trim(), "second");
}

#[test]
fn gap_e_write_result_reuse_and_cross_kind_errors() {
    use pi_ai::types::ImageContent;
    use pi_coding_agent::core::tools::write::render_result;
    let theme = theme();
    let mut context = context(json!({}), "/repo", ToolRenderState::new());
    let opts = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let success = result("hidden success", None, false);
    let empty = render_result(&success, &opts, &theme, &context).unwrap();
    assert!(empty.borrow_mut().render(80).is_empty());
    context.last_component = Some(empty.clone());
    context.is_error = true;
    let mut no_text = result("", None, true);
    no_text
        .content
        .push(TextOrImageContent::Image(ImageContent::new("aGVsbG8=", "image/png")));
    let reused = render_result(&no_text, &opts, &theme, &context).unwrap();
    assert!(Rc::ptr_eq(&empty, &reused));
    assert!(reused.borrow_mut().render(80).is_empty());

    let mut failure = result("first failure", None, true);
    failure
        .content
        .push(TextOrImageContent::Image(ImageContent::new("aGVsbG8=", "image/png")));
    failure
        .content
        .push(TextOrImageContent::Text(TextContent::new("second failure")));
    let error = render_result(&failure, &opts, &theme, &context).err().unwrap();
    assert_write_result_type_error(error, "text.setText is not a function");
    context.last_component = None;
    let text = render_result(&failure, &opts, &theme, &context).unwrap();
    let lines: Vec<_> = text
        .borrow_mut()
        .render(80)
        .iter()
        .map(|line| strip_terminal_sequences(line).trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(lines, ["first failure", "second failure"]);
    context.last_component = Some(text.clone());
    let next = render_result(&result("replaced failure", None, true), &opts, &theme, &context).unwrap();
    assert!(Rc::ptr_eq(&text, &next));
    assert_eq!(plain(&next.borrow_mut().render(80)).trim(), "replaced failure");
    context.is_error = false;
    let error = render_result(&success, &opts, &theme, &context).err().unwrap();
    assert_write_result_type_error(error, "component.clear is not a function");
}

fn assert_write_result_type_error(error: pi_coding_agent::core::extensions::types::HandlerError, message: &str) {
    let native = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .unwrap();
    assert_eq!(native.name, "TypeError");
    assert_eq!(error.message, message);
}

#[test]
fn gap_e_write_interactive_result_boundary_catches_and_resets() {
    use pi_coding_agent::core::tools::write::create_write_tool_definition;
    let _theme = theme();
    let widget = ToolExecutionComponent::new(
        "write",
        "write-kind-changes",
        json!({"path":"example.txt","content":"plain"}),
        ToolExecutionOptions::default(),
        Some(create_write_tool_definition("/repo", Default::default())),
        Arc::new(|| {}),
        "/repo",
    );
    let steps = [
        ("hidden initial success", false, true, false),
        ("first failure", true, true, true),
        ("second failure", true, true, true),
        ("visible recovery", false, true, true),
        ("hidden recovery", false, true, false),
        ("final failure", true, false, true),
    ];
    for (message, is_error, partial, visible) in steps {
        widget.borrow_mut().update_result(
            ToolExecutionResult {
                content: vec![TextOrImageContent::Text(TextContent::new(message))],
                details: None,
                is_error,
            },
            partial,
            Some(1_700_000_000_000.0),
        );
        let frame = plain(&widget.borrow_mut().render(80));
        assert_eq!(frame.contains(message), visible, "{message}: {frame:?}");
        for (other, _, _, _) in steps {
            if other != message {
                assert!(!frame.contains(other), "stale {other}: {frame:?}");
            }
        }
    }
}

#[test]
fn write_streaming_preview_keeps_output_and_native_path_error_across_callbacks() {
    use pi_coding_agent::core::tools::write::render_call;
    use pi_js_compat::node_error::NativeNodeError;

    let theme = theme();
    let mut ctx = context(Value::Null, "/repo", ToolRenderState::new());
    ctx.is_partial = true;
    for (content, complete, expected) in [
        ("const first = 1;", false, vec!["const first = 1;"]),
        (
            "const first = 1;\nconst second = 2;",
            false,
            vec!["const first = 1;", "const second = 2;"],
        ),
        (
            "const first = 1;\nconst second = 2;",
            false,
            vec!["const first = 1;", "const second = 2;"],
        ),
        (
            "const first = 1;\nconst second = 2;\n",
            true,
            vec!["const first = 1;", "const second = 2;"],
        ),
    ] {
        ctx.args_complete = complete;
        let args = json!({"path":"stream.ts","content":content});
        let call = render_call(&args, &theme, &ctx).unwrap();
        assert_eq!(visible_lines(&call), [vec!["write stream.ts"], expected].concat());
        ctx.last_component = Some(call);
    }

    ctx.args_complete = false;
    let args = json!({"path":"file:///repo%2Fbad.ts","content":"const hidden = 3;"});
    let capabilities = pi_tui::get_capabilities();
    pi_tui::set_capabilities(pi_tui::TerminalCapabilities {
        hyperlinks: true,
        ..capabilities
    });
    let callback = render_call(&args, &theme, &ctx);
    pi_tui::set_capabilities(capabilities);
    let error = callback.err().expect("an invalid hyperlink target rejects the render");
    let native = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<NativeNodeError>()
        .unwrap();
    assert_eq!(error.message, "File URL path must not include encoded / characters");
    assert_eq!(native.name, "TypeError");
    assert_eq!(native.value()["code"].as_string().unwrap(), "ERR_INVALID_FILE_URL_PATH");
    assert_eq!(native.value()["input"].as_string().unwrap(), "file:///repo%2Fbad.ts");
    assert_eq!(
        native.string_value(),
        "TypeError [ERR_INVALID_FILE_URL_PATH]: File URL path must not include encoded / characters"
    );

    let args = json!({"path":"stream.ts","content":"const recovered = 4;"});
    let call = render_call(&args, &theme, &ctx).unwrap();
    assert_eq!(visible_lines(&call), ["write stream.ts", "const recovered = 4;"]);
    assert!(call.borrow_mut().render(100)[2].contains("\x1b[38;2;86;156;214mconst\x1b[39m"));
}

#[test]
fn write_unknown_extension_renders_tool_output_without_syntax_colors() {
    use pi_coding_agent::core::tools::write::render_call;

    let theme = theme();
    let mut ctx = context(Value::Null, "/repo", ToolRenderState::new());
    ctx.args_complete = false;
    let args = json!({"path":"notes.ts","content":"\tconst count = 42;"});
    let known = render_call(&args, &theme, &ctx).unwrap();
    assert!(known.borrow_mut().render(100)[2].contains("\x1b[38;2;86;156;214mconst\x1b[39m"));
    ctx.last_component = Some(known);
    let args = json!({"path":"notes.unknown","content":"\tconst count = 42;\n// plain\n\n"});
    for complete in [false, true] {
        ctx.args_complete = complete;
        let call = render_call(&args, &theme, &ctx).unwrap();
        let lines = call.borrow_mut().render(100);
        assert_eq!(
            visible_lines(&call),
            ["write notes.unknown", "const count = 42;", "// plain"]
        );
        assert!(
            lines[2].contains("\x1b[38;2;128;128;128m   const count = 42;\x1b[39m"),
            "{lines:?}"
        );
        assert!(lines[3].contains("\x1b[38;2;128;128;128m// plain\x1b[39m"), "{lines:?}");
        ctx.last_component = Some(call);
    }
}

#[test]
fn bash_gap_partial_render_interval_is_owner_bound_and_cancellable() {
    use pi_coding_agent::core::tools::bash::render_result;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    let theme = theme();
    let mut context = context(json!({}), "/repo", ToolRenderState::new());
    context
        .state
        .update(|value| *value = json!({"startedAt":0,"endedAt":1250}));
    let owner = render_owner::RenderOwner::new();
    owner.bind(&context.state);
    let ticks = Arc::new(AtomicUsize::new(0));
    let counter = ticks.clone();
    let thread = std::thread::current().id();
    context.invalidate = Arc::new(move || {
        assert_eq!(std::thread::current().id(), thread);
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let value = result("payload", None, false);
    let render = |context: &ToolRenderContext, is_partial| {
        render_result(
            &value,
            &ToolRenderResultOptions {
                expanded: true,
                is_partial,
            },
            &theme,
            context,
        )
        .unwrap();
    };
    let interval = Duration::from_millis(1250);
    render(&context, true);
    render(&context, true);
    owner.yield_for(interval);
    assert_eq!(ticks.load(Ordering::SeqCst), 1);
    render(&context, false);
    owner.yield_for(interval);
    assert_eq!(ticks.load(Ordering::SeqCst), 1);
    render(&context, true);
    owner.yield_for(interval);
    assert_eq!(ticks.load(Ordering::SeqCst), 2);
    context.is_error = true;
    render(&context, true);
    owner.yield_for(interval);
    assert_eq!(ticks.load(Ordering::SeqCst), 2);
    context.is_error = false;
    render(&context, true);
    std::thread::sleep(interval);
    render(&context, false);
    render(&context, true);
    owner.yield_for(Duration::from_millis(300));
    assert_eq!(
        ticks.load(Ordering::SeqCst),
        2,
        "stale tick must not affect restarted interval"
    );
    render(&context, false);
}
