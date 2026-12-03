//! Native port of `.pi/extensions/redraws.ts`.
use crate::core::extensions::{
    ExtensionCommandContext, ExtensionFactory, ExtensionUiComponent, HandlerError, NotifyType, ready_custom_component,
};
use pi_js_compat::js_json::{JsString, JsValue};
use std::sync::Arc;

pub fn factory() -> ExtensionFactory {
    Arc::new(|api| {
        let result = api.register_command(
            "tui",
            Some("Show TUI stats".into()),
            None,
            Arc::new(|_args, ctx| Box::pin(report_redraws(ctx))),
        );
        Box::pin(std::future::ready(result.map_err(HandlerError::from)))
    })
}

async fn report_redraws(ctx: ExtensionCommandContext) -> Result<(), HandlerError> {
    if !ctx.has_ui()? {
        return Ok(());
    }
    let ui = ctx.ui()?;
    let notice = ui
        .custom(
            Arc::new(|context, done| {
                let count = context.tui.full_redraws().ok_or("No live TUI redraw counter")?;
                done.call(Some(JsValue::String(format!("TUI full redraws: {count}").into())));
                ready_custom_component(Box::new(EmptyText))
            }),
            None,
        )
        .await?;
    if let Some(JsValue::String(message)) = &notice {
        ui.notify(message, Some(NotifyType::Info))?;
    }
    Ok(())
}

// The factory completes synchronously, so the UI never mounts this component.
struct EmptyText;

impl ExtensionUiComponent for EmptyText {
    fn render(&self, _width: usize) -> Vec<JsString> {
        Vec::new()
    }
}
