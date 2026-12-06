//! Extension contracts.
//!
//! The extension entry point is a Rust factory receiving [`ExtensionApi`].

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use pi_agent_core::agent::types::AgentMessage;
pub use pi_agent_core::agent::types::{AgentToolResult, AgentToolUpdateCallback};
use pi_agent_core::harness::types::ThinkingLevel;
pub use pi_agent_core::harness::types::ToolExecutionMode;
use pi_ai::types::{AssistantMessageEvent, ImageContent, Model, TextOrImageContent, ToolCallExecution, Usage};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_tui::keybindings::KeyId;
use pi_tui::tui::ComponentRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::detached_job_runner::DetachedJobLifecycleController;
use crate::core::event_bus::EventBus;
pub use crate::core::exec::{ExecOptions, ExecResult};
pub use crate::core::footer_data_provider::ExtensionStatus;
use crate::core::footer_data_provider::FooterDataProvider;
pub use crate::core::keybindings::KeybindingsManager;
use crate::core::model_registry::ModelRegistry;
use crate::core::model_registry::ProviderConfigInput;
use crate::core::model_resolver::ScopedModel;
use crate::core::multi_agent_store::MultiAgentStore;
use crate::core::permissions::presets::{SandboxProfileName, SandboxProfileScope};
use crate::core::session_control_db::{RuntimeMailboxMessage, SessionNameWriteResult};
use crate::core::session_manager::{
    BranchSummaryEntry, CompactionEntry, CustomEntry, SessionEntry, SharedSessionManager,
};
use crate::core::settings_manager::SettingsManager;
pub use crate::core::slash_commands::{SlashCommandInfo, SlashCommandSource};
pub use crate::core::source_info::SourceInfo;
pub use crate::core::system_prompt::BuildSystemPromptOptions;
use crate::core::tool_detach_registry::ToolDetachRegistry;
use crate::modes::interactive::theme::{Theme, current_theme};

use super::extension_runtime::ExtensionRuntime;

mod actions;
mod api;
mod context;
mod event_results;
mod events;
mod tools;
mod ui_context;

pub use actions::*;
pub use api::*;
pub use context::*;
pub use event_results::*;
pub use events::*;
pub use tools::*;
pub use ui_context::*;

/// Boxed, sendable future used by every asynchronous extension callback.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Quit-time callback that stops transcript writers before deletion.
pub type CloseTranscriptHandler = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

pub use pi_coding_agent_tool_support::core::extensions::types::HandlerError;

/// Typed handler for one event/result pair.
///
/// Events are passed by value (a cheap `Clone` snapshot); contexts are cheap
/// clones of the runner's shared live state. Handlers return result patches
/// instead of mutating shared state.
pub trait Handler<E, R>: Send + Sync {
    fn call(&self, event: E, ctx: ExtensionContext) -> BoxFuture<'static, Result<Option<R>, HandlerError>>;
}

impl<E, R, F> Handler<E, R> for F
where
    E: Send + 'static,
    R: Send + 'static,
    F: Fn(E, ExtensionContext) -> BoxFuture<'static, Result<Option<R>, HandlerError>> + Send + Sync,
{
    fn call(&self, event: E, ctx: ExtensionContext) -> BoxFuture<'static, Result<Option<R>, HandlerError>> {
        self(event, ctx)
    }
}

impl<E, R, T: Handler<E, R> + ?Sized> Handler<E, R> for Arc<T> {
    fn call(&self, event: E, ctx: ExtensionContext) -> BoxFuture<'static, Result<Option<R>, HandlerError>> {
        (**self).call(event, ctx)
    }
}

pub type HandlerHandle<E, R> = Arc<dyn Handler<E, R> + Send + Sync>;

pub type CompactCompleteCallback = Arc<dyn Fn(&CompactionResult) -> Result<(), CallbackError> + Send + Sync>;
pub type CompactErrorCallback = Arc<dyn Fn(&CallbackError) -> Result<(), CallbackError> + Send + Sync>;
pub type SessionSetupCallback =
    Arc<dyn Fn(SharedSessionManager) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;
pub type WithSessionCallback =
    Arc<dyn Fn(ReplacedSessionContext) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;
pub type RelocateCallback = Arc<dyn Fn(&JsString) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;
pub type ActivateToolResultRelocationHandler =
    Arc<dyn Fn() -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;

#[derive(Clone)]
pub(super) struct ToolResultRelocationHandlers {
    pub(super) prepare: RelocateCallback,
    pub(super) activate: ActivateToolResultRelocationHandler,
}
pub type NewSessionCallback = Arc<
    dyn Fn(Option<NewSessionOptions>) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>>
        + Send
        + Sync,
>;
pub type ForkCallback = Arc<
    dyn Fn(JsString, Option<ForkOptions>) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>>
        + Send
        + Sync,
>;
pub type NavigateTreeCallback = Arc<
    dyn Fn(JsString, Option<NavigateTreeOptions>) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>>
        + Send
        + Sync,
>;
pub type SwitchSessionCallback = Arc<
    dyn Fn(JsString, Option<SwitchSessionOptions>) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>>
        + Send
        + Sync,
>;
pub type ReplacedSendMessageCallback = Arc<
    dyn Fn(CustomMessagePayload, Option<SendMessageOptions>) -> BoxFuture<'static, Result<(), HandlerError>>
        + Send
        + Sync,
>;
pub type ReplacedSendUserMessageCallback = Arc<
    dyn Fn(UserMessageContent, Option<SendUserMessageOptions>) -> BoxFuture<'static, Result<(), HandlerError>>
        + Send
        + Sync,
>;
pub type ContextShortcutHandler =
    Arc<dyn Fn(ExtensionContext) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;
// Propagate immediate provider registration failures.
pub type RegisterProviderCallback = Arc<dyn Fn(&str, &ProviderConfig) -> Result<(), CallbackError> + Send + Sync>;
pub type UnregisterProviderCallback = Arc<dyn Fn(&str) -> Result<(), CallbackError> + Send + Sync>;
pub type RegisterProviderHandler =
    Arc<dyn Fn(&str, &ProviderConfig, Option<&JsString>) -> Result<(), CallbackError> + Send + Sync>;
pub type UnregisterProviderRuntimeCallback =
    Arc<dyn Fn(&str, Option<&JsString>) -> Result<(), CallbackError> + Send + Sync>;

pub trait ApprovalReviewer: Send + Sync {
    fn call(
        &self,
        event: ToolCallEvent,
        ctx: ExtensionContext,
    ) -> BoxFuture<'static, Result<Option<ApprovalReviewerResult>, HandlerError>>;
}

impl<F> ApprovalReviewer for F
where
    F: Fn(ToolCallEvent, ExtensionContext) -> BoxFuture<'static, Result<Option<ApprovalReviewerResult>, HandlerError>>
        + Send
        + Sync,
{
    fn call(
        &self,
        event: ToolCallEvent,
        ctx: ExtensionContext,
    ) -> BoxFuture<'static, Result<Option<ApprovalReviewerResult>, HandlerError>> {
        self(event, ctx)
    }
}

pub trait ToolGate: Send + Sync {
    fn call(
        &self,
        event: ToolCallEvent,
        ctx: ExtensionContext,
    ) -> BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>>;
}

impl<F> ToolGate for F
where
    F: Fn(ToolCallEvent, ExtensionContext) -> BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>>
        + Send
        + Sync,
{
    fn call(
        &self,
        event: ToolCallEvent,
        ctx: ExtensionContext,
    ) -> BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>> {
        self(event, ctx)
    }
}

pub type ApprovalReviewerHandle = Arc<dyn ApprovalReviewer + Send + Sync>;
pub type ToolGateHandle = Arc<dyn ToolGate + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handler_error_round_trip_preserves_raw_callback_rejections() {
        use pi_js_compat::abort::AbortReason;
        use pi_js_compat::js_json::JsObject;
        use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
        let raw = JsString::from_utf16(vec![114, 97, 119, 32, 0xd800]);
        for rejection in [
            AbortReason::Value(JsValue::String(raw.clone())),
            AbortReason::Value(JsValue::Object(JsObject::from([(
                raw.clone(),
                JsValue::Array(vec![JsValue::Null, JsValue::Bool(false)]),
            )]))),
            AbortReason::Error(
                NativeNodeError::from_constructor(NativeErrorClass::TypeError, raw.clone())
                    .with_property("code", JsValue::String(raw)),
            ),
        ] {
            let callback = pi_ai::request::CallbackError::from_rejection(rejection.clone());
            let handler = HandlerError::from(callback.clone());
            let restored = pi_ai::request::CallbackError::from(handler);
            assert_eq!(restored.thrown_value(), rejection);
            assert_eq!(restored.message, callback.message);
            assert_eq!(restored.name, callback.name);
        }
    }

    #[test]
    fn extension_ui_done_clones_share_local_callback_state() {
        let values = Rc::new(RefCell::new(Vec::new()));
        let captured = Rc::clone(&values);
        let done = ExtensionUiDone::new(Rc::new(move |value| captured.borrow_mut().push(value)));
        let cloned = done.clone();
        drop(done);
        cloned.call(Some(pi_js_compat::js_json!("closed")));
        cloned.call(None);
        assert_eq!(*values.borrow(), vec![Some(pi_js_compat::js_json!("closed")), None]);
    }
}
