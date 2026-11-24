//! Bundled `t3-code` extension (`packages/coding-agent/extensions/t3-code/src/index.ts`).

use std::sync::Arc;

use crate::core::extensions::types::{
    BoxFuture, ExtensionApi, ExtensionContext, ExtensionMode, HandlerError, SessionStartEvent,
};

const MCP_EXTENSION_PATH_ENV: &str = "T3_PI_MCP_EXTENSION_PATH";

pub fn t3_code_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let Some(extension_path) = pi_js_compat::process_env::get(MCP_EXTENSION_PATH_ENV).filter(|path| !path.is_empty())
    else {
        return Ok(());
    };
    let delegate_api = pi.clone();
    pi.on_session_start(
        move |_event: SessionStartEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let delegate_api = delegate_api.clone();
            let extension_path = extension_path.clone();
            Box::pin(async move {
                if ctx.mode()? == ExtensionMode::Rpc {
                    delegate_api
                        .delegate_tool_approvals_to(extension_path)
                        .map_err(HandlerError::new)?;
                }
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}
