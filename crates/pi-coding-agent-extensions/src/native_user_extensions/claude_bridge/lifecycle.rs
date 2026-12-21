//! Native session transitions and isolated summary takeovers.
use super::provider::BridgeProvider;
use crate::core::{
    compaction::{
        CompactionSummaryOptions,
        branch_summarization::{GenerateBranchSummaryOptions, generate_branch_summary},
        compact,
    },
    extensions::types::*,
};
use pi_agent_core::agent::StreamFn;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::sync::Arc;

fn isolated_stream(bridge: BridgeProvider, cwd: JsString) -> StreamFn {
    Arc::new(move |model, context, mut options| {
        options.stream.cwd = Some(cwd.clone());
        let stream = super::summaries::stream(bridge.clone(), model, context, options);
        Box::pin(async move { Ok(stream) })
    })
}
pub(super) fn register(pi: &ExtensionApi, bridge: BridgeProvider) -> Result<(), HandlerError> {
    register_session_start(pi, &bridge)?;
    let compact_bridge = bridge.clone();
    pi.on_session_compact(
        move |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let bridge = compact_bridge.clone();
            Box::pin(async move {
                bridge.mark_rebuild(&ctx.session_manager()?.get_session_id(), false, "session_compact")?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)?;
    // The pinned source registers this takeover on `compaction`; this is the typed native hook.
    let takeover_bridge = bridge.clone();
    pi.on_compaction(
        move |event: CompactionEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>> {
            let bridge = takeover_bridge.clone();
            Box::pin(async move { take_over_compaction(bridge, event, ctx).await })
        },
    )
    .map_err(HandlerError::new)?;
    let shutdown_bridge = bridge.clone();
    pi.on_session_shutdown(
        move |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let bridge = shutdown_bridge.clone();
            Box::pin(async move {
                bridge.report_leaks("session_shutdown")?;
                bridge
                    .shutdown(&ctx.session_manager()?.get_session_id(), &"pi session shut down".into())
                    .await?;
                bridge.clear_sessions("session_shutdown")?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)?;
    let tree_bridge = bridge.clone();
    pi.on_session_tree(
        move |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let bridge = tree_bridge.clone();
            Box::pin(async move {
                bridge.mark_rebuild(&ctx.session_manager()?.get_session_id(), false, "session_tree")?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)?;
    pi.on_session_before_tree(
        move |event: SessionBeforeTreeEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>> {
            let bridge = bridge.clone();
            Box::pin(async move { take_over_branch_summary(bridge, event, ctx).await })
        },
    )
    .map_err(HandlerError::new)?;
    Ok(())
}
fn register_session_start(pi: &ExtensionApi, bridge: &BridgeProvider) -> Result<(), HandlerError> {
    let start_bridge = bridge.clone();
    pi.on_session_start(
        move |event: SessionStartEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let ui = ctx.ui();
            if let Ok(ui) = &ui {
                *start_bridge
                    .ui
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ui.clone());
            }
            let result = ui.and_then(|_| ctx.mode()).and_then(|mode| {
                *start_bridge
                    .mode
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(mode);
                match event.reason {
                    SessionStartReason::New => start_bridge.clear_sessions("session_start:new"),
                    SessionStartReason::Resume => start_bridge.clear_sessions("session_start:resume"),
                    SessionStartReason::Fork => start_bridge.clear_sessions("session_start:fork"),
                    _ => Ok(()),
                }
                .map_err(HandlerError::from)
            });
            Box::pin(async { result.map(|()| None) })
        },
    )
    .map_err(HandlerError::new)?;
    Ok(())
}
fn reason_name(reason: CompactionReason) -> &'static str {
    match reason {
        CompactionReason::Idle => "idle",
        CompactionReason::Manual => "manual",
        CompactionReason::Threshold => "threshold",
        CompactionReason::Overflow => "overflow",
    }
}

/// `reinjectPriorCompactionFileOps` (index.ts:1014-1023).
fn reinject_prior_compaction_file_ops(
    logs: &super::logging::Logs,
    branch_entries: &[crate::core::session_manager::SessionEntry],
    preparation: &mut CompactionPreparation,
) -> Result<(), HandlerError> {
    let prior = branch_entries
        .iter()
        .rev()
        .find(|entry| entry.entry_type() == "compaction");
    let details = prior
        .and_then(pi_coding_agent_core::core::session_manager::SessionEntry::as_compaction)
        .and_then(|entry| entry.details.clone());
    let (Some(JsValue::Array(read)), Some(JsValue::Array(modified))) = (
        details.as_ref().and_then(|d| d.get("readFiles")),
        details.as_ref().and_then(|d| d.get("modifiedFiles")),
    ) else {
        return Ok(());
    };
    for file in read {
        preparation
            .file_ops
            .read
            .insert(js_json::to_js_string(file).map_err(HandlerError::new)?);
    }
    for file in modified {
        preparation
            .file_ops
            .modified
            .insert(js_json::to_js_string(file).map_err(HandlerError::new)?);
    }
    logs.debug(format!(
        "compact takeover: re-injected prior file ops read={} modified={}",
        read.len(),
        modified.len()
    ))?;
    Ok(())
}

fn bridge_logs(bridge: &BridgeProvider) -> Result<super::logging::Logs, HandlerError> {
    Ok(bridge
        .logs
        .as_ref()
        .map_err(|e| HandlerError::new(e.message.clone()))?
        .clone())
}

async fn take_over_compaction(
    bridge: BridgeProvider,
    mut event: CompactionEvent,
    ctx: ExtensionContext,
) -> Result<Option<CompactionEventResult>, HandlerError> {
    let Some(model) = ctx.model()?.filter(|m| m.base_url == "claude-bridge") else {
        return Ok(None);
    };
    let logs = bridge_logs(&bridge)?;
    logs.debug(format!(
        "compaction: takeover reason={} willRetry={} isSplitTurn={} messages={} turnPrefix={}",
        reason_name(event.reason),
        event.will_retry,
        event.preparation.is_split_turn,
        event.preparation.messages_to_summarize.len(),
        event.preparation.turn_prefix_messages.len()
    ))?;
    let result = run_compaction_takeover(bridge, &mut event, &ctx, &model, &logs).await?;
    match result {
        Ok(compaction) => {
            logs.debug(format!(
                "compaction: takeover complete summaryLen={}",
                compaction.summary.len()
            ))?;
            Ok(Some(CompactionEventResult {
                compaction: Some(compaction),
                ..Default::default()
            }))
        }
        Err(error) => cancel_failed_compaction(&logs, &ctx, &error),
    }
}

/// Cancels compaction after a failed takeover so the native compaction cannot hang.
fn cancel_failed_compaction(
    logs: &super::logging::Logs,
    ctx: &ExtensionContext,
    error: &CallbackError,
) -> Result<Option<CompactionEventResult>, HandlerError> {
    logs.debug_error(
        "compaction: takeover failed; cancelling to avoid native compact fallback",
        error,
    )?;
    ctx.ui()?.notify(
        &pi_js_compat::js_format!(
            "Claude bridge compact failed ({}); cancelled to avoid known hang. Retry, switch model, or reduce context.",
            error.message
        ),
        Some(NotifyType::Error),
    )?;
    Ok(Some(CompactionEventResult {
        cancel: Some(true),
        ..Default::default()
    }))
}

async fn run_compaction_takeover(
    bridge: BridgeProvider,
    event: &mut CompactionEvent,
    ctx: &ExtensionContext,
    model: &pi_ai::types::Model,
    logs: &super::logging::Logs,
) -> Result<Result<crate::core::compaction::CompactionResult, CallbackError>, HandlerError> {
    Ok(
        match reinject_prior_compaction_file_ops(logs, &event.branch_entries, &mut event.preparation) {
            Ok(()) => {
                let stream = isolated_stream(bridge, ctx.cwd()?);
                compact(
                    &event.preparation,
                    model,
                    &CompactionSummaryOptions {
                        model,
                        api_key: None,
                        headers: None,
                        custom_instructions: event.custom_instructions.as_ref(),
                        signal: event.signal.clone(),
                        thinking_level: None,
                        stream_fn: Some(&stream),
                        env: None,
                        session_id: Some(ctx.session_manager()?.get_session_id().clone()),
                        retry_until_ms: None,
                    },
                )
                .await
                .map_err(|error| CallbackError::new(error.message().clone()))
            }
            Err(error) => Err(CallbackError::new(error.message)),
        },
    )
}

async fn take_over_branch_summary(
    bridge: BridgeProvider,
    event: SessionBeforeTreeEvent,
    ctx: ExtensionContext,
) -> Result<Option<SessionBeforeTreeResult>, HandlerError> {
    let Some(model) = ctx.model()?.filter(|m| m.base_url == "claude-bridge") else {
        return Ok(None);
    };
    let prep = event.preparation;
    if !prep.user_wants_summary || prep.entries_to_summarize.is_empty() {
        return Ok(None);
    }
    let logs = bridge_logs(&bridge)?;
    logs.debug(pi_js_compat::js_format!(
        "session_before_tree: takeover entries={} target={}",
        prep.entries_to_summarize.len(),
        prep.target_id.slice(0, 8)
    ))?;
    let result = summarize_branch_in_isolation(bridge, &ctx, &model, &prep, event.signal).await?;
    match result {
        Ok(result) if result.aborted == Some(true) => Ok(Some(cancelled_tree_navigation())),
        Ok(result) if result.error.is_none() => complete_branch_takeover(result, &logs),
        Ok(result) => cancel_failed_branch_summary(&logs, &ctx, result.error.unwrap_or_default()),
        Err(error) => cancel_failed_branch_summary(&logs, &ctx, error.message().clone()),
    }
}

/// Summarizes the abandoned branch through an isolated Claude query.
async fn summarize_branch_in_isolation(
    bridge: BridgeProvider,
    ctx: &ExtensionContext,
    model: &pi_ai::types::Model,
    prep: &TreePreparation,
    signal: Option<pi_js_compat::abort::AbortSignal>,
) -> Result<
    Result<crate::core::compaction::branch_summarization::BranchSummaryResult, pi_agent_core::AgentError>,
    HandlerError,
> {
    let stream = isolated_stream(bridge, ctx.cwd()?);
    Ok(generate_branch_summary(
        &prep.entries_to_summarize,
        &GenerateBranchSummaryOptions {
            model,
            api_key: None,
            headers: None,
            env: None,
            session_id: Some(ctx.session_manager()?.get_session_id().clone()),
            signal,
            custom_instructions: prep.custom_instructions.as_ref(),
            replace_instructions: prep.replace_instructions.unwrap_or(false),
            reserve_tokens: None,
            stream_fn: Some(&stream),
        },
    )
    .await)
}

fn cancel_failed_branch_summary(
    logs: &super::logging::Logs,
    ctx: &ExtensionContext,
    error: JsString,
) -> Result<Option<SessionBeforeTreeResult>, HandlerError> {
    logs.debug_error(
        "session_before_tree: takeover failed; cancelling navigation",
        &pi_js_compat::callback_error::CallbackError::new(error.clone()),
    )?;
    ctx.ui()?.notify(
        &pi_js_compat::js_format!("Claude bridge branch summary failed ({}); navigation cancelled.", error),
        Some(NotifyType::Error),
    )?;
    Ok(Some(cancelled_tree_navigation()))
}

fn complete_branch_takeover(
    result: crate::core::compaction::branch_summarization::BranchSummaryResult,
    logs: &super::logging::Logs,
) -> Result<Option<SessionBeforeTreeResult>, HandlerError> {
    logs.debug(format!(
        "session_before_tree: takeover complete summaryLen={}",
        result.summary.as_ref().map_or(0, JsString::len)
    ))?;
    let details = JsValue::object([
        ("readFiles", file_list(result.read_files)),
        ("modifiedFiles", file_list(result.modified_files)),
    ]);
    Ok(Some(SessionBeforeTreeResult {
        summary: Some(SessionTreeSummary {
            summary: result.summary.unwrap_or_default(),
            details: Some(details),
            usage: None,
        }),
        ..Default::default()
    }))
}

fn cancelled_tree_navigation() -> SessionBeforeTreeResult {
    SessionBeforeTreeResult {
        cancel: Some(true),
        ..Default::default()
    }
}

fn file_list(files: Option<Vec<JsString>>) -> JsValue {
    JsValue::Array(files.unwrap_or_default().into_iter().map(JsValue::String).collect())
}
