//! Extension contracts.
//!
//! The extension entry point is a Rust factory receiving [`ExtensionApi`].

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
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
mod scheduled_resume;
mod tools;
mod ui_context;

pub use actions::*;
pub use api::*;
pub use context::*;
pub use event_results::*;
pub use events::*;
pub use scheduled_resume::*;
pub use tools::*;
pub use ui_context::*;

/// Boxed, sendable future used by every asynchronous extension callback.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Quit-time callback that stops transcript writers before deletion.
pub type CloseTranscriptHandler = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

pub use pi_coding_agent_tool_support::core::extensions::types::HandlerError;

pub const WORKER_REQUEST_CAP: usize = 1024 * 1024;

/// Private stdio connection to the daemon that owns this worker.
pub type WorkerRpc = Arc<dyn WorkerTransport>;

/// The daemon pipe of this RPC process and what the daemon answers over it.
struct WorkerPipe {
    rpc: WorkerRpc,
    /// A managed project worker: mail and session listings also go through the daemon.
    project: bool,
    /// The daemon, not the local control DB, decides computer use (project workers and remote children).
    computer_use: AtomicBool,
    scheduled_resume: ScheduledResume,
}

// One RPC process owns one server session, including its in-process sub-agents.
// Share the pipe, never the permission result.
static WORKER_PIPE: std::sync::OnceLock<WorkerPipe> = std::sync::OnceLock::new();

pub fn bind_worker_pipe(rpc: WorkerRpc, project: bool, computer_use: bool) -> Result<(), CallbackError> {
    let pipe = WORKER_PIPE.get_or_init(|| WorkerPipe {
        rpc,
        project,
        computer_use: AtomicBool::new(computer_use),
        scheduled_resume: ScheduledResume::default(),
    });
    pipe.computer_use.store(computer_use, Ordering::SeqCst);
    Ok(())
}

fn project_worker_rpc() -> Option<WorkerRpc> {
    WORKER_PIPE
        .get()
        .filter(|pipe| pipe.project)
        .map(|pipe| pipe.rpc.clone())
}

/// The pipe of any daemon worker; the daemon relays its hub traffic.
fn daemon_worker_rpc() -> Option<WorkerRpc> {
    WORKER_PIPE.get().map(|pipe| pipe.rpc.clone())
}

pub async fn worker_server_control() -> Result<Option<bool>, CallbackError> {
    let Some(pipe) = WORKER_PIPE.get() else {
        return Ok(None);
    };
    let reply = pipe
        .rpc
        .request("server_control", JsValue::Null)
        .await
        .map_err(CallbackError::from)?;
    reply
        .as_bool()
        .map(Some)
        .ok_or_else(|| CallbackError::new("Invalid server control response"))
}

pub async fn worker_computer_use() -> Result<Option<bool>, CallbackError> {
    let Some(pipe) = WORKER_PIPE
        .get()
        .filter(|pipe| pipe.computer_use.load(Ordering::SeqCst))
    else {
        return Ok(None);
    };
    let reply = pipe
        .rpc
        .request("computer_use", JsValue::Null)
        .await
        .map_err(CallbackError::from)?;
    reply
        .as_bool()
        .map(Some)
        .ok_or_else(|| CallbackError::new("Invalid computer use response"))
}

pub trait WorkerTransport: Send + Sync {
    fn request<'a>(&'a self, method: &'a str, payload: JsValue) -> BoxFuture<'a, Result<JsValue, JsString>>;
    fn subscribe(&self, channel: JsString) -> tokio::sync::mpsc::UnboundedReceiver<JsValue>;
    fn unregister(&self, channel: &JsString);
}

/// Fresh command-capable context bound to the replacement session.
#[derive(Clone)]
pub struct ReplacedSessionContext {
    pub command: ExtensionCommandContext,
    pub send_message: ReplacedSendMessageCallback,
    pub send_user_message: ReplacedSendUserMessageCallback,
}

impl std::ops::Deref for ReplacedSessionContext {
    type Target = ExtensionCommandContext;

    fn deref(&self) -> &Self::Target {
        &self.command
    }
}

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

/// Declares an object-safe tool-call hook trait implemented by matching closures.
macro_rules! tool_call_hook {
    ($trait_name:ident, $result:ty) => {
        pub trait $trait_name: Send + Sync {
            fn call(
                &self,
                event: ToolCallEvent,
                ctx: ExtensionContext,
            ) -> BoxFuture<'static, Result<Option<$result>, HandlerError>>;
        }

        impl<F> $trait_name for F
        where
            F: Fn(ToolCallEvent, ExtensionContext) -> BoxFuture<'static, Result<Option<$result>, HandlerError>>
                + Send
                + Sync,
        {
            fn call(
                &self,
                event: ToolCallEvent,
                ctx: ExtensionContext,
            ) -> BoxFuture<'static, Result<Option<$result>, HandlerError>> {
                self(event, ctx)
            }
        }
    };
}

tool_call_hook!(ApprovalReviewer, ApprovalReviewerResult);
tool_call_hook!(ToolGate, ToolCallEventResult);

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
