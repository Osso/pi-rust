//! Extension registration API: renderers, commands, providers and the ExtensionApi surface.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRenderOptions {
    pub expanded: bool,
}

pub type EntryCleanup = Rc<dyn Fn()>;
pub type RegisterEntryCleanup = Rc<dyn Fn(EntryCleanup)>;

#[derive(Clone)]
pub struct EntryRenderOptions {
    pub expanded: bool,
    pub session_id: JsString,
    pub request_render: Rc<dyn Fn() -> Result<bool, CallbackError>>,
    pub register_cleanup: RegisterEntryCleanup,
}

pub type MessageRenderer =
    Arc<dyn Fn(&CustomMessageValue, &MessageRenderOptions, &Theme) -> Option<ComponentRef> + Send + Sync>;

pub type EntryRenderer = Arc<dyn Fn(&CustomEntry, &EntryRenderOptions, &Theme) -> Option<ComponentRef> + Send + Sync>;

/// Custom message shape passed to renderers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessageValue {
    pub custom_type: JsString,
    pub content: CustomMessageContent,
    pub display: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<JsValue>,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub timestamp: f64,
}

pub type CommandHandler =
    Arc<dyn Fn(JsString, ExtensionCommandContext) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;

pub type ArgumentCompletions = Arc<dyn Fn(&JsString) -> Result<Option<Vec<JsValue>>, JsString> + Send + Sync>;

#[derive(Clone)]
pub struct RegisteredCommand {
    pub name: JsString,
    pub source_info: SourceInfo,
    pub description: Option<JsString>,
    pub get_argument_completions: Option<ArgumentCompletions>,
    pub handler: CommandHandler,
}

#[derive(Clone)]
pub struct ResolvedCommand {
    pub name: JsString,
    pub source_info: SourceInfo,
    pub description: Option<JsString>,
    pub get_argument_completions: Option<ArgumentCompletions>,
    pub handler: CommandHandler,
    pub invocation_name: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    pub description: JsString,
    pub parameters: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_guidelines: Option<Vec<JsString>>,
    pub source_info: SourceInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FlagValue {
    Boolean(bool),
    String(String),
}

impl FlagValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Boolean(value) => Some(*value),
            Self::String(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Boolean(_) => None,
            Self::String(value) => Some(value),
        }
    }

    pub(super) fn type_name(&self) -> &'static str {
        match self {
            Self::Boolean(_) => "boolean",
            Self::String(_) => "string",
        }
    }

    pub(super) fn matches_type(&self, flag_type: FlagType) -> bool {
        matches!(
            (flag_type, self),
            (FlagType::Boolean, Self::Boolean(_)) | (FlagType::String, Self::String(_))
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionFlag {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub flag_type: FlagType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<FlagValue>,
    pub extension_path: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlagType {
    Boolean,
    String,
}

impl FlagType {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Boolean => "boolean",
            Self::String => "string",
        }
    }
}

#[derive(Clone)]
pub struct ExtensionShortcut {
    pub shortcut: KeyId,
    pub description: Option<JsString>,
    pub handler: ContextShortcutHandler,
    pub extension_path: JsString,
}

/// Reconnect to an existing foreground call. Never starts a new execution.
pub type ResumeTool = HandlerHandle<(pi_ai::types::ToolCall, AbortSignal), AgentToolResult>;

#[derive(Clone)]
pub struct RegisteredTool {
    pub definition: ToolDefinition,
    pub source_info: SourceInfo,
    pub resume: Option<ResumeTool>,
}

/// Declares `ExtensionHandlers` and its per-event emptiness table from one field list.
macro_rules! extension_handlers {
    ($($field:ident: $handle:ty,)*) => {
        #[derive(Clone, Default)]
        pub struct ExtensionHandlers {
            $(pub $field: $handle,)*
        }

        impl ExtensionHandlers {
            fn event_lists(&self) -> [(&'static str, bool); 40] {
                [$((stringify!($field), self.$field.is_empty()),)*]
            }
        }
    };
}

extension_handlers! {
    project_trust: Vec<ProjectTrustHandlerHandle>,
    resources_discover: Vec<HandlerHandle<ResourcesDiscoverEvent, ResourcesDiscoverResult>>,
    session_start: Vec<HandlerHandle<SessionStartEvent, ()>>,
    session_info_changed: Vec<HandlerHandle<SessionInfoChangedEvent, ()>>,
    session_before_switch: Vec<HandlerHandle<SessionBeforeSwitchEvent, SessionBeforeSwitchResult>>,
    session_before_fork: Vec<HandlerHandle<SessionBeforeForkEvent, SessionBeforeForkResult>>,
    session_before_compact: Vec<HandlerHandle<SessionBeforeCompactEvent, SessionBeforeCompactResult>>,
    compaction: Vec<HandlerHandle<CompactionEvent, CompactionEventResult>>,
    background_compaction_start: Vec<HandlerHandle<BackgroundCompactionStartEvent, ()>>,
    background_compaction_end: Vec<HandlerHandle<BackgroundCompactionEndEvent, ()>>,
    session_compaction_source: Vec<HandlerHandle<SessionCompactionSourceEvent, SessionCompactionSourceResult>>,
    session_compact: Vec<HandlerHandle<SessionCompactEvent, ()>>,
    session_shutdown: Vec<HandlerHandle<SessionShutdownEvent, ()>>,
    runtime_mailbox: Vec<HandlerHandle<RuntimeMailboxEvent, RuntimeMailboxEventResult>>,
    session_before_tree: Vec<HandlerHandle<SessionBeforeTreeEvent, SessionBeforeTreeResult>>,
    session_tree: Vec<HandlerHandle<SessionTreeEvent, ()>>,
    context: Vec<HandlerHandle<ContextEvent, ContextEventResult>>,
    before_provider_request: Vec<HandlerHandle<BeforeProviderRequestEvent, JsValue>>,
    after_provider_response: Vec<HandlerHandle<AfterProviderResponseEvent, ()>>,
    before_agent_start: Vec<HandlerHandle<BeforeAgentStartEvent, BeforeAgentStartEventResult>>,
    agent_start: Vec<HandlerHandle<AgentStartEvent, ()>>,
    model_request_start: Vec<HandlerHandle<ModelRequestStartEvent, ()>>,
    model_request_end: Vec<HandlerHandle<ModelRequestEndEvent, ()>>,
    agent_end: Vec<HandlerHandle<AgentEndEvent, ()>>,
    agent_settled: Vec<HandlerHandle<AgentSettledEvent, ()>>,
    turn_start: Vec<HandlerHandle<TurnStartEvent, ()>>,
    turn_end: Vec<HandlerHandle<TurnEndEvent, ()>>,
    message_start: Vec<HandlerHandle<MessageStartEvent, ()>>,
    message_update: Vec<HandlerHandle<MessageUpdateEvent, ()>>,
    message_end: Vec<HandlerHandle<MessageEndEvent, MessageEndEventResult>>,
    tool_execution_start: Vec<HandlerHandle<ToolExecutionStartEvent, ()>>,
    tool_execution_update: Vec<HandlerHandle<ToolExecutionUpdateEvent, ()>>,
    tool_execution_end: Vec<HandlerHandle<ToolExecutionEndEvent, ()>>,
    model_select: Vec<HandlerHandle<ModelSelectEvent, ()>>,
    thinking_level_select: Vec<HandlerHandle<ThinkingLevelSelectEvent, ()>>,
    tool_call: Vec<HandlerHandle<ToolCallEvent, ToolCallEventResult>>,
    tool_result: Vec<HandlerHandle<ToolResultEvent, ToolResultEventResult>>,
    user_bash: Vec<HandlerHandle<UserBashEvent, UserBashEventResult>>,
    input: Vec<HandlerHandle<InputEvent, InputEventResult>>,
    input_accepted: Vec<HandlerHandle<InputAcceptedEvent, ()>>,
}

impl ExtensionHandlers {
    /// Number of events with at least one handler: TS `handlers.size`, since
    /// `on()` creates a map entry only when it pushes a handler.
    pub fn len(&self) -> usize {
        self.event_lists().iter().filter(|(_, empty)| !empty).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has_handlers(&self, event_type: &str) -> bool {
        self.event_lists()
            .into_iter()
            .any(|(name, empty)| name == event_type && !empty)
    }
}

/// Loaded extension identity shared by the API, resource loader, and runner.
#[derive(Clone)]
pub struct Extension(Arc<Mutex<ExtensionState>>);

impl Extension {
    pub fn new(state: ExtensionState) -> Self {
        Self(Arc::new(Mutex::new(state)))
    }

    pub fn read(&self) -> std::sync::MutexGuard<'_, ExtensionState> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Entries of one registration list (event handlers, gates, reviewers) in registration order.
    /// Each step re-reads the list under a short lock, so an entry registered during dispatch
    /// still runs and no lock is held across awaits.
    pub fn live_registrations<'a, T: Clone + 'a>(
        &'a self,
        list: fn(&ExtensionState) -> &Vec<T>,
    ) -> impl Iterator<Item = T> + 'a {
        (0..).map_while(move |index| list(&self.read()).get(index).cloned())
    }

    /// A non-owning handle to this extension's shared registration state.
    pub fn downgrade(&self) -> std::sync::Weak<Mutex<ExtensionState>> {
        Arc::downgrade(&self.0)
    }

    pub(in crate::core::extensions) fn clear_registrations(&self) {
        // Drop callbacks outside the registration lock; they may own this Extension.
        let registrations = {
            let mut state = self.read();
            (
                std::mem::take(&mut state.handlers),
                std::mem::take(&mut state.approval_reviewers),
                std::mem::take(&mut state.tool_gates),
                state.tool_approval_authority.take(),
                std::mem::take(&mut state.tools),
                std::mem::take(&mut state.message_renderers),
                state.entry_renderers.take(),
                std::mem::take(&mut state.commands),
                std::mem::take(&mut state.flags),
                std::mem::take(&mut state.shortcuts),
            )
        };
        drop(registrations);
    }
}

/// Registration state. Never retained as a separate load-time copy.
pub struct ExtensionState {
    pub path: JsString,
    pub resolved_path: JsString,
    pub hidden: Option<bool>,
    pub source_info: SourceInfo,
    pub handlers: ExtensionHandlers,
    pub approval_reviewers: Vec<ApprovalReviewerHandle>,
    pub tool_gates: Vec<ToolGateHandle>,
    pub tool_approval_authority: Option<JsString>,
    pub tools: IndexMap<String, RegisteredTool>,
    pub message_renderers: IndexMap<JsString, MessageRenderer>,
    pub entry_renderers: Option<IndexMap<JsString, EntryRenderer>>,
    pub commands: IndexMap<JsString, RegisteredCommand>,
    pub flags: IndexMap<String, ExtensionFlag>,
    pub shortcuts: IndexMap<KeyId, ExtensionShortcut>,
}

/// Result of loading extensions.
#[derive(Clone)]
pub struct LoadExtensionsResult {
    pub extensions: Vec<Extension>,
    pub errors: Vec<ExtensionLoadError>,
    pub runtime: ExtensionRuntime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionLoadError {
    pub path: JsString,
    pub error: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionError {
    pub extension_path: JsString,
    pub event: JsString,
    pub error: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
}

/// Extension provider configuration input, shared with the model runtime.
pub type ProviderConfig = ProviderConfigInput;

/// Provider model entry; Rust models carry their full shape.
pub type ProviderModelConfig = Model;
