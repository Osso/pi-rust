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

fn assert_write_result_type_error(error: pi_coding_agent::core::extensions::types::HandlerError, message: &str) {
    let native = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .unwrap();
    assert_eq!(native.name, "TypeError");
    assert_eq!(error.message, message);
}

#[path = "edit_tool_preview/part_1.rs"]
mod part_1;

#[path = "edit_tool_preview/part_2.rs"]
mod part_2;
