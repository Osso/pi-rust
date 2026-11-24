//! Bundled `exit-command` extension (`packages/coding-agent/extensions/exit-command/src/index.ts`).

use std::sync::Arc;

use crate::core::extensions::types::{ExtensionApi, ExtensionCommandContext, HandlerError};

pub fn exit_command_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.register_command(
        "exit",
        Some("Exit Pi cleanly".into()),
        None,
        Arc::new(|_args: pi_js_compat::js_json::JsString, ctx: ExtensionCommandContext| {
            Box::pin(async move { ctx.shutdown() })
        }),
    )
    .map_err(HandlerError::new)
}
