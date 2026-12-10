//! Opt-in native `session-name.ts`; never loaded by default.
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use std::sync::Arc;

use pi_coding_agent::core::extensions::{ExtensionApi, HandlerError, NotifyType};

pub fn session_name_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let api = pi.clone();
    pi.register_command(
        "session-name",
        Some("Set or show session name (usage: /session-name [new name])".into()),
        None,
        Arc::new(move |args, ctx| {
            let api = api.clone();
            Box::pin(async move {
                let message = session_name_message(&api, &args)?;
                ctx.ui()?.notify(&JsString::from(&message), Some(NotifyType::Info))?;
                Ok(())
            })
        }),
    )
    .map_err(HandlerError::new)
}

fn session_name_message(api: &ExtensionApi, args: &JsString) -> Result<JsString, HandlerError> {
    let name = args.trim();
    Ok(if !name.is_empty() {
        api.set_session_name(&name, None)?;
        js_format!("Session named: {}", name)
    } else {
        match api.get_session_name()?.filter(|name| !name.is_empty()) {
            Some(current) => js_format!("Session: {}", current),
            None => "No session name set".into(),
        }
    })
}
