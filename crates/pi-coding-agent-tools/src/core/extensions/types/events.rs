//! Extension event payloads and the event union.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTrustEvent {
    pub cwd: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectTrustEventDecision {
    Yes,
    No,
    Undecided,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTrustEventResult {
    pub trusted: ProjectTrustEventDecision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remember: Option<bool>,
}

#[derive(Clone)]
pub struct ProjectTrustContext {
    pub cwd: JsString,
    pub mode: ExtensionMode,
    pub has_ui: bool,
    pub ui: Arc<dyn ExtensionUiContext>,
}

pub trait ProjectTrustHandler: Send + Sync {
    fn call(
        &self,
        event: ProjectTrustEvent,
        ctx: ProjectTrustContext,
    ) -> BoxFuture<'static, Result<ProjectTrustEventResult, HandlerError>>;
}

impl<F> ProjectTrustHandler for F
where
    F: Fn(ProjectTrustEvent, ProjectTrustContext) -> BoxFuture<'static, Result<ProjectTrustEventResult, HandlerError>>
        + Send
        + Sync,
{
    fn call(
        &self,
        event: ProjectTrustEvent,
        ctx: ProjectTrustContext,
    ) -> BoxFuture<'static, Result<ProjectTrustEventResult, HandlerError>> {
        self(event, ctx)
    }
}

pub type ProjectTrustHandlerHandle = Arc<dyn ProjectTrustHandler + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesDiscoverEvent {
    pub cwd: JsString,
    pub reason: ResourcesDiscoverReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourcesDiscoverReason {
    Startup,
    Reload,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesDiscoverResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_paths: Option<Vec<JsString>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_paths: Option<Vec<JsString>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_paths: Option<Vec<JsString>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStartReason {
    Startup,
    Reload,
    New,
    Resume,
    Fork,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStartEvent {
    pub reason: SessionStartReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_session_file: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfoChangedEvent {
    /// `None` when the name is cleared.
    pub name: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBeforeSwitchEvent {
    pub reason: SessionSwitchReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_session_file: Option<JsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionSwitchReason {
    New,
    Resume,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBeforeForkEvent {
    pub entry_id: JsString,
    pub position: ForkPosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactionReason {
    Idle,
    Manual,
    Threshold,
    Overflow,
}

pub use crate::core::compaction::{
    CompactionPreparation, CompactionResult, CompactionSourceInfo, CompactionSourceType,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBeforeCompactEvent {
    pub preparation: CompactionPreparation,
    pub branch_entries: Vec<SessionEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_instructions: Option<JsString>,
    pub reason: CompactionReason,
    pub will_retry: bool,
    #[serde(skip)]
    pub signal: Option<AbortSignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionEvent {
    pub preparation: CompactionPreparation,
    pub branch_entries: Vec<SessionEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_instructions: Option<JsString>,
    pub reason: CompactionReason,
    pub will_retry: bool,
    #[serde(skip)]
    pub signal: Option<AbortSignal>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundCompactionStartEvent {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundCompactionEndEvent {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCompactionSourceEvent {
    pub reason: CompactionReason,
    pub will_retry: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCompactEvent {
    #[serde(serialize_with = "serialize_compaction_event_entry")]
    pub compaction_entry: CompactionEntry,
    pub from_extension: bool,
    pub reason: CompactionReason,
    pub will_retry: bool,
}

fn serialize_compaction_event_entry<S: serde::Serializer>(
    entry: &CompactionEntry,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let tagged = crate::core::session_manager::SessionEntry::Known(
        crate::core::session_manager::KnownSessionEntry::Compaction(entry.clone()),
    );
    tagged.serialize(serializer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionShutdownReason {
    Quit,
    Reload,
    New,
    Resume,
    Fork,
    Restart,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionShutdownEvent {
    pub reason: SessionShutdownReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_session_file: Option<JsString>,
    /// Stop transcript writes before quit-time deletion.
    #[serde(skip)]
    pub close_transcript: Option<CloseTranscriptHandler>,
}

impl std::fmt::Debug for SessionShutdownEvent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionShutdownEvent")
            .field("reason", &self.reason)
            .field("target_session_file", &self.target_session_file)
            .finish()
    }
}

impl PartialEq for SessionShutdownEvent {
    fn eq(&self, other: &Self) -> bool {
        self.reason == other.reason && self.target_session_file == other.target_session_file
    }
}

impl Eq for SessionShutdownEvent {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMailboxEvent {
    pub message: RuntimeMailboxMessage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreePreparation {
    pub target_id: JsString,
    pub old_leaf_id: Option<JsString>,
    pub common_ancestor_id: Option<JsString>,
    pub entries_to_summarize: Vec<SessionEntry>,
    pub user_wants_summary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_instructions: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace_instructions: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<JsString>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBeforeTreeEvent {
    pub preparation: TreePreparation,
    #[serde(skip)]
    pub signal: Option<AbortSignal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeEvent {
    pub new_leaf_id: Option<JsString>,
    pub old_leaf_id: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_entry: Option<BranchSummaryEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_extension: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextEvent {
    pub messages: Vec<AgentMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeProviderRequestEvent {
    pub payload: JsValue,
    pub model: Model,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AfterProviderResponseEvent {
    pub status: u16,
    pub headers: IndexMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeAgentStartEvent {
    pub prompt: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<ImageContent>>,
    pub source: InputSource,
    pub system_prompt: JsString,
    pub system_prompt_options: BuildSystemPromptOptions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStartEvent {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRequestStartEvent {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRequestEndEvent {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentEndSessionContinuation {
    CwdRelocation,
    CodexRestrictionValidation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEndEvent {
    pub messages: Vec<AgentMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_continuation: Option<AgentEndSessionContinuation>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentSettledEvent {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartEvent {
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub turn_index: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub timestamp: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnEndEvent {
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub turn_index: f64,
    pub message: AgentMessage,
    pub tool_results: Vec<pi_ai::types::ToolResultMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageStartEvent {
    pub message: AgentMessage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageUpdateEvent {
    pub message: AgentMessage,
    pub assistant_message_event: AssistantMessageEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageEndEvent {
    pub message: AgentMessage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionStartEvent {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args: JsValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionUpdateEvent {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args: JsValue,
    pub partial_result: AgentToolResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionEndEvent {
    pub tool_call_id: String,
    pub tool_name: String,
    pub result: AgentToolResult,
    pub is_error: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelSelectSource {
    Set,
    Cycle,
    Restore,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSelectEvent {
    pub model: Model,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_model: Option<Model>,
    pub source: ModelSelectSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingLevelSelectEvent {
    pub level: ThinkingLevel,
    pub previous_level: ThinkingLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserBashEvent {
    pub command: JsString,
    pub exclude_from_context: bool,
    pub cwd: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputSource {
    Interactive,
    Rpc,
    Extension,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StreamingBehavior {
    Steer,
    FollowUp,
}

/// Input images with reference identity.
///
/// A handler that returns the same array produces no transform. Handlers preserve identity by
/// cloning the event images (`event.images.clone()`); a freshly built
/// [`InputImages`] is a new reference.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputImages(Arc<Vec<ImageContent>>);

impl InputImages {
    pub fn new(images: Vec<ImageContent>) -> Self {
        Self(Arc::new(images))
    }

    pub fn as_slice(&self) -> &[ImageContent] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<ImageContent> {
        Arc::try_unwrap(self.0).unwrap_or_else(|images| (*images).clone())
    }

    /// Whether both values are the same reference (`===`).
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Serialize for InputImages {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_slice().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for InputImages {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<ImageContent>::deserialize(deserializer).map(Self::new)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputEvent {
    pub text: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<InputImages>,
    pub source: InputSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming_behavior: Option<StreamingBehavior>,
}

/// The original user input, after the session admits it to a run or a queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputAcceptedEvent {
    pub text: JsString,
    pub source: InputSource,
}

/// Built-in tool names plus custom tool names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolName {
    Bash,
    Read,
    Edit,
    Write,
    Grep,
    Find,
    Ls,
    Outline,
    Symbol,
    References,
    Custom(String),
}

impl ToolName {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Bash => "bash",
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Write => "write",
            Self::Grep => "grep",
            Self::Find => "find",
            Self::Ls => "ls",
            Self::Outline => "outline",
            Self::Symbol => "symbol",
            Self::References => "references",
            Self::Custom(name) => name,
        }
    }

    pub fn parse(name: &str) -> Self {
        match name {
            "bash" => Self::Bash,
            "read" => Self::Read,
            "edit" => Self::Edit,
            "write" => Self::Write,
            "grep" => Self::Grep,
            "find" => Self::Find,
            "ls" => Self::Ls,
            "outline" => Self::Outline,
            "symbol" => Self::Symbol,
            "references" => Self::References,
            other => Self::Custom(other.to_owned()),
        }
    }
}

impl Serialize for ToolName {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ToolName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Ok(Self::parse(&name))
    }
}

/// Tool-call arguments are the per-tool JSON object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallEvent {
    pub tool_name: ToolName,
    pub tool_call_id: String,
    pub bypass_permissions: bool,
    #[serde(
        serialize_with = "pi_js_compat::js_json::serialize_object",
        deserialize_with = "pi_js_compat::js_json::deserialize_object"
    )]
    pub input: JsObject,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultEvent {
    pub tool_name: ToolName,
    pub tool_call_id: String,
    #[serde(
        serialize_with = "pi_js_compat::js_json::serialize_object",
        deserialize_with = "pi_js_compat::js_json::deserialize_object"
    )]
    pub input: JsObject,
    pub content: Vec<TextOrImageContent>,
    pub is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<JsValue>,
}

pub fn is_tool_call_event_type(event: &ToolCallEvent, tool_name: &str) -> bool {
    event.tool_name.as_str() == tool_name
}

pub fn is_bash_tool_result(event: &ToolResultEvent) -> bool {
    event.tool_name == ToolName::Bash
}

pub fn is_read_tool_result(event: &ToolResultEvent) -> bool {
    event.tool_name == ToolName::Read
}

pub fn is_edit_tool_result(event: &ToolResultEvent) -> bool {
    event.tool_name == ToolName::Edit
}

pub fn is_write_tool_result(event: &ToolResultEvent) -> bool {
    event.tool_name == ToolName::Write
}

pub fn is_grep_tool_result(event: &ToolResultEvent) -> bool {
    event.tool_name == ToolName::Grep
}

pub fn is_find_tool_result(event: &ToolResultEvent) -> bool {
    event.tool_name == ToolName::Find
}

pub fn is_ls_tool_result(event: &ToolResultEvent) -> bool {
    event.tool_name == ToolName::Ls
}

/// Declares `ExtensionEvent` and its handler-lookup name table from one list.
macro_rules! extension_events {
    ($($variant:ident($payload:ty) => $name:literal,)*) => {
        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ExtensionEvent {
            $($variant($payload),)*
        }

        impl ExtensionEvent {
            /// Event name used by handler lookup and error records.
            pub fn event_type(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $name,)*
                }
            }
        }
    };
}

extension_events! {
    ProjectTrust(ProjectTrustEvent) => "project_trust",
    ResourcesDiscover(ResourcesDiscoverEvent) => "resources_discover",
    SessionStart(SessionStartEvent) => "session_start",
    SessionInfoChanged(SessionInfoChangedEvent) => "session_info_changed",
    SessionBeforeSwitch(SessionBeforeSwitchEvent) => "session_before_switch",
    SessionBeforeFork(SessionBeforeForkEvent) => "session_before_fork",
    SessionBeforeCompact(SessionBeforeCompactEvent) => "session_before_compact",
    Compaction(CompactionEvent) => "compaction",
    BackgroundCompactionStart(BackgroundCompactionStartEvent) => "background_compaction_start",
    BackgroundCompactionEnd(BackgroundCompactionEndEvent) => "background_compaction_end",
    SessionCompactionSource(SessionCompactionSourceEvent) => "session_compaction_source",
    SessionCompact(SessionCompactEvent) => "session_compact",
    SessionShutdown(SessionShutdownEvent) => "session_shutdown",
    RuntimeMailbox(RuntimeMailboxEvent) => "runtime_mailbox",
    SessionBeforeTree(SessionBeforeTreeEvent) => "session_before_tree",
    SessionTree(SessionTreeEvent) => "session_tree",
    Context(ContextEvent) => "context",
    BeforeProviderRequest(Box<BeforeProviderRequestEvent>) => "before_provider_request",
    AfterProviderResponse(AfterProviderResponseEvent) => "after_provider_response",
    BeforeAgentStart(BeforeAgentStartEvent) => "before_agent_start",
    AgentStart(AgentStartEvent) => "agent_start",
    ModelRequestStart(ModelRequestStartEvent) => "model_request_start",
    ModelRequestEnd(ModelRequestEndEvent) => "model_request_end",
    AgentEnd(AgentEndEvent) => "agent_end",
    AgentSettled(AgentSettledEvent) => "agent_settled",
    TurnStart(TurnStartEvent) => "turn_start",
    TurnEnd(TurnEndEvent) => "turn_end",
    MessageStart(MessageStartEvent) => "message_start",
    MessageUpdate(Box<MessageUpdateEvent>) => "message_update",
    MessageEnd(MessageEndEvent) => "message_end",
    ToolExecutionStart(ToolExecutionStartEvent) => "tool_execution_start",
    ToolExecutionUpdate(ToolExecutionUpdateEvent) => "tool_execution_update",
    ToolExecutionEnd(ToolExecutionEndEvent) => "tool_execution_end",
    ModelSelect(Box<ModelSelectEvent>) => "model_select",
    ThinkingLevelSelect(ThinkingLevelSelectEvent) => "thinking_level_select",
    UserBash(UserBashEvent) => "user_bash",
    Input(InputEvent) => "input",
    InputAccepted(InputAcceptedEvent) => "input_accepted",
    ToolCall(ToolCallEvent) => "tool_call",
    ToolResult(ToolResultEvent) => "tool_result",
}
