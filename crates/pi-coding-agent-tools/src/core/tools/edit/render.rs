//! Edit call previews and result rendering.

use super::*;

// ============================================================================
// Renderers
// ============================================================================

const PREVIEW_KEY: &str = "preview";
const PREVIEW_ARGS_KEY: &str = "previewArgsKey";
const PREVIEW_PENDING_KEY: &str = "previewPending";
const SETTLED_ERROR_KEY: &str = "settledError";

/// `EditDiffResult | EditDiffError` preview shown in the call header.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditPreview {
    Diff {
        diff: JsString,
        first_changed_line: Option<usize>,
    },
    Error(JsString),
}

fn preview_from_state(state: &Value) -> Option<EditPreview> {
    let preview = state.get(PREVIEW_KEY)?;
    match preview.get("error").and_then(Value::as_string) {
        Some(error) => Some(EditPreview::Error(error.to_owned())),
        None => Some(EditPreview::Diff {
            diff: preview.get("diff")?.as_string()?.clone(),
            first_changed_line: preview
                .get("firstChangedLine")
                .and_then(Value::as_u64)
                .map(|line| line as usize),
        }),
    }
}

fn preview_to_state(preview: &EditPreview) -> Value {
    match preview {
        EditPreview::Diff {
            diff,
            first_changed_line,
        } => json!({"diff": diff, "firstChangedLine": first_changed_line}),
        EditPreview::Error(error) => json!({"error": error}),
    }
}

fn preview_args_key_from_state(state: &Value) -> Option<JsString> {
    state.get(PREVIEW_ARGS_KEY).and_then(Value::as_string).cloned()
}

fn format_edit_call(args: &JsValue, theme: &Theme, cwd: &JsString) -> Result<JsString, PathError> {
    let path_display = render_tool_path(render_args_path(args).as_ref(), theme, cwd, None)?;
    Ok(js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("edit")),
        path_display
    ))
}

/// `getRenderablePreviewInput`: the path plus the edits that can be previewed.
fn get_renderable_preview_input(args: &JsValue) -> Option<(JsString, Vec<Edit>, Value)> {
    let path = args
        .get("path")
        .and_then(Value::as_string)
        .or_else(|| args.get("file_path").and_then(Value::as_string))?
        .to_owned();
    if path.is_empty() {
        return None;
    }

    if let Some(Value::Array(edits)) = args.get("edits")
        && !edits.is_empty()
        && let Some(parsed) = edits.iter().map(parse_string_edit).collect::<Option<Vec<_>>>()
    {
        return Some((path, parsed, Value::Array(edits.clone())));
    }

    let old_text = args.get("oldText").and_then(Value::as_string)?;
    let new_text = args.get("newText").and_then(Value::as_string)?;
    let edits = vec![Edit {
        old_text: old_text.to_owned(),
        new_text: new_text.to_owned(),
    }];
    Some((path, edits, json!([{"oldText": old_text, "newText": new_text}])))
}

fn preview_args_key(path: &JsString, raw_edits: &Value) -> JsString {
    pi_js_compat::js_json::stringify_lossless(&json!({"path": path, "edits": raw_edits})).into()
}

fn edit_header_bg(preview: Option<&EditPreview>, settled_error: bool) -> ThemeBg {
    if settled_error {
        return ThemeBg::ToolErrorBg;
    }
    match preview {
        Some(EditPreview::Error(_)) => ThemeBg::ToolErrorBg,
        Some(EditPreview::Diff { .. }) => ThemeBg::ToolSuccessBg,
        None => ThemeBg::ToolPendingBg,
    }
}

/// `getEditCallRenderComponent`: reuse the last call component.
fn get_edit_call_component(context: &ToolRenderContext) -> ComponentRef {
    if let Some(last_component) = &context.last_component
        && last_component
            .borrow_mut()
            .as_any_mut()
            .and_then(|component| component.downcast_mut::<BoxComponent>())
            .is_some()
    {
        return Rc::clone(last_component);
    }
    Rc::new(RefCell::new(BoxComponent::new(1, 0, None)))
}

fn fill_edit_call_component(
    component: &ComponentRef,
    args: &JsValue,
    preview: Option<&EditPreview>,
    settled_error: bool,
    theme: &Theme,
    cwd: &JsString,
) -> Result<(), PathError> {
    let background = edit_header_bg(preview, settled_error);
    let background_theme = theme.clone();
    let mut borrowed = component.borrow_mut();
    let Some(box_component) = borrowed
        .as_any_mut()
        .and_then(|component| component.downcast_mut::<BoxComponent>())
    else {
        return Ok(());
    };
    box_component.set_bg_fn(Some(Rc::new(move |text: &JsString| {
        background_theme.bg(background, text)
    })));
    box_component.clear();
    box_component.add_child(Rc::new(RefCell::new(Text::new(
        format_edit_call(args, theme, cwd)?,
        0,
        0,
    ))));

    let Some(preview) = preview else {
        return Ok(());
    };
    let body = match preview {
        EditPreview::Error(error) => theme.fg(ThemeColor::Error, error),
        EditPreview::Diff { diff, .. } => render_diff(diff),
    };
    box_component.add_child(Rc::new(RefCell::new(Spacer::new(1))));
    box_component.add_child(Rc::new(RefCell::new(Text::new(body, 0, 0))));
    Ok(())
}

fn set_edit_preview(
    state: &crate::core::extensions::types::ToolRenderState,
    preview: &EditPreview,
    args_key: Option<&JsString>,
) -> bool {
    let current = preview_from_state(&state.get());
    let changed = match (&current, preview) {
        (None, _) => true,
        (Some(EditPreview::Error(current)), EditPreview::Error(next)) => current != next,
        (Some(EditPreview::Diff { .. }), EditPreview::Error(_)) => true,
        (Some(EditPreview::Error(_)), EditPreview::Diff { .. }) => true,
        (
            Some(EditPreview::Diff {
                diff: current_diff,
                first_changed_line: current_line,
            }),
            EditPreview::Diff {
                diff: next_diff,
                first_changed_line: next_line,
            },
        ) => current_diff != next_diff || current_line != next_line,
    };
    state.update(|state| {
        let Value::Object(state) = state else {
            return;
        };
        state.insert(PREVIEW_KEY.to_owned().into(), preview_to_state(preview));
        match args_key {
            Some(key) => state.insert(PREVIEW_ARGS_KEY.to_owned().into(), Value::String(key.clone())),
            None => state.shift_remove(PREVIEW_ARGS_KEY),
        };
        state.insert(PREVIEW_PENDING_KEY.to_owned().into(), Value::Bool(false));
    });
    changed
}

// Only a rejected ownerless preview needs to wait. Successful previews still have no target.
thread_local! {
    static PREVIEW_TURN: RefCell<Option<Arc<Mutex<()>>>> = const { RefCell::new(None) };
}

/// Finish synchronous caller work before an ownerless preview can report a fatal error,
/// like a Node unhandled rejection after the current turn. Ownerless callers of
/// `render_call` wrap their synchronous turn in this gate.
/// Nested calls belong to the outer turn; independent caller threads do not block each other.
pub fn with_edit_preview_turn<T>(work: impl FnOnce() -> T) -> T {
    if PREVIEW_TURN.with_borrow(Option::is_some) {
        return work();
    }
    struct ClearTurn;
    impl Drop for ClearTurn {
        fn drop(&mut self) {
            PREVIEW_TURN.take();
        }
    }
    let gate = Arc::new(Mutex::new(()));
    let _hold = gate.lock().expect("new turn mutex");
    PREVIEW_TURN.set(Some(gate.clone()));
    let _clear = ClearTurn;
    work()
}

fn request_edit_preview(
    state: &crate::core::extensions::types::ToolRenderState,
    path: JsString,
    edits: Vec<Edit>,
    cwd: JsString,
    args_key: Option<JsString>,
    invalidate: Arc<dyn Fn() + Send + Sync>,
) {
    state.update(|state| {
        if let Value::Object(state) = state {
            state.insert(PREVIEW_PENDING_KEY.to_owned().into(), Value::Bool(true));
        }
    });
    let executor = state.completion_executor();
    let turn = PREVIEW_TURN.with_borrow(Clone::clone);
    let state = state.clone();
    std::thread::spawn(move || {
        let outcome = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime
                .block_on(compute_edits_diff(&path, &edits, &cwd))
                .map_err(|error| Box::new(pi_ai::request::CallbackError::from(error))),
            Err(error) => Err(Box::new(pi_ai::request::CallbackError::new(error.to_string()))),
        };
        if let Some(executor) = executor {
            executor(Box::pin(async move {
                apply_edit_preview_completion(&state, outcome, args_key, invalidate);
            }));
        } else if let Err(error) = outcome {
            if let Some(gate) = turn {
                drop(gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            }
            crate::utils::uncaught::throw_callback_uncaught(*error);
        }
        // None has no successful rerender target.
    });
}

fn apply_edit_preview_completion(
    state: &crate::core::extensions::types::ToolRenderState,
    outcome: Result<EditDiffOutcome, Box<pi_ai::request::CallbackError>>,
    args_key: Option<JsString>,
    invalidate: Arc<dyn Fn() + Send + Sync>,
) {
    let outcome = outcome.unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(*error));
    let preview = match outcome {
        EditDiffOutcome::Diff(result) => EditPreview::Diff {
            diff: result.diff,
            first_changed_line: result.first_changed_line,
        },
        EditDiffOutcome::Error(error) => EditPreview::Error(error),
    };
    if preview_args_key_from_state(&state.get()) != args_key {
        return;
    }
    set_edit_preview(state, &preview, args_key.as_ref());
    invalidate();
}

fn state_flag(state: &Value, key: &str) -> bool {
    state.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Drops the preview for previous arguments and records the new arguments key.
fn reset_preview_state(state: &mut Value, args_key: Option<&JsString>) {
    let Value::Object(state) = state else {
        return;
    };
    state.shift_remove(PREVIEW_KEY);
    match args_key {
        Some(key) => state.insert(PREVIEW_ARGS_KEY.to_owned().into(), Value::String(key.clone())),
        None => state.shift_remove(PREVIEW_ARGS_KEY),
    };
    state.insert(PREVIEW_PENDING_KEY.to_owned().into(), Value::Bool(false));
    state.insert(SETTLED_ERROR_KEY.to_owned().into(), Value::Bool(false));
}

/// `renderCall` for the edit tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    let component = get_edit_call_component(context);
    let preview_input = get_renderable_preview_input(args);
    let args_key = preview_input
        .as_ref()
        .map(|(path, _, raw_edits)| preview_args_key(path, raw_edits));

    let state_snapshot = context.state.get();
    if preview_args_key_from_state(&state_snapshot) != args_key {
        context
            .state
            .update(|state| reset_preview_state(state, args_key.as_ref()));
    }

    let state_snapshot = context.state.get();
    let has_preview = state_snapshot.get(PREVIEW_KEY).is_some();
    let preview_pending = state_flag(&state_snapshot, PREVIEW_PENDING_KEY);
    if context.args_complete
        && let Some((path, edits, _)) = preview_input
        && !has_preview
        && !preview_pending
    {
        request_edit_preview(
            &context.state,
            path,
            edits,
            context.cwd.clone(),
            args_key,
            Arc::clone(&context.invalidate),
        );
    }

    let state_snapshot = context.state.get();
    let preview = preview_from_state(&state_snapshot);
    let settled_error = state_flag(&state_snapshot, SETTLED_ERROR_KEY);
    fill_edit_call_component(&component, args, preview.as_ref(), settled_error, theme, &context.cwd)
        .map_err(HandlerError::from)?;
    Ok(component)
}

fn format_edit_result(
    _args: &JsValue,
    preview: Option<&EditPreview>,
    result: &AgentToolResult,
    theme: &Theme,
    is_error: bool,
) -> Option<JsString> {
    let preview_diff = match preview {
        Some(EditPreview::Diff { diff, .. }) => Some(diff),
        _ => None,
    };
    let preview_error = match preview {
        Some(EditPreview::Error(error)) => Some(error),
        _ => None,
    };
    if is_error {
        let error_text = JsString::join(
            result.content.iter().filter_map(|entry| match entry {
                TextOrImageContent::Text(text) => Some(&text.text),
                TextOrImageContent::Image(_) => None,
            }),
            "\n",
        );
        if error_text.is_empty() || Some(&error_text) == preview_error {
            return None;
        }
        return Some(theme.fg(ThemeColor::Error, &error_text));
    }

    let result_diff = result
        .details
        .as_ref()
        .and_then(|details| details.get("diff"))
        .and_then(Value::as_string)
        .filter(|diff| !diff.is_empty())?;
    if Some(result_diff) == preview_diff {
        return None;
    }
    Some(render_diff(result_diff))
}

/// `renderResult` for the edit tool.
pub fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    let call_component = context.call_component.clone();
    if let Some(call_component) = &call_component {
        update_settled_edit_call(result, theme, context, call_component)?;
    }
    let preview = call_component
        .is_some()
        .then(|| preview_from_state(&context.state.get()))
        .flatten();
    let component = context
        .last_component
        .clone()
        .unwrap_or_else(|| Rc::new(RefCell::new(Container::new())));
    fill_edit_result_component(
        &component,
        format_edit_result(&context.args, preview.as_ref(), result, theme, context.is_error),
    )?;
    Ok(component)
}

fn update_settled_edit_call(
    result: &AgentToolResult,
    theme: &Theme,
    context: &ToolRenderContext,
    call_component: &ComponentRef,
) -> Result<(), HandlerError> {
    let preview_changed = set_settled_result_preview(result, context);
    let error_changed = set_settled_error(context);
    if preview_changed || error_changed {
        let preview = preview_from_state(&context.state.get());
        fill_edit_call_component(
            call_component,
            &context.args,
            preview.as_ref(),
            context.is_error,
            theme,
            &context.cwd,
        )
        .map_err(HandlerError::from)?;
    }
    Ok(())
}

fn set_settled_result_preview(result: &AgentToolResult, context: &ToolRenderContext) -> bool {
    let preview_input = get_renderable_preview_input(&context.args);
    let args_key = preview_input
        .as_ref()
        .map(|(path, _, raw_edits)| preview_args_key(path, raw_edits));
    let result_diff = (!context.is_error)
        .then(|| {
            result
                .details
                .as_ref()
                .and_then(|details| details.get("diff"))
                .and_then(Value::as_string)
        })
        .flatten();
    if let Some(result_diff) = result_diff {
        let first_changed_line = result
            .details
            .as_ref()
            .and_then(|details| details.get("firstChangedLine"))
            .and_then(Value::as_u64)
            .map(|line| line as usize);
        return set_edit_preview(
            &context.state,
            &EditPreview::Diff {
                diff: result_diff.to_owned(),
                first_changed_line,
            },
            args_key.as_ref(),
        );
    }
    false
}

fn set_settled_error(context: &ToolRenderContext) -> bool {
    let settled_error = context
        .state
        .get()
        .get(SETTLED_ERROR_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if settled_error != context.is_error {
        context.state.update(|state| {
            if let Value::Object(state) = state {
                state.insert(SETTLED_ERROR_KEY.to_owned().into(), Value::Bool(context.is_error));
            }
        });
        return true;
    }
    false
}

fn fill_edit_result_component(component: &ComponentRef, output: Option<JsString>) -> Result<(), HandlerError> {
    let mut borrowed = component.borrow_mut();
    let container = borrowed
        .as_any_mut()
        .and_then(|component| component.downcast_mut::<Container>())
        .ok_or_else(|| {
            HandlerError::from(pi_js_compat::node_error::NativeNodeError::from_constructor(
                pi_js_compat::node_error::NativeErrorClass::TypeError,
                "component.clear is not a function",
            ))
        })?;
    container.clear();
    if let Some(output) = output {
        container.add_child(Rc::new(RefCell::new(Spacer::new(1))));
        container.add_child(Rc::new(RefCell::new(Text::new(output, 1, 0))));
    }
    Ok(())
}
