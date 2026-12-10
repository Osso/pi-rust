use super::*;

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
