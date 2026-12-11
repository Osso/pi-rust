//! Opt-in native port of `permission-gate.ts`; register its factory explicitly.
use pi_coding_agent::core::extensions::*;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_regex::JsRegex as Regex;
use std::sync::Arc;
pub fn permission_gate_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let patterns = [r"\brm\s+(-rf?|--recursive)", r"\bsudo\b", r"\b(chmod|chown)\b.*777"];
    let patterns = Arc::new(patterns.map(|pattern| Regex::with_flags(pattern, "i").expect("constant JS pattern")));
    pi.register_tool_gate(Arc::new(
        move |event: ToolCallEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>> {
            let patterns = patterns.clone();
            Box::pin(async move { gate_command(&*patterns, event, ctx).await })
        },
    ) as ToolGateHandle)
        .map_err(HandlerError::new)
}

async fn gate_command(
    patterns: &[Regex],
    event: ToolCallEvent,
    ctx: ExtensionContext,
) -> Result<Option<ToolCallEventResult>, HandlerError> {
    if event.tool_name != ToolName::Bash {
        return Ok(None);
    }
    let command = event
        .input
        .get("command")
        .and_then(JsValue::as_string)
        .ok_or_else(|| HandlerError::new("command must be a string"))?;
    if !patterns.iter().any(|pattern| pattern.is_match(command)) {
        return Ok(None);
    }
    let Some(reason) = block_reason(&ctx, command).await? else {
        return Ok(None);
    };
    Ok(Some(ToolCallEventResult {
        block: Some(true),
        reason: Some(reason.into()),
        ..Default::default()
    }))
}

async fn block_reason(ctx: &ExtensionContext, command: &JsString) -> Result<Option<&'static str>, HandlerError> {
    if !ctx.has_ui()? {
        return Ok(Some("Dangerous command blocked (no UI for confirmation)"));
    }
    let choice = ctx
        .ui()?
        .select(
            &js_format!("⚠️ Dangerous command:\n\n  {}\n\nAllow?", command),
            &["Yes".into(), "No".into()],
            None,
        )
        .await?;
    if choice.as_ref() == Some(&JsString::from("Yes")) {
        return Ok(None);
    }
    Ok(Some("Blocked by user"))
}
