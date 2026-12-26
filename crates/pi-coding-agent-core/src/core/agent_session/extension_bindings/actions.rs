//! `ExtensionActions` callbacks that let extensions send messages, append entries, call tools and
//! commands, and read or change the session name, label, active tools, model and thinking level.

use super::*;

pub(super) fn extension_actions(weak: Weak<Inner>) -> ExtensionActions {
    let send_message = extension_action_send_message(weak.clone());
    let send_user_message = extension_action_send_user_message(weak.clone());
    let append_entry = extension_action_append_entry(weak.clone());
    let request_resume_continuation = extension_action_request_resume_continuation(weak.clone());
    let set_session_name = extension_action_set_session_name(weak.clone());
    let get_session_name = extension_action_get_session_name(weak.clone());
    let set_label = extension_action_set_label(weak.clone());
    let get_active_tools = extension_action_get_active_tools(weak.clone());
    let get_all_tools = extension_action_get_all_tools(weak.clone());
    let set_active_tools = extension_action_set_active_tools(weak.clone());
    let call_tool = extension_action_call_tool(weak.clone());
    let call_command = extension_action_call_command(weak.clone());
    let refresh_tools = extension_action_refresh_tools(weak.clone());
    let get_commands = extension_action_get_commands(weak.clone());
    let set_model = extension_action_set_model(weak.clone());
    let get_thinking_level = extension_action_get_thinking_level(weak.clone());
    let set_thinking_level = extension_action_set_thinking_level(weak);

    ExtensionActions {
        send_message,
        send_user_message,
        append_entry,
        request_resume_continuation,
        set_session_name,
        get_session_name,
        set_label,
        get_active_tools,
        get_all_tools,
        set_active_tools,
        call_tool,
        call_command,
        refresh_tools,
        get_commands,
        set_model,
        get_thinking_level,
        set_thinking_level,
    }
}

fn extension_action_send_message(weak: Weak<Inner>) -> crate::core::extensions::types::SendMessageHandler {
    Arc::new(
        move |message: crate::core::extensions::types::CustomMessagePayload,
              options: Option<crate::core::extensions::types::SendMessageOptions>| {
            let Some(inner) = weak.upgrade() else {
                return Ok(());
            };
            let session = AgentSession { inner };
            send_custom_message_from_extension(&session, message, options.as_ref())
        },
    )
}

fn extension_action_send_user_message(weak: Weak<Inner>) -> crate::core::extensions::types::SendUserMessageHandler {
    Arc::new(
        move |content: UserMessageContent, options: Option<crate::core::extensions::types::SendUserMessageOptions>| {
            let Some(inner) = weak.upgrade() else {
                return Ok(());
            };
            let session = AgentSession { inner };
            send_user_message_from_extension(&session, content, options.as_ref())
        },
    )
}

fn extension_action_append_entry(weak: Weak<Inner>) -> crate::core::extensions::types::AppendEntryHandler {
    Arc::new(move |custom_type: &JsString, data: Option<JsValue>| {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        let session = AgentSession { inner };
        let entry_id = {
            let mut manager = session.session_manager();
            // A loop can be started before the first conversation message. Its timer must
            // survive a restart even when the normal lazy transcript flush has not happened.
            if custom_type == "loop" {
                manager
                    .persist_for_recovery()
                    .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
            }
            manager
                .append_custom_entry(custom_type, data)
                .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?
        };
        let entry = session.session_manager().get_entry(&entry_id).cloned();
        if let Some(entry) = entry {
            session.emit(&AgentSessionEvent::EntryAppended(EntryAppendedEvent {
                event_type: "entry_appended",
                entry,
            }));
        }
        Ok(())
    })
}

fn extension_action_request_resume_continuation(
    weak: Weak<Inner>,
) -> Arc<dyn Fn(JsString) -> Result<(), String> + Send + Sync> {
    Arc::new(move |prompt| {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }.request_resume_continuation(prompt);
        }
        Ok(())
    })
}

fn extension_action_set_session_name(weak: Weak<Inner>) -> crate::core::extensions::types::SetSessionNameHandler {
    Arc::new(move |name: &JsString, expected_revision| {
        let Some(inner) = weak.upgrade() else {
            return Err(crate::core::extensions::types::HandlerError::new(
                "Session is no longer available",
            ));
        };
        AgentSession { inner }
            .set_session_name(Some(name), expected_revision)
            .map_err(|failure| crate::core::extensions::types::HandlerError::new(failure.message()))
    })
}

fn extension_action_get_session_name(weak: Weak<Inner>) -> crate::core::extensions::types::GetSessionNameHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.session_name()),
        None => Ok(None),
    })
}

fn extension_action_set_label(weak: Weak<Inner>) -> crate::core::extensions::types::SetLabelHandler {
    Arc::new(move |entry_id: &JsString, label: Option<&JsString>| {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        AgentSession { inner }
            .session_manager()
            .append_label_change(entry_id, label)
            .map(|_| ())
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))
    })
}

fn extension_action_get_active_tools(weak: Weak<Inner>) -> crate::core::extensions::types::GetActiveToolsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.get_active_tool_names()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_get_all_tools(weak: Weak<Inner>) -> crate::core::extensions::types::GetAllToolsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(lock(&inner.tool_definitions)
            .iter()
            .map(|(_, entry)| extension_tool_info(entry))
            .collect()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_set_active_tools(weak: Weak<Inner>) -> crate::core::extensions::types::SetActiveToolsHandler {
    Arc::new(move |tool_names: &[String]| {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .set_active_tools_by_name(tool_names)
                .map_err(crate::core::extensions::types::HandlerError::from)?;
        }
        Ok(())
    })
}

fn extension_action_call_tool(weak: Weak<Inner>) -> crate::core::extensions::types::CallToolHandler {
    Arc::new(
        move |name: String, params: JsValue, signal: Option<AbortSignal>, tool_call_id: Option<String>| {
            let Some(inner) = weak.upgrade() else {
                return Box::pin(async {
                    Err(crate::core::extensions::types::HandlerError::new("Session is disposed"))
                });
            };
            let session = AgentSession { inner };
            Box::pin(async move { session.call_active_tool(&name, params, signal, tool_call_id).await })
        },
    )
}

fn extension_action_call_command(weak: Weak<Inner>) -> crate::core::extensions::types::CallCommandHandler {
    Arc::new(move |name: JsString, args: Option<JsString>| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async { Err(crate::core::extensions::types::HandlerError::new("Session is disposed")) });
        };
        let session = AgentSession { inner };
        Box::pin(async move {
            let runner = session.extension_runner();
            let Some(command) = runner.get_prompt_command(&name) else {
                return Err(crate::core::extensions::types::HandlerError::new(
                    pi_js_compat::js_format!("Command not found: {}", name),
                ));
            };
            let context = session.create_command_context_for(&name);
            (command.handler)(args.unwrap_or_default(), context)
                .await
                .map(|()| None)
        })
    })
}

fn extension_action_refresh_tools(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Result<(), crate::core::extensions::types::HandlerError> + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .refresh_tool_registry(None, false)
                .map_err(crate::core::extensions::types::HandlerError::from)?;
        }
        Ok(())
    })
}

fn extension_action_get_commands(weak: Weak<Inner>) -> crate::core::extensions::types::GetCommandsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.slash_commands()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_set_model(weak: Weak<Inner>) -> crate::core::extensions::types::SetModelHandler {
    Arc::new(move |model: Model| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async { Ok(false) });
        };
        let session = AgentSession { inner };
        Box::pin(async move {
            if !session.model_registry().has_configured_auth(&model)? {
                return Ok(false);
            }
            session
                .set_model(model)
                .await
                .map(|()| true)
                .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))
        })
    })
}

fn extension_action_get_thinking_level(weak: Weak<Inner>) -> crate::core::extensions::types::GetThinkingLevelHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.thinking_level()),
        None => Ok(ThinkingLevel::Off),
    })
}

fn extension_action_set_thinking_level(weak: Weak<Inner>) -> crate::core::extensions::types::SetThinkingLevelHandler {
    Arc::new(move |level: ThinkingLevel| {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .set_thinking_level(level)
                .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        }
        Ok(())
    })
}

// Completion is inside the catch; the error callback is not.
