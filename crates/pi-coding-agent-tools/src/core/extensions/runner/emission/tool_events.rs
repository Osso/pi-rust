//! Tool results, calls, gates and approval decisions.

use super::*;

impl ExtensionRunner {
    pub async fn emit_tool_result(&self, event: ToolResultEvent) -> Option<ToolResultEventResult> {
        let ctx = self.create_context();
        let mut current_event = event;
        let mut modified = false;

        for (extension, handler) in self.live_handlers(|state| &state.handlers.tool_result) {
            if self.assert_active().is_err() {
                return None;
            }
            match handler.call(current_event.clone(), ctx.clone()).await {
                Ok(Some(handler_result)) => {
                    if let Some(content) = handler_result.content {
                        current_event.content = content;
                        modified = true;
                    }
                    if let Some(details) = handler_result.details {
                        current_event.details = Some(details);
                        modified = true;
                    }
                    if let Some(is_error) = handler_result.is_error {
                        current_event.is_error = is_error;
                        modified = true;
                    }
                }
                Ok(None) => {}
                Err(error) => self.emit_handler_error(extension, "tool_result", error),
            }
        }

        if !modified {
            return None;
        }
        Some(ToolResultEventResult {
            content: Some(current_event.content),
            details: current_event.details,
            is_error: Some(current_event.is_error),
            usage: None,
        })
    }

    fn registered_tool_approval_authority_target(&self) -> Result<Option<JsString>, HandlerError> {
        let registrations: Vec<JsString> = self
            .extensions
            .iter()
            .filter_map(|extension| extension.read().tool_approval_authority.clone())
            .collect();
        match registrations.as_slice() {
            [] => Ok(None),
            [authority_target] if !authority_target.is_empty() => Ok(Some(authority_target.clone())),
            _ => Err(HandlerError::new(
                "Invalid or conflicting tool approval authority registrations",
            )),
        }
    }

    fn find_tool_approval_authority_extension(&self) -> Result<Option<Extension>, HandlerError> {
        let Some(authority_target) = self.registered_tool_approval_authority_target()? else {
            return Ok(None);
        };
        let cwd = self.live().cwd.clone();
        let authority_path = resolve_path(
            &authority_target,
            &cwd,
            &super::super::super::loader::normalize_unicode_space_options(),
        )?;
        let authority = self
            .extensions
            .iter()
            .find(|extension| extension.read().resolved_path == authority_path)
            .cloned();
        let has_loaded_handlers = authority
            .as_ref()
            .is_some_and(|extension| !extension.read().handlers.tool_call.is_empty());
        if has_loaded_handlers {
            return Ok(authority);
        }
        Err(HandlerError::new(pi_js_compat::js_format!(
            "Tool approval authority has no loaded tool_call handlers: {}",
            authority_path
        )))
    }

    pub async fn emit_tool_approval_authority(
        &self,
        event: &mut ToolCallEvent,
    ) -> Result<Option<ToolCallEventResult>, HandlerError> {
        let Some(authority) = self.find_tool_approval_authority_extension()? else {
            return Ok(None);
        };
        let ctx = self.create_context();
        for handler in authority.live_registrations(|state| &state.handlers.tool_call) {
            if let Some(result) = handler.call(event.clone(), ctx.clone()).await? {
                if let Some(input) = &result.input {
                    event.input = input.clone();
                }
                if result.block == Some(true) {
                    return Ok(Some(result));
                }
            }
        }
        Ok(Some(ToolCallEventResult {
            block: Some(false),
            ..Default::default()
        }))
    }

    pub async fn emit_tool_call(&self, event: &mut ToolCallEvent) -> Result<Option<ToolCallEventResult>, HandlerError> {
        let ctx = self.create_context();
        let mut result = None;
        for extension in &self.extensions {
            for handler in extension.live_registrations(|state| &state.handlers.tool_call) {
                let handler_result = handler.call(event.clone(), ctx.clone()).await?;
                if let Some(handler_result) = handler_result {
                    if let Some(input) = &handler_result.input {
                        event.input = input.clone();
                    }
                    if handler_result.block == Some(true) {
                        return Ok(Some(handler_result));
                    }
                    result = Some(handler_result);
                }
            }
        }
        Ok(result)
    }

    pub async fn emit_tool_gates(
        &self,
        event: &mut ToolCallEvent,
    ) -> Result<Option<ToolCallEventResult>, HandlerError> {
        let ctx = self.create_context();
        for extension in &self.extensions {
            for gate in extension.live_registrations(|state| &state.tool_gates) {
                let result = gate.call(event.clone(), ctx.clone()).await?;
                if let Some(result) = &result
                    && let Some(input) = &result.input
                {
                    event.input = input.clone();
                }
                if result.as_ref().is_some_and(|result| result.block == Some(true)) {
                    return Ok(result);
                }
            }
        }
        Ok(None)
    }

    pub async fn emit_approval_reviewers(
        &self,
        event: &mut ToolCallEvent,
    ) -> Result<Option<ApprovalReviewerResult>, HandlerError> {
        let ctx = self.create_context();
        for extension in &self.extensions {
            for reviewer in extension.live_registrations(|state| &state.approval_reviewers) {
                let result = reviewer.call(event.clone(), ctx.clone()).await?;
                let decision = apply_approval_reviewer_result(event, result);
                if decision.is_some() {
                    return Ok(decision);
                }
            }
        }
        Ok(None)
    }
}

fn apply_approval_reviewer_result(
    event: &mut ToolCallEvent,
    result: Option<ApprovalReviewerResult>,
) -> Option<ApprovalReviewerResult> {
    let result = result?;
    if let ApprovalReviewerResult::Allow {
        updated_input: Some(updated_input),
    } = &result
    {
        replace_tool_input(&mut event.input, updated_input);
    }
    Some(result)
}

fn replace_tool_input(target: &mut JsObject, source: &JsObject) {
    target.clear();
    for (key, value) in source {
        target.insert(key.clone(), value.clone());
    }
}
