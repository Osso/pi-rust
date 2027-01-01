use super::*;

async fn run_rpc_bash(
    session: &AgentSession,
    command: &JsString,
    exclude_from_context: Option<bool>,
) -> Result<crate::core::bash_executor::BashResult, CallbackError> {
    let event = crate::core::extensions::types::UserBashEvent {
        command: command.clone(),
        exclude_from_context: exclude_from_context.unwrap_or(false),
        cwd: session.session_manager().get_cwd().clone(),
    };
    let event_result = session
        .extension_runner()
        .emit_user_bash(&event)
        .await
        .map_err(CallbackError::from)?;
    // An extension result replaces execution; extension operations replace the local shell.
    if let Some(result) = event_result
        .as_ref()
        .and_then(|event_result| event_result.result.as_ref())
    {
        let result = js_json::from_value(result).map_err(|_| type_error("Invalid user_bash result"))?;
        session.record_bash_result(command, &result, exclude_from_context);
        return Ok(result);
    }
    let operations = event_result.and_then(|event_result| event_result.operations);
    session
        .execute_bash(
            command,
            None,
            ExecuteBashOptions {
                exclude_from_context,
                operations,
            },
        )
        .await
        .map_err(CallbackError::from)
}

pub(super) async fn dispatch_operation(
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    match tag {
        "compact" => {
            let custom = optional_core_field(command, "customInstructions", "compact.customInstructions", "a string")?;
            let result: CompactionResult = session.compact(custom.as_ref()).await?;
            Ok(Some(js_json::to_value(&result).expect("compaction must serialize")))
        }
        "bash" => {
            let text = core_field(command, "command", "bash.command", "a string")?;
            let exclude_from_context =
                optional_core_field(command, "excludeFromContext", "bash.excludeFromContext", "a boolean")?;
            let result = run_rpc_bash(session, &text, exclude_from_context).await?;
            Ok(Some(js_json::to_value(&result).expect("bash must serialize")))
        }
        "abort_retry" => {
            session.abort_retry();
            Ok(None)
        }
        "abort_bash" => {
            session.abort_bash();
            Ok(None)
        }
        "detach_running_tool" => {
            let detached = crate::modes::rpc::rpc_detach::detach_running_tool(session)?;
            Ok(Some(pi_js_compat::js_json!({"detached":detached})))
        }
        "export_html" => {
            let output = match command.get("outputPath") {
                None | Some(JsValue::Null) => None,
                Some(JsValue::String(path)) => Some(path.clone()),
                Some(_) => return Err(boundary_error("export_html.outputPath", "a string or null")),
            };
            let path = session.export_to_html(output.as_ref()).await?;
            Ok(Some(pi_js_compat::js_json!({"path":path})))
        }
        _ => unreachable!("operation dispatch is selected above"),
    }
}

pub(super) fn dispatch_query(
    state: &Arc<RpcState>,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    let data = match tag {
        "get_state" => {
            let statuses = lock(&state.extension_statuses).clone();
            let model_error = state.model_error(session);
            let mut data =
                js_json::to_value(&session_state(session, &statuses, model_error)?).expect("state must serialize");
            if crate::config::is_project_worker() {
                let db = crate::cli::server_worker::control_db_path()
                    .map_err(|error| CallbackError::from(error.message().clone()))?;
                let supported =
                    crate::core::session_control_db::supports_remote_child_questions(&db, &session.session_id())
                        .map_err(|error| CallbackError::from(error.message().clone()))?;
                data["remoteChildQuestions"] = JsValue::Bool(supported);
            }
            data
        }
        "get_session_stats" => js_json::to_value(&session.get_session_stats()).expect("stats must serialize"),
        "get_fork_messages" => {
            let messages: Vec<_> = session
                .get_user_messages_for_forking()
                .into_iter()
                .map(|message| ForkMessageData {
                    entry_id: message.entry_id,
                    text: message.text,
                })
                .collect();
            pi_js_compat::js_json!({"messages":messages})
        }
        "get_entries" => entries(session, command)?,
        "get_tree" => {
            let manager = session.session_manager();
            js_json::to_value(&TreeResponseData {
                tree: manager.get_tree(),
                leaf_id: manager.get_leaf_id().cloned(),
                branch_summary_skip_prompt: session.settings_manager().get_branch_summary_skip_prompt(),
            })
            .expect("tree must serialize")
        }
        "get_last_assistant_text" => js_json::to_value(&LastAssistantTextData {
            text: session.get_last_assistant_text(),
        })
        .expect("text must serialize"),
        "get_messages" => {
            let mut data = crate::modes::rpc::rpc_messages::rpc_messages(session)?;
            if command.get("includeQueue").and_then(JsValue::as_bool) == Some(true) {
                data["queueUpdate"] = js_json::to_value(&session.queue_update())
                    .map_err(|error| CallbackError::new(error.to_string()))?;
            }
            data
        }
        "get_commands" => pi_js_compat::js_json!({"commands":collect_commands(session)}),
        _ => unreachable!("query dispatch is selected above"),
    };
    Ok(Some(data))
}

fn entries(session: &AgentSession, command: &JsValue) -> Result<JsValue, CallbackError> {
    let manager = session.session_manager();
    let mut entries = manager.get_entries();
    if let Some(since) = command.get("since") {
        let index = entries
            .iter()
            .position(|entry| entry.id().is_some_and(|id| since == &JsValue::String(id.clone())));
        let Some(index) = index else {
            return Err((JsString::from("Entry not found: ") + string_value(Some(since))?).into());
        };
        entries = entries.into_iter().skip(index + 1).collect();
    }
    if let Some(custom_type) = command.get("customType") {
        entries.retain(|entry| {
            entry.known().is_some_and(|entry| match entry.as_ref() {
                crate::core::session_manager::KnownSessionEntry::Custom(custom) => {
                    custom_type.as_string() == Some(&custom.custom_type)
                }
                _ => false,
            })
        });
    }
    js_json::to_value(&EntriesResponseData {
        entries,
        leaf_id: manager.get_leaf_id().cloned(),
    })
    .map_err(|error| type_error(error.to_string()))
}

pub(super) async fn dispatch_navigate_tree(
    session: &AgentSession,
    command: &JsValue,
) -> Result<Option<JsValue>, CallbackError> {
    let entry_id = core_field(command, "entryId", "navigate_tree.entryId", "a string")?;
    let summarize = optional_core_field(command, "summarize", "navigate_tree.summarize", "a boolean")?;
    let custom_instructions = optional_core_field(
        command,
        "customInstructions",
        "navigate_tree.customInstructions",
        "a string",
    )?;
    if session.is_streaming() {
        session.abort().await?;
    }
    let result = session
        .navigate_tree(
            &entry_id,
            NavigateTreeOptions {
                summarize,
                custom_instructions,
                ..Default::default()
            },
        )
        .await?;
    let data = NavigateTreeResponseData {
        cancelled: result.cancelled,
        aborted: result.aborted.unwrap_or(false),
        editor_text: result.editor_text,
    };
    js_json::to_value(&data)
        .map(Some)
        .map_err(|error| type_error(error.to_string()))
}

pub(super) async fn dispatch_compaction_summary(
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    use crate::core::compaction::MaterializeCompactionSummaryResult;
    if tag == "abort_compaction_summary_materialization" {
        session.abort_compaction_summary_materialization();
        return Ok(None);
    }
    let entry_id = core_field(command, "entryId", &format!("{tag}.entryId"), "a string")?;
    if tag == "update_compaction_summary" {
        let summary = core_field(command, "summary", "update_compaction_summary.summary", "a string")?;
        session.update_compaction_summary(&entry_id, &summary)?;
        return Ok(None);
    }
    let result = session.materialize_compaction_summary(&entry_id).await?;
    Ok(Some(match result {
        MaterializeCompactionSummaryResult::Summary(summary) => pi_js_compat::js_json!({"summary":summary}),
        MaterializeCompactionSummaryResult::Aborted => pi_js_compat::js_json!({"aborted":true}),
    }))
}
