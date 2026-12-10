use super::*;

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
