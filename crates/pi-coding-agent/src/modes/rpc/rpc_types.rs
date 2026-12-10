//! RPC protocol wire types.
//!
//! Commands arrive as JSON lines on stdin; responses, extension UI requests and
//! session events leave as JSON lines on stdout. Preserve field order so serialized
//! lines stay byte-identical.

use crate::core::agent_session::CycleDirection;
use crate::core::extensions::types::{ExtensionUiQuestion, ExtensionUiQuestionReview};
use crate::core::multi_agent_store::AgentSnapshot;
pub use pi_agent_core::harness::QueueMode;
use pi_agent_core::harness::ThinkingLevel;
use pi_ai::types::{ImageContent, Model};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use serde::{Deserialize, Serialize};

pub use crate::core::extensions::types::{NotifyType, StreamingBehavior, WidgetPlacement};
use crate::core::slash_commands::{SlashCommandInfo, SlashCommandSource};

/// `RpcSlashCommand` has the same shape as the shared slash-command record.
pub type RpcSlashCommand = SlashCommandInfo;
/// `RpcSlashCommand["source"]` is the shared slash-command source.
pub type RpcSlashCommandSource = SlashCommandSource;

/// An RPC command body, i.e. `RpcCommand` without the correlation id.
///
/// The client sends these bodies and appends `id` after the body fields.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum RpcCommandBody {
    // Prompting
    Prompt {
        message: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<StreamingBehavior>,
    },
    Steer {
        message: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
    },
    FollowUp {
        message: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
    },
    Abort,
    Interrupt,
    NewSession {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_session: Option<JsString>,
    },

    // State
    GetState,
    CallTool {
        tool_name: JsString,
        params: JsValue,
    },
    GetTools,
    GetExtensions,
    GetChangelog,
    ShareSession,
    GetKeybindings,
    GetScopedModels,
    SetScopedModels {
        models: Vec<JsString>,
    },
    ClearSessionName,
    Continue,
    Reload,
    ImportSession {
        path: JsString,
    },
    SetCwd {
        cwd: JsString,
    },
    GetProjectTrust,
    SetProjectTrust {
        trusted: bool,
    },

    // Model
    SetModel {
        provider: JsString,
        model_id: JsString,
    },
    CycleModel {
        #[serde(skip_serializing_if = "Option::is_none")]
        direction: Option<CycleDirection>,
    },
    GetAvailableModels,

    // Thinking
    SetThinkingLevel {
        level: ThinkingLevel,
    },
    CycleThinkingLevel,

    // Queue modes
    SetSteeringMode {
        mode: QueueMode,
    },
    SetFollowUpMode {
        mode: QueueMode,
    },

    // Compaction
    Compact {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<JsString>,
    },
    SetAutoCompaction {
        enabled: bool,
    },

    // Retry
    SetAutoRetry {
        enabled: bool,
    },
    AbortRetry,

    // Bash
    Bash {
        command: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exclude_from_context: Option<bool>,
    },
    AbortBash,
    DetachRunningTool,

    // Session
    GetSessionStats,
    ExportHtml {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_path: Option<JsString>,
    },
    SwitchSession {
        session_path: JsString,
    },
    Fork {
        entry_id: JsString,
    },
    Clone,
    GetForkMessages,
    GetEntries {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<JsString>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_type: Option<JsString>,
    },
    GetTree,
    GetLastAssistantText,
    SetSessionName {
        name: JsString,
    },

    // Messages
    GetMessages,

    // Commands
    GetCommands,
    ListSessions {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<RpcSessionScope>,
    },
    ClearQueue,
    GetAgents,
    GetAgentMessages {
        agent_id: JsString,
    },
    SteerAgent {
        agent_id: JsString,
        message: JsString,
    },
    DetachAgentTool {
        agent_id: JsString,
        tool_call_id: JsString,
    },
    NavigateTree {
        entry_id: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summarize: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<JsString>,
    },
    AbortBranchSummary,
    UpdateCompactionSummary {
        entry_id: JsString,
        summary: JsString,
    },
    MaterializeCompactionSummary {
        entry_id: JsString,
    },
    AbortCompactionSummaryMaterialization,
}

// Tagged/flattened serde derives buffer strings before field visitors run.
// Decode the raw tree first so escaped unpaired units reach JsString intact.
impl<'de> Deserialize<'de> for RpcCommandBody {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        decode_command_body(&value).map_err(serde::de::Error::custom)
    }
}

fn command_field<T: serde::de::DeserializeOwned>(value: &JsValue, key: &str) -> Result<T, String> {
    let field = value.get(key).ok_or_else(|| format!("missing field `{key}`"))?;
    pi_js_compat::js_json::from_value(field).map_err(|error| error.to_string())
}

fn optional_command_field<T: serde::de::DeserializeOwned>(value: &JsValue, key: &str) -> Result<Option<T>, String> {
    value
        .get(key)
        .filter(|field| !field.is_null())
        .map(|field| pi_js_compat::js_json::from_value(field).map_err(|error| error.to_string()))
        .transpose()
}

fn decode_command_body(value: &JsValue) -> Result<RpcCommandBody, String> {
    let kind: String = command_field(value, "type")?;
    decode_unit_command(&kind, value)
}

fn decode_unit_command(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "abort" => Body::Abort,
        "interrupt" => Body::Interrupt,
        "get_state" => Body::GetState,
        "get_tools" => Body::GetTools,
        "get_extensions" => Body::GetExtensions,
        "get_changelog" => Body::GetChangelog,
        "share_session" => Body::ShareSession,
        "get_keybindings" => Body::GetKeybindings,
        "get_scoped_models" => Body::GetScopedModels,
        "clear_session_name" => Body::ClearSessionName,
        "continue" => Body::Continue,
        "reload" => Body::Reload,
        "get_project_trust" => Body::GetProjectTrust,
        "get_available_models" => Body::GetAvailableModels,
        "cycle_thinking_level" => Body::CycleThinkingLevel,
        _ => return decode_session_unit_command(kind, value),
    })
}

fn decode_session_unit_command(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "abort_retry" => Body::AbortRetry,
        "abort_bash" => Body::AbortBash,
        "detach_running_tool" => Body::DetachRunningTool,
        "get_session_stats" => Body::GetSessionStats,
        "clone" => Body::Clone,
        "get_fork_messages" => Body::GetForkMessages,
        "get_tree" => Body::GetTree,
        "get_last_assistant_text" => Body::GetLastAssistantText,
        "get_messages" => Body::GetMessages,
        "get_commands" => Body::GetCommands,
        "clear_queue" => Body::ClearQueue,
        "get_agents" => Body::GetAgents,
        "abort_branch_summary" => Body::AbortBranchSummary,
        "abort_compaction_summary_materialization" => Body::AbortCompactionSummaryMaterialization,
        _ => return decode_prompt_command(kind, value),
    })
}

fn decode_prompt_command(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "prompt" => Body::Prompt {
            message: command_field(value, "message")?,
            images: optional_command_field(value, "images")?,
            streaming_behavior: optional_command_field(value, "streamingBehavior")?,
        },
        "steer" => Body::Steer {
            message: command_field(value, "message")?,
            images: optional_command_field(value, "images")?,
        },
        "follow_up" => Body::FollowUp {
            message: command_field(value, "message")?,
            images: optional_command_field(value, "images")?,
        },
        "new_session" => Body::NewSession {
            parent_session: optional_command_field(value, "parentSession")?,
        },
        "call_tool" => Body::CallTool {
            tool_name: command_field(value, "toolName")?,
            params: command_field(value, "params")?,
        },
        _ => return decode_configuration_command(kind, value),
    })
}

fn decode_configuration_command(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "set_scoped_models" => Body::SetScopedModels {
            models: command_field(value, "models")?,
        },
        "import_session" => Body::ImportSession {
            path: command_field(value, "path")?,
        },
        "set_cwd" => Body::SetCwd {
            cwd: command_field(value, "cwd")?,
        },
        "set_project_trust" => Body::SetProjectTrust {
            trusted: command_field(value, "trusted")?,
        },
        _ => return decode_model_command(kind, value),
    })
}

fn decode_model_command(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "set_model" => Body::SetModel {
            provider: command_field(value, "provider")?,
            model_id: command_field(value, "modelId")?,
        },
        "cycle_model" => Body::CycleModel {
            direction: value
                .get("direction")
                .map(|_| command_field(value, "direction").map_err(|error| format!("Invalid direction: {error}")))
                .transpose()?,
        },
        "set_thinking_level" => Body::SetThinkingLevel {
            level: command_field(value, "level")?,
        },
        "set_steering_mode" => Body::SetSteeringMode {
            mode: command_field(value, "mode")?,
        },
        "set_follow_up_mode" => Body::SetFollowUpMode {
            mode: command_field(value, "mode")?,
        },
        _ => return decode_operation_command(kind, value),
    })
}

fn decode_operation_command(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "compact" => Body::Compact {
            custom_instructions: optional_command_field(value, "customInstructions")?,
        },
        "set_auto_compaction" => Body::SetAutoCompaction {
            enabled: command_field(value, "enabled")?,
        },
        "set_auto_retry" => Body::SetAutoRetry {
            enabled: command_field(value, "enabled")?,
        },
        "bash" => Body::Bash {
            command: command_field(value, "command")?,
            exclude_from_context: optional_command_field(value, "excludeFromContext")?,
        },
        _ => return decode_session_fields(kind, value),
    })
}

fn decode_session_fields(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "export_html" => Body::ExportHtml {
            output_path: optional_command_field(value, "outputPath")?,
        },
        "switch_session" => Body::SwitchSession {
            session_path: command_field(value, "sessionPath")?,
        },
        "fork" => Body::Fork {
            entry_id: command_field(value, "entryId")?,
        },
        "get_entries" => Body::GetEntries {
            since: optional_command_field(value, "since")?,
            custom_type: optional_command_field(value, "customType")?,
        },
        "set_session_name" => Body::SetSessionName {
            name: command_field(value, "name")?,
        },
        "list_sessions" => Body::ListSessions {
            scope: optional_command_field(value, "scope")?,
        },
        _ => return decode_agent_tree_command(kind, value),
    })
}

fn decode_agent_tree_command(kind: &str, value: &JsValue) -> Result<RpcCommandBody, String> {
    use RpcCommandBody as Body;
    Ok(match kind {
        "get_agent_messages" => Body::GetAgentMessages {
            agent_id: command_field(value, "agentId")?,
        },
        "steer_agent" => Body::SteerAgent {
            agent_id: command_field(value, "agentId")?,
            message: command_field(value, "message")?,
        },
        "detach_agent_tool" => Body::DetachAgentTool {
            agent_id: command_field(value, "agentId")?,
            tool_call_id: command_field(value, "toolCallId")?,
        },
        "navigate_tree" => Body::NavigateTree {
            entry_id: command_field(value, "entryId")?,
            summarize: optional_command_field(value, "summarize")?,
            custom_instructions: optional_command_field(value, "customInstructions")?,
        },
        "update_compaction_summary" => Body::UpdateCompactionSummary {
            entry_id: command_field(value, "entryId")?,
            summary: command_field(value, "summary")?,
        },
        "materialize_compaction_summary" => Body::MaterializeCompactionSummary {
            entry_id: command_field(value, "entryId")?,
        },
        _ => return Err(format!("unknown command `{kind}`")),
    })
}

impl RpcCommandBody {
    /// The `command.type` discriminator.
    pub const fn command_type(&self) -> &'static str {
        match self {
            Self::Prompt { .. } => "prompt",
            Self::Steer { .. } => "steer",
            Self::FollowUp { .. } => "follow_up",
            Self::Abort => "abort",
            Self::Interrupt => "interrupt",
            Self::NewSession { .. } => "new_session",
            Self::GetState => "get_state",
            Self::CallTool { .. } => "call_tool",
            Self::GetTools => "get_tools",
            Self::GetExtensions => "get_extensions",
            Self::GetChangelog => "get_changelog",
            Self::ShareSession => "share_session",
            Self::GetKeybindings => "get_keybindings",
            Self::GetScopedModels => "get_scoped_models",
            Self::SetScopedModels { .. } => "set_scoped_models",
            Self::ClearSessionName => "clear_session_name",
            Self::Continue => "continue",
            Self::Reload => "reload",
            Self::ImportSession { .. } => "import_session",
            Self::SetCwd { .. } => "set_cwd",
            Self::GetProjectTrust => "get_project_trust",
            Self::SetProjectTrust { .. } => "set_project_trust",
            Self::SetModel { .. } => "set_model",
            Self::CycleModel { .. } => "cycle_model",
            Self::GetAvailableModels => "get_available_models",
            Self::SetThinkingLevel { .. } => "set_thinking_level",
            Self::CycleThinkingLevel => "cycle_thinking_level",
            Self::SetSteeringMode { .. } => "set_steering_mode",
            Self::SetFollowUpMode { .. } => "set_follow_up_mode",
            Self::Compact { .. } => "compact",
            Self::SetAutoCompaction { .. } => "set_auto_compaction",
            Self::SetAutoRetry { .. } => "set_auto_retry",
            Self::AbortRetry => "abort_retry",
            Self::Bash { .. } => "bash",
            Self::AbortBash => "abort_bash",
            Self::DetachRunningTool => "detach_running_tool",
            Self::GetSessionStats => "get_session_stats",
            Self::ExportHtml { .. } => "export_html",
            Self::SwitchSession { .. } => "switch_session",
            Self::Fork { .. } => "fork",
            Self::Clone => "clone",
            Self::GetForkMessages => "get_fork_messages",
            Self::GetEntries { .. } => "get_entries",
            Self::GetTree => "get_tree",
            Self::GetLastAssistantText => "get_last_assistant_text",
            Self::SetSessionName { .. } => "set_session_name",
            Self::GetMessages => "get_messages",
            Self::GetCommands => "get_commands",
            Self::ListSessions { .. } => "list_sessions",
            Self::ClearQueue => "clear_queue",
            Self::GetAgents => "get_agents",
            Self::GetAgentMessages { .. } => "get_agent_messages",
            Self::SteerAgent { .. } => "steer_agent",
            Self::DetachAgentTool { .. } => "detach_agent_tool",
            Self::NavigateTree { .. } => "navigate_tree",
            Self::AbortBranchSummary => "abort_branch_summary",
            Self::UpdateCompactionSummary { .. } => "update_compaction_summary",
            Self::MaterializeCompactionSummary { .. } => "materialize_compaction_summary",
            Self::AbortCompactionSummaryMaterialization => "abort_compaction_summary_materialization",
        }
    }
}

/// A command line with its optional correlation id.
///
/// Serialization emits the body fields first and `id` last, matching the
/// client's `{ ...command, id }` object literal. `id` is omitted when absent,
/// matching `JSON.stringify` dropping `undefined`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RpcCommand {
    #[serde(flatten)]
    pub body: RpcCommandBody,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<JsString>,
}

impl<'de> Deserialize<'de> for RpcCommand {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let body = decode_command_body(&value).map_err(serde::de::Error::custom)?;
        let id = optional_command_field(&value, "id").map_err(serde::de::Error::custom)?;
        Ok(Self { body, id })
    }
}

impl RpcCommand {
    pub const fn new(body: RpcCommandBody, id: Option<JsString>) -> Self {
        Self { body, id }
    }
}

/// Session state returned by `get_state` (`RpcSessionState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RpcSessionScope {
    Cwd,
    All,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcSessionSummary {
    pub path: JsString,
    pub id: JsString,
    pub cwd: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<JsString>,
    pub modified: JsString,
    pub message_count: usize,
    pub first_message: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcSessionState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_error: Option<JsString>,
    pub thinking_level: ThinkingLevel,
    pub is_streaming: bool,
    pub is_compacting: bool,
    pub steering_mode: QueueMode,
    pub follow_up_mode: QueueMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_file: Option<JsString>,
    pub session_id: JsString,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<JsString>,
    pub auto_compaction_enabled: bool,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub message_count: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub pending_message_count: f64,
    #[serde(
        serialize_with = "pi_js_compat::js_json::serialize_object",
        deserialize_with = "pi_js_compat::js_json::deserialize_object"
    )]
    pub extension_statuses: JsObject,
}

/// Event sent when a shared multi-agent snapshot changes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcAgentUpdatedEvent {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub agent: AgentSnapshot,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RpcWorkingStatusEvent {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RpcExtensionUiDismiss {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RpcExtensionUiUpdate {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: JsString,
    pub review: &'static str,
}

/// `type` discriminator of an RPC response line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RpcResponseTag {
    #[default]
    #[serde(rename = "response")]
    Response,
}

/// One stdout response line.
///
/// The wire shape carries an opaque `data` payload with `command` as its discriminator.
/// Typed client accessors deserialize the JSON payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<JsString>,
    #[serde(rename = "type")]
    pub kind: RpcResponseTag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<JsString>,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "pi_js_compat::js_json::deserialize_present")]
    pub data: Option<JsValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsString>,
}

impl RpcResponse {
    /// `success(id, command)` without a `data` field.
    pub fn success(id: Option<JsString>, command: impl Into<JsString>) -> Self {
        Self::success_response(id, command.into(), None)
    }

    /// `success(id, command, data)`; `data` may be `Value::Null` to emit an explicit `null`.
    pub fn success_with_data(id: Option<JsString>, command: impl Into<JsString>, data: JsValue) -> Self {
        Self::success_response(id, command.into(), Some(data))
    }

    fn success_response(id: Option<JsString>, command: JsString, data: Option<JsValue>) -> Self {
        Self {
            id,
            kind: RpcResponseTag::Response,
            command: Some(command),
            success: true,
            data,
            error: None,
        }
    }

    /// `error(id, command, message)`.
    pub fn error(id: Option<JsString>, command: impl Into<JsString>, message: impl Into<JsString>) -> Self {
        Self::error_optional(id, Some(command.into()), message)
    }

    /// `error(id, command, message)` with an absent `command` (unknown or
    /// non-string `type`), which `JSON.stringify` omits.
    pub fn error_optional(id: Option<JsString>, command: Option<JsString>, message: impl Into<JsString>) -> Self {
        Self {
            id,
            kind: RpcResponseTag::Response,
            command,
            success: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

/// `type` discriminator of an extension UI request line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionUiRequestTag {
    #[default]
    #[serde(rename = "extension_ui_request")]
    ExtensionUiRequest,
}

/// Extension UI request payload, tagged by `method`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RpcExtensionUiRequestPayload {
    Select {
        title: JsString,
        options: Vec<JsString>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "pi_js_compat::number::serialize_option"
        )]
        timeout: Option<f64>,
    },
    Confirm {
        title: JsString,
        message: JsString,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "pi_js_compat::number::serialize_option"
        )]
        timeout: Option<f64>,
    },
    Input {
        title: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<JsString>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "pi_js_compat::number::serialize_option"
        )]
        timeout: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<bool>,
    },
    Editor {
        title: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefill: Option<JsString>,
    },
    Questions {
        questions: Vec<ExtensionUiQuestion>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocking: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<JsString>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review: Option<ExtensionUiQuestionReview>,
    },
    Notify {
        message: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notify_type: Option<NotifyType>,
    },
    SetStatus {
        status_key: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status_text: Option<JsString>,
    },
    SetWidget {
        widget_key: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        widget_lines: Option<Vec<JsString>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        widget_placement: Option<WidgetPlacement>,
    },
    SetTitle {
        title: JsString,
    },
    #[serde(rename = "set_editor_text")]
    SetEditorText {
        text: JsString,
    },
}

/// An extension UI request line (`RpcExtensionUIRequest`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcExtensionUiRequest {
    #[serde(rename = "type")]
    pub kind: ExtensionUiRequestTag,
    pub id: JsString,
    #[serde(flatten)]
    pub payload: RpcExtensionUiRequestPayload,
}

impl<'de> Deserialize<'de> for RpcExtensionUiRequestPayload {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        decode_ui_request_payload(&value).map_err(serde::de::Error::custom)
    }
}

impl<'de> Deserialize<'de> for RpcExtensionUiRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        Ok(Self {
            kind: command_field(&value, "type").map_err(serde::de::Error::custom)?,
            id: command_field(&value, "id").map_err(serde::de::Error::custom)?,
            payload: decode_ui_request_payload(&value).map_err(serde::de::Error::custom)?,
        })
    }
}

fn decode_ui_request_payload(value: &JsValue) -> Result<RpcExtensionUiRequestPayload, String> {
    use RpcExtensionUiRequestPayload as Payload;
    let method: String = command_field(value, "method")?;
    Ok(match method.as_str() {
        "select" => Payload::Select {
            title: command_field(value, "title")?,
            options: command_field(value, "options")?,
            timeout: optional_command_field(value, "timeout")?,
        },
        "confirm" => Payload::Confirm {
            title: command_field(value, "title")?,
            message: command_field(value, "message")?,
            timeout: optional_command_field(value, "timeout")?,
        },
        "input" => Payload::Input {
            title: command_field(value, "title")?,
            placeholder: optional_command_field(value, "placeholder")?,
            timeout: optional_command_field(value, "timeout")?,
            secret: optional_command_field(value, "secret")?,
        },
        "editor" => Payload::Editor {
            title: command_field(value, "title")?,
            prefill: optional_command_field(value, "prefill")?,
        },
        _ => return decode_ui_display_request(&method, value),
    })
}

fn decode_ui_display_request(method: &str, value: &JsValue) -> Result<RpcExtensionUiRequestPayload, String> {
    use RpcExtensionUiRequestPayload as Payload;
    Ok(match method {
        "questions" => return decode_questions_request(value),
        "notify" => Payload::Notify {
            message: command_field(value, "message")?,
            notify_type: optional_command_field(value, "notifyType")?,
        },
        "setStatus" => Payload::SetStatus {
            status_key: command_field(value, "statusKey")?,
            status_text: optional_command_field(value, "statusText")?,
        },
        "setWidget" => Payload::SetWidget {
            widget_key: command_field(value, "widgetKey")?,
            widget_lines: optional_command_field(value, "widgetLines")?,
            widget_placement: optional_command_field(value, "widgetPlacement")?,
        },
        "setTitle" => Payload::SetTitle {
            title: command_field(value, "title")?,
        },
        "set_editor_text" => Payload::SetEditorText {
            text: command_field(value, "text")?,
        },
        _ => return Err(format!("unknown UI request method `{method}`")),
    })
}

fn decode_questions_request(value: &JsValue) -> Result<RpcExtensionUiRequestPayload, String> {
    Ok(RpcExtensionUiRequestPayload::Questions {
        questions: command_field(value, "questions")?,
        blocking: optional_command_field(value, "blocking")?,
        tool_call_id: optional_command_field(value, "toolCallId")?,
        review: optional_command_field(value, "review")?,
    })
}

/// `type` discriminator of an extension UI response line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionUiResponseTag {
    #[default]
    #[serde(rename = "extension_ui_response")]
    ExtensionUiResponse,
}

/// Extension UI response payload: exactly one of `value`, `confirmed`, `cancelled`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum RpcExtensionUiResponsePayload {
    Value {
        value: JsString,
    },
    Confirmed {
        confirmed: bool,
    },
    Answers {
        #[serde(serialize_with = "pi_js_compat::js_json::serialize_object")]
        answers: JsObject,
    },
    Cancelled {
        #[serde(serialize_with = "serialize_cancelled")]
        cancelled: bool,
    },
}

fn serialize_cancelled<S: serde::Serializer>(cancelled: &bool, serializer: S) -> Result<S::Ok, S::Error> {
    if !cancelled {
        return Err(serde::ser::Error::custom("cancelled must be true"));
    }
    serializer.serialize_bool(true)
}

/// A client answer to an extension UI request (`RpcExtensionUIResponse`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcExtensionUiResponse {
    #[serde(rename = "type")]
    pub kind: ExtensionUiResponseTag,
    pub id: JsString,
    #[serde(flatten)]
    pub payload: RpcExtensionUiResponsePayload,
}

// Like commands, decode the raw tree so a lone unit in `value` reaches JsString intact; the
// variants are tried in the untagged declaration order.
impl<'de> Deserialize<'de> for RpcExtensionUiResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        decode_ui_response(&value).map_err(serde::de::Error::custom)
    }
}

fn decode_ui_response(value: &JsValue) -> Result<RpcExtensionUiResponse, String> {
    use RpcExtensionUiResponsePayload as Payload;
    let payload = if let Ok(answer) = command_field::<JsString>(value, "value") {
        Payload::Value { value: answer }
    } else if let Ok(confirmed) = command_field::<bool>(value, "confirmed") {
        Payload::Confirmed { confirmed }
    } else if let Ok(answers) = command_field::<JsObject>(value, "answers") {
        Payload::Answers { answers }
    } else if command_field::<bool>(value, "cancelled") == Ok(true) {
        Payload::Cancelled { cancelled: true }
    } else {
        return Err("data did not match any variant of untagged enum RpcExtensionUiResponsePayload".into());
    };
    Ok(RpcExtensionUiResponse {
        kind: command_field(value, "type")?,
        id: command_field(value, "id")?,
        payload,
    })
}

#[cfg(test)]
mod lossless_tests {
    use super::*;
    #[test]
    fn rpc_null_data_is_present_not_missing() {
        let raw = pi_js_compat::js_json::parse_lossless(
            r#"{"type":"response","command":"cycle_model","success":true,"data":null}"#,
        )
        .unwrap();
        let response: RpcResponse = pi_js_compat::js_json::from_value(&raw).unwrap();
        assert_eq!(response.data, Some(JsValue::Null));
    }

    #[test]
    fn rpc_command_content_fields_decode_raw_units() {
        for (kind, field) in [
            ("prompt", "message"),
            ("steer", "message"),
            ("follow_up", "message"),
            ("bash", "command"),
            ("set_session_name", "name"),
        ] {
            let raw = pi_js_compat::js_json!({"type": kind, field: JsString::from_utf16(vec![0xd800])});
            let command: RpcCommand = pi_js_compat::js_json::from_value(&raw).unwrap();
            let text = match command.body {
                RpcCommandBody::Prompt { message, .. }
                | RpcCommandBody::Steer { message, .. }
                | RpcCommandBody::FollowUp { message, .. } => message,
                RpcCommandBody::Bash { command, .. } => command,
                RpcCommandBody::SetSessionName { name } => name,
                _ => panic!("unexpected command"),
            };
            assert_eq!(text.units(), &[0xd800]);
        }
    }

    #[test]
    fn rpc_ids_paths_and_ui_answers_decode_raw_units() {
        let raw = pi_js_compat::js_json::parse_lossless(
            r#"{"type":"switch_session","sessionPath":"/s/\udc00.jsonl","id":"req-\ud800"}"#,
        )
        .unwrap();
        let command: RpcCommand = pi_js_compat::js_json::from_value(&raw).unwrap();
        assert_eq!(command.id.as_ref().unwrap().units().last(), Some(&0xd800));
        let RpcCommandBody::SwitchSession { session_path } = command.body else {
            panic!("switch_session")
        };
        assert!(session_path.units().contains(&0xdc00));

        let raw =
            pi_js_compat::js_json::parse_lossless(r#"{"type":"extension_ui_response","id":"ui-1","value":"a\ud800"}"#)
                .unwrap();
        let response: RpcExtensionUiResponse = pi_js_compat::js_json::from_value(&raw).unwrap();
        let RpcExtensionUiResponsePayload::Value { value } = response.payload else {
            panic!("value answer")
        };
        assert_eq!(value.units(), &[u16::from(b'a'), 0xd800]);
    }

    #[test]
    fn rpc_prompt_and_error_keep_unpaired_utf16_on_wire() {
        let raw = pi_js_compat::js_json::parse_lossless(r#"{"type":"prompt","message":"\ud800"}"#).unwrap();
        let command: RpcCommand = pi_js_compat::js_json::from_value(&raw).unwrap();
        let RpcCommandBody::Prompt { message, .. } = command.body else {
            panic!("prompt")
        };
        assert_eq!(message.units(), &[0xd800]);
        let response = RpcResponse::error(None, "prompt", message);
        let wire = crate::modes::rpc::serialize_json_line(&response).unwrap();
        assert!(wire.contains(r#""error":"\ud800""#));
    }
}
