//! Differential proof for `core/session-control-db.ts` over operation scripts.
//!
//! Both implementations run the same steps against their own temporary database.
//! Values are compared as source-ordered JSON; only generated ISO timestamps are
//! substituted in place.

use crate::shared_oracle as oracle;

use pi_coding_agent::core::session_control_db::*;
use pi_coding_agent::core::session_health::SessionHealthRecord;
use pi_coding_agent::core::sqlite::create_sqlite_database;
use pi_js_compat::js_json;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use tempfile::TempDir;

fn temp_db() -> (TempDir, String) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    (directory, path)
}

fn looks_like_iso(value: &JsString) -> bool {
    let bytes = value.units();
    bytes.len() >= 20
        && bytes[4] == u16::from(b'-')
        && bytes[7] == u16::from(b'-')
        && bytes[10] == u16::from(b'T')
        && value.ends_with("Z")
}

fn mask_timestamps(value: &mut Value) {
    match value {
        Value::String(text) if looks_like_iso(text) => *text = "<timestamp>".into(),
        Value::Array(items) => items.iter_mut().for_each(mask_timestamps),
        Value::Object(object) => object.values_mut().for_each(mask_timestamps),
        _ => {}
    }
}

fn arg(args: &[Value], index: usize) -> Result<&Value, JsString> {
    args.get(index)
        .ok_or_else(|| format!("missing argument {index}").into())
}

fn arg_str(args: &[Value], index: usize) -> Result<&JsString, JsString> {
    arg(args, index)?
        .as_string()
        .ok_or_else(|| format!("argument {index} must be a string").into())
}

fn arg_i64(args: &[Value], index: usize) -> Result<i64, JsString> {
    arg(args, index)?
        .as_f64()
        .map(|value| value as i64)
        .ok_or_else(|| format!("argument {index} must be an integer").into())
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, JsString> {
    js_json::to_value(&value).map_err(|error| JsString::from(error.to_string()))
}

fn execute_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "writeSessionMetadata"
        | "readSessionMetadata"
        | "listSessionMetadata"
        | "listActiveSessionMetadata"
        | "listArchivedSessionMetadata"
        | "writeSessionName"
        | "readSessionNameState"
        | "normalizeSessionName"
        | "writeSessionModel"
        | "writeSessionThinkingLevel"
        | "writeSessionGoal"
        | "readSessionGoal" => execute_session_metadata_call(function, args),
        "recordPromptHistoryEntry"
        | "readPromptHistory"
        | "readOrMigratePromptHistory"
        | "writeLastMessage"
        | "readLastMessage" => execute_session_history_call(function, args),
        "enqueueIncomingMessage"
        | "claimLatestIncomingMessage"
        | "readIncomingMessageStatus"
        | "completeIncomingMessage"
        | "failIncomingMessage"
        | "postSharedChannelMessage"
        | "listSharedChannelMessagesAfter"
        | "readSharedChannelTail"
        | "initializeSharedChannelCursorAtTail"
        | "advanceSharedChannelCursor"
        | "readSharedChannelCursor" => execute_coordination_call(function, args),
        "postArchitectRequest"
        | "listPendingArchitectRequests"
        | "claimPendingArchitectRequests"
        | "renewArchitectRequestClaims"
        | "completeArchitectRequest"
        | "postSupervisorRequest"
        | "readSupervisorRequest"
        | "claimNextSupervisorRequest"
        | "completeSupervisorRequest"
        | "hasPendingSupervisorApprovalRequest"
        | "recoverSupervisorRequests" => execute_request_call(function, args),
        "allocateMultiAgentCounter"
        | "writeMultiAgentCounters"
        | "writeSessionHealth"
        | "readSessionHealth"
        | "readRunningSessionIdByPid"
        | "listSessionHealth" => execute_counter_and_health_call(function, args),
        "registerRuntimeMailboxListener"
        | "readRuntimeMailboxListener"
        | "listRuntimeMailboxListeners"
        | "retireRuntimeMailboxListener"
        | "upsertMultiAgentMailboxMessage"
        | "getMultiAgentMailboxMessageStatus"
        | "markMultiAgentMailboxMessageDelivered"
        | "markMultiAgentMailboxMessageFailed"
        | "enqueueStoredRuntimeMailboxMessage"
        | "listRuntimeMailboxMessages"
        | "readRuntimeMailboxMessage" => execute_runtime_mailbox_call(function, args),
        "bootstrapMultiAgentAgent"
        | "readMultiAgentAgent"
        | "readMultiAgentAgents"
        | "readMultiAgentState"
        | "listDetachedArtifactAgentsUpdatedAtOrBefore"
        | "archiveSession"
        | "unarchiveSession"
        | "relocateSessionControlData" => execute_agent_and_archive_call(function, args),
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_session_metadata_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "writeSessionMetadata" => {
            let metadata: WritableSessionMetadata =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            write_session_metadata(arg_str(args, 0)?, &metadata).map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readSessionMetadata" => to_value(
            read_session_metadata(arg_str(args, 0)?, arg_str(args, 1)?).map_err(|error| error.message().to_owned())?,
        ),
        "listSessionMetadata" => {
            to_value(list_session_metadata(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        "listActiveSessionMetadata" => {
            to_value(list_active_session_metadata(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        "listArchivedSessionMetadata" => {
            to_value(list_archived_session_metadata(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        "writeSessionName" => {
            let expected_revision = match args.get(3) {
                None => None,
                Some(Value::Null) => Some(None),
                Some(value) => Some(Some(
                    value
                        .as_f64()
                        .ok_or_else(|| "expectedRevision must be a number or null".to_owned())?,
                )),
            };
            to_value(
                write_session_name(
                    arg_str(args, 0)?,
                    arg_str(args, 1)?,
                    arg(args, 2)?.as_string(),
                    expected_revision,
                )
                .map_err(|error| error.message().to_owned())?,
            )
        }
        "readSessionNameState" => to_value(
            read_session_name_state(arg_str(args, 0)?, arg_str(args, 1)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "normalizeSessionName" => to_value(normalize_session_name(arg(args, 0)?.as_string())),
        "writeSessionModel" => {
            write_session_model(
                arg_str(args, 0)?,
                arg_str(args, 1)?,
                &arg_str(args, 2)?.to_utf8().expect("scalar fixture provider"),
                &arg_str(args, 3)?.to_utf8().expect("scalar fixture model ID"),
            )
            .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "writeSessionThinkingLevel" => {
            write_session_thinking_level(
                arg_str(args, 0)?,
                arg_str(args, 1)?,
                &arg_str(args, 2)?.to_utf8().expect("ASCII fixture thinking level"),
            )
            .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "writeSessionGoal" => {
            write_session_goal(arg_str(args, 0)?, arg_str(args, 1)?, arg(args, 2)?.as_string())
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readSessionGoal" => to_value(
            read_session_goal(arg_str(args, 0)?, arg_str(args, 1)?).map_err(|error| error.message().to_owned())?,
        ),
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_session_history_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "recordPromptHistoryEntry" => {
            record_prompt_history_entry(arg_str(args, 0)?, arg_str(args, 1)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readPromptHistory" => to_value(
            read_prompt_history(arg_str(args, 0)?, arg_i64(args, 1)?).map_err(|error| error.message().to_owned())?,
        ),
        "readOrMigratePromptHistory" => {
            let entries: Vec<JsString> =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                read_or_migrate_prompt_history(arg_str(args, 0)?, &entries, arg_i64(args, 2)?)
                    .map_err(|error| error.message().to_owned())?,
            )
        }
        "writeLastMessage" => {
            let message = arg(args, 1)?;
            let role = message
                .get("role")
                .and_then(Value::as_string)
                .ok_or_else(|| "writeLastMessage requires role".to_owned())?;
            let content = message
                .get("content")
                .and_then(Value::as_string)
                .ok_or_else(|| "writeLastMessage requires content".to_owned())?;
            write_last_message(
                arg_str(args, 0)?,
                &role.to_utf8().expect("ASCII fixture message role"),
                content,
            )
            .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readLastMessage" => {
            to_value(read_last_message(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_coordination_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "enqueueIncomingMessage" => to_value(
            enqueue_incoming_message(
                arg_str(args, 0)?,
                arg_str(args, 1)?,
                args.get(2).and_then(Value::as_string),
            )
            .map_err(|error| error.message().to_owned())?,
        ),
        "claimLatestIncomingMessage" => to_value(
            claim_latest_incoming_message(arg_str(args, 0)?, arg_str(args, 1)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "readIncomingMessageStatus" => to_value(
            read_incoming_message_status(arg_str(args, 0)?, arg_i64(args, 1)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "completeIncomingMessage" => {
            complete_incoming_message(arg_str(args, 0)?, arg_i64(args, 1)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "failIncomingMessage" => {
            fail_incoming_message(arg_str(args, 0)?, arg_i64(args, 1)?, arg_str(args, 2)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "postSharedChannelMessage" => {
            let input: PostSharedChannelMessageInput =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                post_shared_channel_message(arg_str(args, 0)?, &input).map_err(|error| error.message().to_owned())?,
            )
        }
        "listSharedChannelMessagesAfter" => to_value(
            list_shared_channel_messages_after(
                arg_str(args, 0)?,
                arg_i64(args, 1)?,
                arg_i64(args, 2)?,
                args.get(3)
                    .and_then(Value::as_f64)
                    .map(|value| value as i64)
                    .unwrap_or(i64::MAX),
            )
            .map_err(|error| error.message().to_owned())?,
        ),
        "readSharedChannelTail" => {
            to_value(read_shared_channel_tail(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        "initializeSharedChannelCursorAtTail" => {
            let recipient: RuntimeMailboxAddress =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                initialize_shared_channel_cursor_at_tail(arg_str(args, 0)?, &recipient)
                    .map_err(|error| error.message().to_owned())?,
            )
        }
        "advanceSharedChannelCursor" => {
            let recipient: RuntimeMailboxAddress =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            advance_shared_channel_cursor(arg_str(args, 0)?, &recipient, arg_i64(args, 2)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readSharedChannelCursor" => {
            let recipient: RuntimeMailboxAddress =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                read_shared_channel_cursor(arg_str(args, 0)?, &recipient)
                    .map_err(|error| error.message().to_owned())?,
            )
        }
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_request_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "postArchitectRequest" => {
            let input: PostArchitectRequestInput =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(post_architect_request(arg_str(args, 0)?, &input).map_err(|error| error.message().to_owned())?)
        }
        "listPendingArchitectRequests" => to_value(
            list_pending_architect_requests(arg_str(args, 0)?, arg_i64(args, 1)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "claimPendingArchitectRequests" => to_value(
            claim_pending_architect_requests(arg_str(args, 0)?, arg_str(args, 1)?, arg_i64(args, 2)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "renewArchitectRequestClaims" => {
            let ids: Vec<i64> =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            renew_architect_request_claims(arg_str(args, 0)?, &ids, arg_str(args, 2)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "completeArchitectRequest" => {
            complete_architect_request(
                arg_str(args, 0)?,
                arg_i64(args, 1)?,
                arg_str(args, 2)?,
                args.get(3).and_then(Value::as_string),
            )
            .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "postSupervisorRequest" => {
            let input: PostSupervisorRequestInput =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(post_supervisor_request(arg_str(args, 0)?, &input).map_err(|error| error.message().to_owned())?)
        }
        "readSupervisorRequest" => to_value(
            read_supervisor_request(arg_str(args, 0)?, arg_i64(args, 1)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "claimNextSupervisorRequest" => to_value(
            claim_next_supervisor_request(arg_str(args, 0)?, arg_str(args, 1)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "completeSupervisorRequest" => {
            complete_supervisor_request(arg_str(args, 0)?, arg_i64(args, 1)?, arg_str(args, 2)?, arg(args, 3)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "hasPendingSupervisorApprovalRequest" => to_value(
            has_pending_supervisor_approval_request(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?,
        ),
        "recoverSupervisorRequests" => {
            recover_supervisor_requests(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_counter_and_health_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "allocateMultiAgentCounter" => {
            let name = match arg_str(args, 2)?
                .to_utf8()
                .expect("ASCII fixture counter name")
                .as_str()
            {
                "agent" => MultiAgentCounterName::Agent,
                "message" => MultiAgentCounterName::Message,
                other => return Err(pi_js_compat::js_format!("unknown counter {}", other)),
            };
            to_value(
                allocate_multi_agent_counter(arg_str(args, 0)?, arg_str(args, 1)?, name)
                    .map_err(|error| error.message().to_owned())?,
            )
        }
        "writeMultiAgentCounters" => {
            let counters: MultiAgentCounters =
                js_json::from_value(&arg(args, 2)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            write_multi_agent_counters(arg_str(args, 0)?, arg_str(args, 1)?, &counters)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "writeSessionHealth" => {
            let health: SessionHealthRecord =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            write_session_health(arg_str(args, 0)?, &health).map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readSessionHealth" => to_value(
            read_session_health(arg_str(args, 0)?, arg_str(args, 1)?).map_err(|error| error.message().to_owned())?,
        ),
        "readRunningSessionIdByPid" => {
            let pid = u32::try_from(arg_i64(args, 1)?).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                read_running_session_id_by_pid(arg_str(args, 0)?, pid).map_err(|error| error.message().to_owned())?,
            )
        }
        "listSessionHealth" => {
            to_value(list_session_health(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_runtime_mailbox_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "registerRuntimeMailboxListener" => {
            let recipient: RuntimeMailboxAddress =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            let pid = u32::try_from(arg_i64(args, 2)?).map_err(|error| JsString::from(error.to_string()))?;
            let session_path = arg(args, 3)?.as_string();
            let options = arg(args, 4)?;
            let options = RuntimeMailboxRegistrationOptions {
                runtime_instance_id: options
                    .get("runtimeInstanceId")
                    .and_then(Value::as_string)
                    .map(|value| value.to_utf8().expect("ASCII fixture runtime identity")),
                ..Default::default()
            };
            register_runtime_mailbox_listener(arg_str(args, 0)?, &recipient, pid, session_path, options)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readRuntimeMailboxListener" => {
            let recipient: RuntimeMailboxAddress =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                read_runtime_mailbox_listener(arg_str(args, 0)?, &recipient)
                    .map_err(|error| error.message().to_owned())?,
            )
        }
        "listRuntimeMailboxListeners" => {
            to_value(list_runtime_mailbox_listeners(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        "retireRuntimeMailboxListener" => {
            let recipient: RuntimeMailboxAddress =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                retire_runtime_mailbox_listener(
                    arg_str(args, 0)?,
                    &recipient,
                    u32::try_from(arg_i64(args, 2)?).map_err(|error| JsString::from(error.to_string()))?,
                )
                .map_err(|error| error.message().to_owned())?,
            )
        }
        "upsertMultiAgentMailboxMessage" => {
            upsert_multi_agent_mailbox_message(arg_str(args, 0)?, arg_str(args, 1)?, arg_str(args, 2)?, arg(args, 3)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "getMultiAgentMailboxMessageStatus" => to_value(
            get_multi_agent_mailbox_message_status(arg_str(args, 0)?, arg_str(args, 1)?, arg_str(args, 2)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "markMultiAgentMailboxMessageDelivered" => to_value(
            mark_multi_agent_mailbox_message_delivered(arg_str(args, 0)?, arg_str(args, 1)?, arg_str(args, 2)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "markMultiAgentMailboxMessageFailed" => to_value(
            mark_multi_agent_mailbox_message_failed(
                arg_str(args, 0)?,
                arg_str(args, 1)?,
                arg_str(args, 2)?,
                arg_str(args, 3)?,
            )
            .map_err(|error| error.message().to_owned())?,
        ),
        "enqueueStoredRuntimeMailboxMessage" => {
            let input: EnqueueStoredRuntimeMailboxMessageInput =
                js_json::from_value(&arg(args, 1)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                enqueue_stored_runtime_mailbox_message(arg_str(args, 0)?, &input)
                    .map_err(|error| error.message().to_owned())?,
            )
        }
        "listRuntimeMailboxMessages" => {
            to_value(list_runtime_mailbox_messages(arg_str(args, 0)?).map_err(|error| error.message().to_owned())?)
        }
        "readRuntimeMailboxMessage" => to_value(
            read_runtime_mailbox_message(arg_str(args, 0)?, arg_i64(args, 1)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_agent_and_archive_call(function: &str, args: &[Value]) -> Result<Value, JsString> {
    match function {
        "bootstrapMultiAgentAgent" => {
            bootstrap_multi_agent_agent(arg_str(args, 0)?, arg_str(args, 1)?, arg_str(args, 2)?, arg(args, 3)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "readMultiAgentAgent" => to_value(
            read_multi_agent_agent(arg_str(args, 0)?, arg_str(args, 1)?, arg_str(args, 2)?)
                .map_err(|error| error.message().to_owned())?,
        ),
        "readMultiAgentAgents" => {
            let ids: Vec<JsString> =
                js_json::from_value(&arg(args, 2)?.clone()).map_err(|error| JsString::from(error.to_string()))?;
            to_value(
                read_multi_agent_agents(arg_str(args, 0)?, arg_str(args, 1)?, &ids)
                    .map_err(|error| error.message().to_owned())?,
            )
        }
        "readMultiAgentState" => to_value(
            read_multi_agent_state(arg_str(args, 0)?, arg_str(args, 1)?).map_err(|error| error.message().to_owned())?,
        ),
        "listDetachedArtifactAgentsUpdatedAtOrBefore" => to_value(
            list_detached_artifact_agents_updated_at_or_before(
                arg_str(args, 0)?,
                &arg_str(args, 1)?.to_utf8().expect("ASCII fixture timestamp cutoff"),
            )
            .map_err(|error| error.message().to_owned())?,
        ),
        "archiveSession" => {
            archive_session(arg_str(args, 0)?, arg_str(args, 1)?).map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "unarchiveSession" => {
            unarchive_session(arg_str(args, 0)?, arg_str(args, 1)?).map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        "relocateSessionControlData" => {
            relocate_session_control_data(arg_str(args, 0)?, arg_str(args, 1)?, arg_str(args, 2)?)
                .map_err(|error| error.message().to_owned())?;
            Ok(Value::Null)
        }
        other => Err(format!("unsupported function {other}").into()),
    }
}

fn execute_step(step: &Value) -> Result<Value, JsString> {
    if step.get("op").and_then(Value::as_string) != Some(&JsString::from("call")) {
        return Err("only call steps are supported".into());
    }
    let args = step
        .get("args")
        .and_then(Value::as_array)
        .ok_or_else(|| "call args must be an array".to_owned())?;
    let function = args
        .first()
        .and_then(Value::as_string)
        .ok_or_else(|| "call function name missing".to_owned())?;
    let call_args = args
        .get(1)
        .and_then(Value::as_array)
        .ok_or_else(|| "call arguments missing".to_owned())?;
    execute_call(&function.to_utf8().expect("ASCII fixture function name"), call_args)
}

fn metadata(session_path: &str, id: &str) -> Value {
    json!({
        "sessionPath": session_path,
        "id": id,
        "cwd": "/repo",
        "name": "Differential",
        "parentSessionPath": null,
        "archivedAt": null,
        "isArchived": false,
        "isSubagent": false,
        "subagentName": null,
        "modelProvider": null,
        "modelId": null,
        "thinkingLevel": null,
        "createdAt": "2026-06-21T00:00:00.000Z",
        "modifiedAt": "2026-06-21T00:00:00.000Z",
        "messageCount": 2,
        "firstMessage": "hello",
        "allMessagesText": "hello world",
        "indexMessageText": null,
    })
}

fn agent(id: &str, lifecycle: &str, created_at: &str) -> Value {
    json!({
        "id": id,
        "parentId": "main",
        "displayName": "Scout",
        "agentType": "scout",
        "lifecycle": lifecycle,
        "revision": 1,
        "createdAt": created_at,
        "updatedAt": created_at,
        "cwd": "/repo",
        "permission": { "policy": "on-request", "narrowed": true },
    })
}

fn artifact_agent(id: &str, lifecycle: &str, created_at: &str, updated_at: &str, label: &str) -> Value {
    let mut agent = agent(id, lifecycle, created_at);
    let Value::Object(fields) = &mut agent else {
        unreachable!("agent fixture is an object");
    };
    fields.insert("updatedAt".into(), Value::String(updated_at.into()));
    fields.insert(
        "result".into(),
        json!({"fileRefs":[{"label":label,"path":format!("/tmp/{id}.log")}] }),
    );
    fields.insert("futureData".into(), json!({"ordered": ["first", "second"]}));
    agent
}

fn health_record(session_id: &str, pid: u32, status: &str, updated_at: &str) -> Value {
    json!({
        "sessionId": session_id,
        "agentGeneration": 3,
        "pid": pid,
        "lastActiveAt": "2026-06-21T00:00:00.000Z",
        "lastCheckedAt": "2026-06-21T00:00:01.000Z",
        "checkStatus": status,
        "checkedGeneration": 3,
        "checkLatencyMs": 12,
        "updatedAt": updated_at,
    })
}

fn script(db: &str, now: &str) -> Vec<Value> {
    let recipient = json!({"sessionId": "reader", "agentId": null});
    let sender = json!({"sessionId": "sender", "agentId": null});
    let stored = stored_runtime_message_fixture(&recipient, &sender, now);
    let mut steps = vec![
        json!({"op":"call","args":["writeSessionMetadata",[db, metadata("/sessions/a.jsonl", "id-a")]]}),
        json!({"op":"call","args":["writeSessionMetadata",[db, metadata("/sessions/b.jsonl", "id-b")]]}),
        json!({"op":"call","args":["readSessionMetadata",[db, "/sessions/a.jsonl"]]}),
        json!({"op":"call","args":["listSessionMetadata",[db]]}),
        json!({"op":"call","args":["writeSessionModel",[db, "/sessions/a.jsonl", "anthropic", "claude"]]}),
        json!({"op":"call","args":["writeSessionThinkingLevel",[db, "/sessions/a.jsonl", "high"]]}),
        json!({"op":"call","args":["readSessionMetadata",[db, "/sessions/a.jsonl"]]}),
        json!({"op":"call","args":["writeSessionName",[db, "/sessions/a.jsonl", "  Named  "]]}),
        json!({"op":"call","args":["readSessionNameState",[db,"/sessions/a.jsonl"]]}),
        json!({"op":"call","args":["writeSessionGoal",[db, "/sessions/a.jsonl", "{\"objective\":\"ship\"}"]]}),
        json!({"op":"call","args":["readSessionGoal",[db, "/sessions/a.jsonl"]]}),
        json!({"op":"call","args":["archiveSession",[db, "/sessions/b.jsonl"]]}),
        json!({"op":"call","args":["listActiveSessionMetadata",[db]]}),
        json!({"op":"call","args":["listArchivedSessionMetadata",[db]]}),
        json!({"op":"call","args":["unarchiveSession",[db, "/sessions/b.jsonl"]]}),
        json!({"op":"call","args":["recordPromptHistoryEntry",[db, "  first  "]]}),
        json!({"op":"call","args":["recordPromptHistoryEntry",[db, "first"]]}),
        json!({"op":"call","args":["recordPromptHistoryEntry",[db, "second"]]}),
        json!({"op":"call","args":["readPromptHistory",[db, 10]]}),
        json!({"op":"call","args":["readOrMigratePromptHistory",[db, ["one","two","two","three"], 10]]}),
        json!({"op":"call","args":["writeLastMessage",[db, {"role":"assistant","content":"last"}]]}),
        json!({"op":"call","args":["readLastMessage",[db]]}),
        json!({"op":"call","args":["enqueueIncomingMessage",[db, "first"]]}),
        json!({"op":"call","args":["enqueueIncomingMessage",[db, "second"]]}),
        json!({"op":"call","args":["claimLatestIncomingMessage",[db, "session-a"]]}),
        json!({"op":"call","args":["readIncomingMessageStatus",[db, 1]]}),
        json!({"op":"call","args":["completeIncomingMessage",[db, 2]]}),
        json!({"op":"call","args":["readIncomingMessageStatus",[db, 2]]}),
        json!({"op":"call","args":["postSharedChannelMessage",[db, {"sender": {"sessionId":"one","agentId":null}, "body":"  hello  "}]]}),
        json!({"op":"call","args":["postSharedChannelMessage",[db, {"sender": {"sessionId":"two","agentId":"agent"}, "body":"world"}]]}),
        json!({"op":"call","args":["listSharedChannelMessagesAfter",[db, 0, 20]]}),
        json!({"op":"call","args":["readSharedChannelTail",[db]]}),
        json!({"op":"call","args":["initializeSharedChannelCursorAtTail",[db, recipient]]}),
        json!({"op":"call","args":["advanceSharedChannelCursor",[db, recipient, 1]]}),
        json!({"op":"call","args":["readSharedChannelCursor",[db, recipient]]}),
        json!({"op":"call","args":["postArchitectRequest",[db, {"senderSessionId":"sender","projectCwd":"/repo","body":"  question  "}]]}),
        json!({"op":"call","args":["listPendingArchitectRequests",[db, 20]]}),
        json!({"op":"call","args":["claimPendingArchitectRequests",[db, "token", 20]]}),
        json!({"op":"call","args":["renewArchitectRequestClaims",[db, [1], "token"]]}),
        json!({"op":"call","args":["completeArchitectRequest",[db, 1, "token", "sender"]]}),
        json!({"op":"call","args":["postSupervisorRequest",[db, {"senderSessionId":"sender","projectId":"project","kind":"approval_review","payload":{"command":"ls"},"deadlineAt":"2099-01-01T00:00:00.000Z"}]]}),
        json!({"op":"call","args":["postSupervisorRequest",[db, {"senderSessionId":"sender","projectId":"project","kind":"supervisor_advisory","payload":{},"deadlineAt":"2099-01-01T00:00:00.000Z"}]]}),
        json!({"op":"call","args":["hasPendingSupervisorApprovalRequest",[db]]}),
        json!({"op":"call","args":["claimNextSupervisorRequest",[db, "claim"]]}),
        json!({"op":"call","args":["completeSupervisorRequest",[db, 1, "claim", {"kind":"approve","reason":"ok"}]]}),
        json!({"op":"call","args":["readSupervisorRequest",[db, 1]]}),
        json!({"op":"call","args":["allocateMultiAgentCounter",[db, "/sessions/c.jsonl", "agent"]]}),
        json!({"op":"call","args":["allocateMultiAgentCounter",[db, "/sessions/c.jsonl", "agent"]]}),
        json!({"op":"call","args":["allocateMultiAgentCounter",[db, "/sessions/c.jsonl", "message"]]}),
        json!({"op":"call","args":["writeMultiAgentCounters",[db, "/sessions/d.jsonl", {"nextAgentNumber":7,"nextMessageNumber":9}]]}),
        json!({"op":"call","args":["allocateMultiAgentCounter",[db, "/sessions/d.jsonl", "agent"]]}),
        json!({"op":"call","args":["writeSessionHealth",[db, {"sessionId":"health","agentGeneration":3,"pid":42,"lastActiveAt":"2026-06-21T00:00:00.000Z","lastCheckedAt":"2026-06-21T00:00:01.000Z","checkStatus":"timeout","checkedGeneration":2,"checkLatencyMs":12,"updatedAt":"2026-06-21T00:00:02.000Z"}]]}),
        json!({"op":"call","args":["readSessionHealth",[db, "health"]]}),
        json!({"op":"call","args":["listSessionHealth",[db]]}),
        json!({"op":"call","args":["writeSessionHealth",[db, health_record("running-old", 42, "ok", "2026-06-21T00:00:03.000Z")]]}),
        json!({"op":"call","args":["writeSessionHealth",[db, health_record("running-new", 42, "ok", "2026-06-21T00:00:04.000Z")]]}),
        json!({"op":"call","args":["writeSessionHealth",[db, health_record("not-running", 42, "timeout", "2026-06-21T00:00:05.000Z")]]}),
        json!({"op":"call","args":["readRunningSessionIdByPid",[db, 42]]}),
        json!({"op":"call","args":["readRunningSessionIdByPid",[db, 43]]}),
        json!({"op":"call","args":["registerRuntimeMailboxListener",[db, recipient, 4242, "/sessions/reader.jsonl", {"runtimeInstanceId":"{\"pid\":4242,\"startTimeTicks\":7}"}]]}),
        json!({"op":"call","args":["readRuntimeMailboxListener",[db, recipient]]}),
        json!({"op":"call","args":["listRuntimeMailboxListeners",[db]]}),
        json!({"op":"call","args":["retireRuntimeMailboxListener",[db, recipient, 4242]]}),
        json!({"op":"call","args":["upsertMultiAgentMailboxMessage",[db, "/sessions/sender.jsonl", "message_1", {"body":"stored","fromAgentId":"main","id":"message_1","kind":"message","status":"pending","toAgentId":"main"}]]}),
        json!({"op":"call","args":["getMultiAgentMailboxMessageStatus",[db, "/sessions/sender.jsonl", "message_1"]]}),
        json!({"op":"call","args":["markMultiAgentMailboxMessageDelivered",[db, "/sessions/sender.jsonl", "message_1"]]}),
        json!({"op":"call","args":["getMultiAgentMailboxMessageStatus",[db, "/sessions/sender.jsonl", "message_1"]]}),
        json!({"op":"call","args":["enqueueStoredRuntimeMailboxMessage",[db, stored]]}),
        json!({"op":"call","args":["listRuntimeMailboxMessages",[db]]}),
        json!({"op":"call","args":["readRuntimeMailboxMessage",[db, 1]]}),
        json!({"op":"call","args":["bootstrapMultiAgentAgent",[db, "/sessions/agents.jsonl", "agent_1", agent("agent_1", "running", now)]]}),
        json!({"op":"call","args":["bootstrapMultiAgentAgent",[db, "/sessions/agents.jsonl", "agent_2", agent("agent_2", "completed", now)]]}),
        json!({"op":"call","args":["readMultiAgentAgent",[db, "/sessions/agents.jsonl", "agent_1"]]}),
        json!({"op":"call","args":["readMultiAgentAgents",[db, "/sessions/agents.jsonl", ["agent_1","agent_2","missing"]]]}),
        json!({"op":"call","args":["readMultiAgentState",[db, "/sessions/agents.jsonl"]]}),
        json!({"op":"call","args":["relocateSessionControlData",[db, "/sessions/a.jsonl", "/sessions/moved.jsonl"]]}),
        json!({"op":"call","args":["readSessionMetadata",[db, "/sessions/moved.jsonl"]]}),
        json!({"op":"call","args":["readSessionNameState",[db,"/sessions/moved.jsonl"]]}),
    ];
    steps.push(json!({"op":"call","args":["postSharedChannelMessage",[db, {"sender": {"sessionId":"x","agentId":null}, "body":"   "}]]}));
    steps
}

fn stored_runtime_message_fixture(recipient: &Value, sender: &Value, now: &str) -> Value {
    json!({
        "recipient": recipient,
        "sender": sender,
        "kind": "message",
        "storeRef": {"sessionPath": "/sessions/sender.jsonl", "messageId": "message_1"},
        "message": {
            "body": "stored",
            "createdAt": now,
            "fromAgentId": "main",
            "id": "message_1",
            "kind": "message",
            "status": "pending",
            "toAgentId": "main",
            "updatedAt": now,
        },
        "updatedAt": now,
    })
}

fn assert_retained_rows(step: &Value, output: &Value) {
    let function = step["args"][0].as_string().unwrap().to_utf8().unwrap();
    match function.as_str() {
        "enqueueStoredRuntimeMailboxMessage" => {
            assert_eq!(output["ok"], json!(true));
            assert_eq!(output["value"], json!(1));
        }
        "listRuntimeMailboxMessages" => {
            assert_eq!(output["ok"], json!(true));
            let messages = output["value"].as_array().unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0]["body"], json!("stored"));
        }
        "readRuntimeMailboxMessage" => {
            assert_eq!(output["ok"], json!(true));
            assert_eq!(output["value"]["body"], json!("stored"));
        }
        "readMultiAgentAgents" => {
            assert_eq!(output["ok"], json!(true));
            let agents = output["value"].as_array().unwrap();
            assert_eq!(agents.len(), 2);
            assert_eq!(agents[0]["id"], json!("agent_1"));
            assert_eq!(agents[1]["id"], json!("agent_2"));
        }
        _ => {}
    }
}

#[test]
fn operation_scripts_match_the_pinned_typescript_module() {
    let (_directory, rust_db) = temp_db();
    let mut oracle = oracle::TsOracle::spawn("control-db-oracle.mts", "session-names:packages/coding-agent/src");
    let (_oracle_directory, oracle_db) = temp_db();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let request = json!({
        "id": 9001,
        "steps": script(&oracle_db, &now),
    });
    let response = oracle.request(&request);
    assert_eq!(response["ok"], Value::Bool(true), "oracle failed: {response:?}");
    let oracle_outputs = response["output"].as_array().expect("oracle output").clone();
    let rust_steps = script(&rust_db, &now);
    assert_eq!(oracle_outputs.len(), rust_steps.len());

    for (index, step) in rust_steps.iter().enumerate() {
        let expected = &oracle_outputs[index];
        assert_retained_rows(step, expected);
        let actual = execute_step(step);
        match (expected.get("ok"), actual) {
            (Some(Value::Bool(true)), Ok(value)) => {
                let mut expected_value = expected["value"].clone();
                let mut actual_value = value;
                mask_timestamps(&mut expected_value);
                mask_timestamps(&mut actual_value);
                assert_eq!(
                    js_json::stringify_lossless(&expected_value),
                    js_json::stringify_lossless(&actual_value),
                    "step {index} {:?} mismatch",
                    step
                );
            }
            (Some(Value::Bool(false)), Err(error)) => {
                assert_eq!(
                    expected["error"]["message"].as_string(),
                    Some(&error),
                    "step {index} error mismatch"
                );
            }
            (expected_ok, actual) => {
                panic!("step {index} outcome mismatch: expected {expected_ok:?}, got {actual:?}");
            }
        }
    }
}

#[test]
fn prompt_history_migration_matches_trimmed_persisted_rows_bidirectionally() {
    let (_rust_directory, rust_db) = temp_db();
    let (_source_directory, source_db) = temp_db();
    let mut oracle = oracle::TsOracle::spawn("control-db-oracle.mts", "session-names:packages/coding-agent/src");
    let legacy = json!([" one ", "two", "two", "three "]);
    let source = oracle.request(&json!({
        "id": 9201,
        "steps": [
            {"op":"call","args":["readOrMigratePromptHistory",[source_db, legacy, 10]]},
            {"op":"call","args":["readPromptHistory",[source_db, 10]]},
        ],
    }));
    assert_eq!(source["ok"], Value::Bool(true), "source failed: {source:?}");
    let source_outputs = source["output"].as_array().expect("source outputs");
    let rust_migrated = to_value(
        read_or_migrate_prompt_history(
            &rust_db,
            &[" one ".into(), "two".into(), "two".into(), "three ".into()],
            10,
        )
        .expect("native migration"),
    )
    .expect("serialize native result");
    assert_eq!(
        rust_migrated, source_outputs[0]["value"],
        "migration return value differs"
    );

    let rust_reads_source =
        to_value(read_prompt_history(&source_db, 10).expect("read source rows")).expect("serialize source rows");
    assert_eq!(rust_reads_source, source_outputs[1]["value"]);
    let rust_stored =
        to_value(read_prompt_history(&rust_db, 10).expect("read native rows")).expect("serialize native rows");
    let source_reads_rust = oracle.request(&json!({
        "id": 9202,
        "steps": [{"op":"call","args":["readPromptHistory",[rust_db, 10]]}],
    }));
    assert_eq!(
        source_reads_rust["ok"],
        Value::Bool(true),
        "source read failed: {source_reads_rust:?}"
    );
    assert_eq!(source_reads_rust["output"][0]["value"], rust_stored);
}

#[test]
fn detached_artifact_listing_reads_source_and_rust_databases() {
    let (_source_directory, source_db) = temp_db();
    let (_rust_directory, rust_db) = temp_db();
    let mut oracle = oracle::TsOracle::spawn("control-db-oracle.mts", "session-names:packages/coding-agent/src");
    let base = pi_js_compat::date::js_now_millis() as i64 - 10_000;
    let time = |seconds: i64| pi_coding_agent::utils::iso_time::format_iso_millis(base + seconds * 1_000);
    let created = time(0);
    let agents = [
        artifact_agent("eligible-bash", "completed", &created, &time(1), "Bash output"),
        artifact_agent("eligible-pyrun", "failed", &created, &time(2), "Pyrun output"),
        artifact_agent("excluded-label", "completed", &created, &time(1), "Other"),
        artifact_agent("excluded-running", "running", &created, &time(1), "Bash output"),
        artifact_agent("excluded-new", "completed", &created, &time(10), "Bash output"),
    ];
    let session_path = "/sessions/artifacts.jsonl";
    let cutoff = time(5);
    let mut source_steps = agents
        .iter()
        .map(|agent| {
            json!({"op":"call","args":["bootstrapMultiAgentAgent",[source_db, session_path, agent["id"], agent]]})
        })
        .collect::<Vec<_>>();
    source_steps.push(json!({"op":"call","args":["listDetachedArtifactAgentsUpdatedAtOrBefore",[source_db, cutoff]]}));
    let source_response = oracle.request(&json!({"id": 9203, "steps": source_steps}));
    assert_eq!(
        source_response["ok"],
        Value::Bool(true),
        "source failed: {source_response:?}"
    );
    let source_outputs = source_response["output"].as_array().expect("source outputs");
    let source_records = source_outputs.last().expect("listing output")["value"].clone();

    for agent in &agents {
        bootstrap_multi_agent_agent(
            &rust_db,
            session_path,
            agent["id"].as_string().expect("agent id"),
            agent,
        )
        .expect("native bootstrap");
    }
    for path in [&source_db, &rust_db] {
        assert!(
            read_multi_agent_agent(path, session_path, "excluded-label")
                .unwrap()
                .is_some(),
            "label exclusion must not be caused by retention"
        );
    }
    let rust_reads_source = to_value(
        list_detached_artifact_agents_updated_at_or_before(&source_db, &cutoff).expect("native read of source rows"),
    )
    .expect("serialize native listing");
    assert_eq!(rust_reads_source, source_records, "native read of source rows differs");

    let rust_records =
        to_value(list_detached_artifact_agents_updated_at_or_before(&rust_db, &cutoff).expect("native listing"))
            .expect("serialize native records");
    let source_reads_rust = oracle.request(&json!({
        "id": 9204,
        "steps": [{"op":"call","args":["listDetachedArtifactAgentsUpdatedAtOrBefore",[rust_db, cutoff]]}],
    }));
    assert_eq!(
        source_reads_rust["ok"],
        Value::Bool(true),
        "source read failed: {source_reads_rust:?}"
    );
    assert_eq!(
        source_reads_rust["output"][0]["value"], rust_records,
        "source read of native rows differs"
    );
    assert_eq!(rust_records, source_records, "source and native databases differ");
    let records = rust_records.as_array().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["agent"]["id"], json!("eligible-bash"));
    assert_eq!(records[1]["agent"]["id"], json!("eligible-pyrun"));
    // Source/native readers see every ID, even nonterminal rows with no matching artifact label.
    let ids: std::collections::HashSet<JsString> = agents
        .iter()
        .map(|agent| agent["id"].as_string().unwrap().clone())
        .collect();
    for db in [&source_db, &rust_db] {
        let source =
            oracle.request(&json!({"id":9205,"steps":[{"op":"callSet","args":["listMultiAgentAgentIds",[db]]}]}));
        let raw = source["output"][0]["value"].as_array().unwrap();
        let source_ids: std::collections::HashSet<_> = raw.iter().map(|id| id.as_string().unwrap().clone()).collect();
        assert_eq!(source_ids, ids);
        assert_eq!(list_multi_agent_agent_ids(db).unwrap(), ids);
    }
}

#[test]
fn unsupported_future_schema_errors_match() {
    let (_directory, db) = temp_db();
    let connection = create_sqlite_database(&db).expect("open");
    connection.execute_batch("PRAGMA user_version = 99").expect("version");
    drop(connection);
    let mut oracle = oracle::TsOracle::spawn("control-db-oracle.mts", "session-names:packages/coding-agent/src");
    let response = oracle.request(&json!({
        "id": 9002,
        "steps": [{"op":"call","args":["readSessionHealth",[db.clone(), "missing"]]}],
    }));
    let oracle_message = response["output"][0]["error"]["message"]
        .as_string()
        .unwrap()
        .to_owned();
    let error = read_session_health(&db, &JsString::from("missing")).expect_err("future schema");
    assert_eq!(*error.message(), oracle_message);
}

#[test]
fn empty_channel_body_error_matches() {
    let (_directory, db) = temp_db();
    let mut oracle = oracle::TsOracle::spawn("control-db-oracle.mts", "session-names:packages/coding-agent/src");
    let response = oracle.request(&json!({
        "id": 9003,
        "steps": [{"op":"call","args":["postSharedChannelMessage",[db.clone(), {"sender": {"sessionId":"x","agentId":null}, "body":"   "}]]}],
    }));
    let oracle_message = response["output"][0]["error"]["message"]
        .as_string()
        .unwrap()
        .to_owned();
    let error = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "x".into(),
                agent_id: None,
            },
            body: "   ".into(),
        },
    )
    .expect_err("empty");
    assert_eq!(*error.message(), oracle_message);
}
