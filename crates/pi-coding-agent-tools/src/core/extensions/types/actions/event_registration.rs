//! Extension API event handler registration.

use super::*;

impl ExtensionApi {
    fn push_handler<E, R>(
        &self,
        select: impl Fn(&mut ExtensionHandlers) -> &mut Vec<HandlerHandle<E, R>>,
        handler: impl Handler<E, R> + 'static,
    ) -> Result<(), String> {
        self.runtime.assert_active()?;
        let mut extension = self.extension_lock();
        select(&mut extension.handlers).push(Arc::new(handler));
        Ok(())
    }

    pub fn on_project_trust(&self, handler: impl ProjectTrustHandler + 'static) -> Result<(), String> {
        self.runtime.assert_active()?;
        self.extension_lock().handlers.project_trust.push(Arc::new(handler));
        Ok(())
    }

    pub fn on_resources_discover(
        &self,
        handler: impl Handler<ResourcesDiscoverEvent, ResourcesDiscoverResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.resources_discover, handler)
    }

    pub fn on_session_start(&self, handler: impl Handler<SessionStartEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_start, handler)
    }

    pub fn on_session_info_changed(
        &self,
        handler: impl Handler<SessionInfoChangedEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_info_changed, handler)
    }

    pub fn on_session_before_switch(
        &self,
        handler: impl Handler<SessionBeforeSwitchEvent, SessionBeforeSwitchResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_before_switch, handler)
    }

    pub fn on_session_before_fork(
        &self,
        handler: impl Handler<SessionBeforeForkEvent, SessionBeforeForkResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_before_fork, handler)
    }

    pub fn on_session_before_compact(
        &self,
        handler: impl Handler<SessionBeforeCompactEvent, SessionBeforeCompactResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_before_compact, handler)
    }

    pub fn on_compaction(
        &self,
        handler: impl Handler<CompactionEvent, CompactionEventResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.compaction, handler)
    }

    pub fn on_background_compaction_start(
        &self,
        handler: impl Handler<BackgroundCompactionStartEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.background_compaction_start, handler)
    }

    pub fn on_background_compaction_end(
        &self,
        handler: impl Handler<BackgroundCompactionEndEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.background_compaction_end, handler)
    }

    pub fn on_session_compaction_source(
        &self,
        handler: impl Handler<SessionCompactionSourceEvent, SessionCompactionSourceResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_compaction_source, handler)
    }

    pub fn on_session_compact(&self, handler: impl Handler<SessionCompactEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_compact, handler)
    }

    pub fn on_session_shutdown(&self, handler: impl Handler<SessionShutdownEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_shutdown, handler)
    }

    pub fn on_runtime_mailbox(
        &self,
        handler: impl Handler<RuntimeMailboxEvent, RuntimeMailboxEventResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.runtime_mailbox, handler)
    }

    pub fn on_session_before_tree(
        &self,
        handler: impl Handler<SessionBeforeTreeEvent, SessionBeforeTreeResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_before_tree, handler)
    }

    pub fn on_session_tree(&self, handler: impl Handler<SessionTreeEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.session_tree, handler)
    }

    pub fn on_context(&self, handler: impl Handler<ContextEvent, ContextEventResult> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.context, handler)
    }

    pub fn on_before_provider_request(
        &self,
        handler: impl Handler<BeforeProviderRequestEvent, JsValue> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.before_provider_request, handler)
    }

    pub fn on_after_provider_response(
        &self,
        handler: impl Handler<AfterProviderResponseEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.after_provider_response, handler)
    }

    pub fn on_before_agent_start(
        &self,
        handler: impl Handler<BeforeAgentStartEvent, BeforeAgentStartEventResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.before_agent_start, handler)
    }

    pub fn on_agent_start(&self, handler: impl Handler<AgentStartEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.agent_start, handler)
    }

    pub fn on_model_request_start(
        &self,
        handler: impl Handler<ModelRequestStartEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.model_request_start, handler)
    }
    pub fn on_model_request_end(
        &self,
        handler: impl Handler<ModelRequestEndEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.model_request_end, handler)
    }

    pub fn on_agent_end(&self, handler: impl Handler<AgentEndEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.agent_end, handler)
    }

    pub fn on_agent_settled(&self, handler: impl Handler<AgentSettledEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.agent_settled, handler)
    }

    pub fn on_turn_start(&self, handler: impl Handler<TurnStartEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.turn_start, handler)
    }

    pub fn on_turn_end(&self, handler: impl Handler<TurnEndEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.turn_end, handler)
    }

    pub fn on_message_update(&self, handler: impl Handler<MessageUpdateEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.message_update, handler)
    }

    pub fn on_message_end(
        &self,
        handler: impl Handler<MessageEndEvent, MessageEndEventResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.message_end, handler)
    }

    pub fn on_tool_execution_start(
        &self,
        handler: impl Handler<ToolExecutionStartEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.tool_execution_start, handler)
    }

    pub fn on_tool_execution_update(
        &self,
        handler: impl Handler<ToolExecutionUpdateEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.tool_execution_update, handler)
    }

    pub fn on_tool_execution_end(
        &self,
        handler: impl Handler<ToolExecutionEndEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.tool_execution_end, handler)
    }

    pub fn on_model_select(&self, handler: impl Handler<ModelSelectEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.model_select, handler)
    }

    pub fn on_thinking_level_select(
        &self,
        handler: impl Handler<ThinkingLevelSelectEvent, ()> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.thinking_level_select, handler)
    }

    pub fn on_tool_call(
        &self,
        handler: impl Handler<ToolCallEvent, ToolCallEventResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.tool_call, handler)
    }

    pub fn on_tool_result(
        &self,
        handler: impl Handler<ToolResultEvent, ToolResultEventResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.tool_result, handler)
    }

    pub fn on_user_bash(
        &self,
        handler: impl Handler<UserBashEvent, UserBashEventResult> + 'static,
    ) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.user_bash, handler)
    }

    pub fn on_input(&self, handler: impl Handler<InputEvent, InputEventResult> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.input, handler)
    }

    pub fn on_input_accepted(&self, handler: impl Handler<InputAcceptedEvent, ()> + 'static) -> Result<(), String> {
        self.push_handler(|handlers| &mut handlers.input_accepted, handler)
    }
}
