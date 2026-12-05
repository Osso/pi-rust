//! Port of `coding-agent/src/modes/interactive/interactive-mode.ts`.
//!
//! The TypeScript class is the composition root for the interactive TUI. This
//! module keeps the same structure: pure formatting helpers first, then the
//! mode itself. Component factories and the TUI event loop are Rust-native;
//! deviations are recorded in `docs/porting/traceability/interactive-mode.md`.

use crate::modes::interactive::loaded_resources_format::{
    ResourceDisplayResult, ScopeGroupItem, build_scope_groups, format_context_path, format_diagnostics,
    format_display_path, format_extension_display_path, format_scope_groups, get_compact_extension_labels,
    get_compact_path_label, get_short_path,
};
use crate::modes::interactive::login_options::LoginAuthType;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use pi_agent_core::agent::types::{AgentEvent, AgentMessage};
use pi_agent_core::harness::QueueMode;
use pi_ai::auth::types::{AuthEvent, AuthInteraction, AuthPrompt, AuthPromptKind};
use pi_ai::request::{CallbackError, Fetch, HttpRequest};
use pi_ai::types::{AssistantMessage, ImageContent, Model};
use pi_js_compat::abort::{AbortReason, AbortSignal, AbortSubscription};
use pi_js_compat::date::js_now_millis;
use pi_js_compat::js_format;
use pi_js_compat::js_regex::JsRegex as Regex;
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::number::to_locale_string;
use pi_tui::EditorComponent;
use pi_tui::ProcessTerminal;
use pi_tui::TUI;
use pi_tui::autocomplete::{
    AutocompleteItem, AutocompleteProvider, CombinedAutocompleteProvider, CommandEntry, SlashCommand,
};
use pi_tui::components::editor::EditorOptions;
use pi_tui::components::loader::Loader;
use pi_tui::components::spacer::Spacer;
use pi_tui::components::text::Text;
use pi_tui::terminal::Terminal;
use pi_tui::tui::{
    Component, ComponentRef, Container, FlowRenderRegion, Focusable, OverlayHandle, OverlayOptions, RenderRegion,
    TuiExt, TuiInputListenerResult, component,
};

use crate::bundled_extensions::agents_core::shared::ChildAgentSession;
use crate::core::agent_session::{
    AgentSession, AgentSessionError, AgentSessionEvent, CycleDirection, PromptOptions, StreamingBehavior,
};
use crate::core::agent_session_runtime::AgentSessionRuntime;
use crate::core::diagnostics::{ResourceDiagnostic, ResourceDiagnosticType};
use crate::core::extensions::types::{
    BoxFuture, ExtensionAutocompleteProviderFactory, ExtensionEditorFactory, ExtensionUiComponent,
    ExtensionUiComponentFactory, ExtensionUiContext, ExtensionUiCustomFactory, ExtensionUiCustomOptions,
    ExtensionUiDialogOptions, ExtensionUiDone, ExtensionUiFooterFactory, ExtensionUiHeaderFactory, ExtensionUiTheme,
    ExtensionUiTui, ExtensionUiTuiBackend, ExtensionWidgetOptions, HandlerError, HeaderExpansionHandler, NotifyType,
    SessionTransitionResult, TerminalInputHandler, ThemeInfo, ThemeSetResult, WidgetPlacement, WorkingIndicatorOptions,
};
use crate::core::footer_data_provider::{ContextUsage, ExtensionStatus, FooterDataProvider, FooterSessionOverride};
use crate::core::keybindings::KeybindingsManager;
use crate::core::model_registry::ModelRegistry;
use crate::core::model_resolver::{find_exact_model_reference_match, resolve_model_scope_from_models};
use crate::core::multi_agent_store::{
    AgentCurrentActivity, AgentLifecycle, AgentSnapshot, MultiAgentStore, lifecycle_name,
};
use crate::core::permissions::presets::{SandboxProfileName, SandboxProfileScope};
use crate::core::runtime_message_markers::{RuntimeMessageMarker, is_duplicate_turn_assistant_message};
use crate::core::session_archive_storage::is_archived_session_file;
use crate::core::session_control_db::{ControlDbError, ControlDbErrorKind};
use crate::core::session_manager::{CompactionEntry, KnownSessionEntry, SessionEntry, SessionManager};
use crate::core::session_transcript::read_session_transcript_path;
use crate::core::settings_manager::TreeFilterMode;
use crate::core::source_info::{SourceInfo, SourceScope};
use crate::core::trust_manager::ProjectTrustStore;
use crate::modes::interactive::compaction_queue_delivery::deliver_compaction_queue_prompts;
use crate::modes::interactive::compaction_queue_delivery::{PromptFuture, PromptPreflightCallback};
use crate::modes::interactive::components::agent_selection_banner::AgentSelectionBannerComponent;
use crate::modes::interactive::components::agent_switcher::AgentSwitcherComponent;
use crate::modes::interactive::components::approval_selector::{ApprovalSelectorComponent, ApprovalSelectorOptions};
use crate::modes::interactive::components::armin::ArminComponent;
use crate::modes::interactive::components::assistant_message::AssistantMessageComponent;
use crate::modes::interactive::components::bash_execution::{BashExecutionComponent, BashExecutionOptions};
use crate::modes::interactive::components::bordered_loader::{BorderedLoader, BorderedLoaderOptions};
use crate::modes::interactive::components::branch_summary_message::BranchSummaryMessageComponent;
use crate::modes::interactive::components::compaction_summary_message::CompactionSummaryMessageComponent;
use crate::modes::interactive::components::countdown_timer::CountdownTimer;
use crate::modes::interactive::components::custom_editor::{AppActionHandler, CustomEditor, CustomEditorOptions};
use crate::modes::interactive::components::custom_entry::CustomEntryComponent;
use crate::modes::interactive::components::custom_message::CustomMessageComponent;
use crate::modes::interactive::components::daxnuts::DaxnutsComponent;
use crate::modes::interactive::components::earendil_announcement::EarendilAnnouncementComponent;
use crate::modes::interactive::components::elapsed_time::{MIN_VISIBLE_ELAPSED_MS, format_elapsed_duration};
use crate::modes::interactive::components::extension_editor::{ExtensionEditorComponent, ExtensionEditorHost};
use crate::modes::interactive::components::extension_input::{ExtensionInputComponent, ExtensionInputOptions};
use crate::modes::interactive::components::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use crate::modes::interactive::components::footer::FooterComponent;
use crate::modes::interactive::components::keybinding_hints::{key_hint, key_text, raw_key_hint};
use crate::modes::interactive::components::login_dialog::LoginDialogComponent;
use crate::modes::interactive::components::model_selector::{ModelSelectorComponent, ModelSelectorUi};
use crate::modes::interactive::components::oauth_selector::{
    AuthSelectorMode, AuthSelectorProvider, OAuthSelectorComponent,
};
use crate::modes::interactive::components::sandbox_selector::{
    SandboxScope, SandboxSelectorComponent, SandboxSelectorOptions, SandboxSelectorSelection,
};
use crate::modes::interactive::components::scoped_models_selector::{
    EnabledIds, ModelsCallbacks, ModelsConfig, ScopedModelsSelectorComponent,
};
use crate::modes::interactive::components::session_selector::{
    ProgressCallback, RenameSessionFn, SessionListLoader, SessionSelectorComponent,
};
use crate::modes::interactive::components::settings_selector::{
    SettingsCallbacks, SettingsConfig, SettingsSelectorComponent, SteeringMode,
};
use crate::modes::interactive::components::skill_invocation_message::SkillInvocationMessageComponent;
use crate::modes::interactive::components::tool_execution::{
    ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult, ToolExecutionStartOptions,
};
use crate::modes::interactive::components::tree_selector::{FilterMode, TreeSelectorComponent};
use crate::modes::interactive::components::trust_selector::{TrustSelectorComponent, TrustSelectorOptions};
use crate::modes::interactive::components::user_message::UserMessageComponent;
use crate::modes::interactive::components::user_message_selector::{UserMessageItem, UserMessageSelectorComponent};
use crate::modes::interactive::interactive_root_compositor::{
    InteractiveRootCompositorOptions, create_interactive_root_compositor,
};
use crate::modes::interactive::login_options::get_login_provider_options;
use crate::modes::interactive::login_options::get_logout_provider_options;
use crate::modes::interactive::model_search::{ModelSearchItem, list_selectable_models, search_models};
use crate::modes::interactive::scoped_model_patterns::{create_scoped_model_pattern_mapper, scoped_model_id};
use crate::modes::interactive::theme::{Theme, ThemeColor, with_theme};
use crate::utils::fs_watch::{FS_WATCH_RETRY_DELAY_MS, WatchEventKind, watch_with_error_handler};
use crate::utils::git::parse_git_url;
use crate::utils::paths::{PathInputOptions, node_basename, node_dirname, node_join, resolve_path};
use crate::utils::shell::kill_tracked_detached_children;
use crate::utils::uncaught::{ERROR, format_uncaught, set_process_crash_handler, swallow_panics, throw_uncaught};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, encode_node_utf8};
#[cfg(test)]
use serde_json::Value;

pub(crate) const PARTIAL_UPDATE_RENDER_THROTTLE_MS: u64 = 50;

const ANTHROPIC_SUBSCRIPTION_AUTH_WARNING: &str = "Anthropic subscription auth is active. Third-party harness usage draws from extra usage and is billed per token, not your Claude plan limits. Manage extra usage at https://claude.ai/settings/usage.";
pub(crate) const FOLLOW_UP_BODY_PREVIEW_LENGTH: usize = 50;
const GENERIC_GOAL_CONTINUATION: &str =
    "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.";

pub(crate) fn is_unknown_model(model: Option<&pi_ai::types::Model>) -> bool {
    model.is_some_and(|model| model.provider == "unknown" && model.id == "unknown" && model.api == "unknown")
}

/// `DEAD_TERMINAL_ERROR_CODES`: `EIO`, `EPIPE`, `ENOTCONN`.
const DEAD_TERMINAL_ERROR_CODES: [i32; 3] = [
    rustix::io::Errno::IO.raw_os_error(),
    rustix::io::Errno::PIPE.raw_os_error(),
    rustix::io::Errno::NOTCONN.raw_os_error(),
];

/// Node's stream error message: `<syscall> <CODE>` (`write EPIPE`).
pub fn terminal_error_message(failure: &pi_tui::terminal::TerminalIoError) -> JsString {
    js_format!(
        "{} {}",
        failure.syscall,
        crate::utils::child_process::node_error_code(&failure.error)
    )
}

/// `isDeadTerminalError`: the terminal is gone (closed pty, dead SSH pipe).
pub fn is_dead_terminal_error(error: &std::io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(|code| DEAD_TERMINAL_ERROR_CODES.contains(&code))
}

/// Decision made by `uncaughtCrash` before it touches the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrashAction {
    /// The terminal is gone: exit 129 without running restore writes.
    EmergencyExit,
    /// A crash is already being handled: exit 1 immediately.
    ExitOne,
    /// Restore the terminal, report the error, exit 1.
    RestoreAndReport,
}

fn crash_action(dead_terminal: bool, is_shutting_down: bool) -> CrashAction {
    if dead_terminal {
        return CrashAction::EmergencyExit;
    }
    if is_shutting_down {
        return CrashAction::ExitOne;
    }
    CrashAction::RestoreAndReport
}

/// What `terminalErrorHandler` does with a stdin/stdout/stderr error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalErrorAction {
    /// `emergencyTerminalExit()`.
    EmergencyExit,
    /// `return`: a raw-mode failure is reported elsewhere.
    Ignore,
    /// `throw error`: it becomes an uncaught exception.
    Rethrow,
}

fn terminal_error_action(error: &std::io::Error) -> TerminalErrorAction {
    if is_dead_terminal_error(error) {
        return TerminalErrorAction::EmergencyExit;
    }
    if pi_tui::is_terminal_raw_mode_failure(error) {
        return TerminalErrorAction::Ignore;
    }
    TerminalErrorAction::Rethrow
}

/// Frozen `isDeadTerminalError` checks `.code`, not the thrown object's class.
fn payload_is_dead_terminal_error(payload: &(dyn Any + Send)) -> bool {
    use pi_js_compat::abort::AbortReason;
    if let Some(error) = payload.downcast_ref::<std::io::Error>() {
        return is_dead_terminal_error(error);
    }
    let value = if let Some(error) = payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
        error.value()
    } else if let Some(error) = payload.downcast_ref::<CallbackError>() {
        match error.thrown_value() {
            AbortReason::Error(error) | AbortReason::DomException(error) => error.value(),
            AbortReason::Value(value) => value,
        }
    } else {
        return false;
    };
    value
        .get("code")
        .and_then(JsValue::as_string)
        .is_some_and(|code| code == "EIO" || code == "EPIPE" || code == "ENOTCONN")
}

fn extension_terminal_input_error_message(payload: &(dyn Any + Send)) -> JsString {
    if let Some(error) = payload.downcast_ref::<CallbackError>() {
        return error
            .error_or_string_message()
            .unwrap_or_else(|_| JsString::from("Unknown error occurred"));
    }
    if let Some(error) = payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
        return error.message.clone();
    }
    if let Some(error) = payload.downcast_ref::<crate::utils::uncaught::UncaughtError>() {
        return error.message.clone();
    }
    if let Some(error) = payload.downcast_ref::<std::io::Error>() {
        return error.to_string().into();
    }
    if let Some(message) = payload.downcast_ref::<JsString>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.as_str().into();
    }
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).into();
    }
    "Unknown error occurred".into()
}

/// `getDirectoryCompletions`: directories under `prefix` resolved against `cwd`.
pub(crate) fn get_directory_completions(prefix: &JsString, cwd: &JsString) -> Vec<AutocompleteItem> {
    let quoted = prefix.starts_with('"');
    let raw_prefix = if quoted {
        prefix.slice(1, prefix.len())
    } else {
        prefix.clone()
    };
    let normalized_prefix = raw_prefix.replace(std::path::MAIN_SEPARATOR, "/");
    if let Some(item) = directory_root_completion(&normalized_prefix, quoted) {
        return vec![item];
    }
    let ends_with_slash = normalized_prefix.ends_with('/');
    let typed_dir = if ends_with_slash {
        normalized_prefix.clone()
    } else {
        pi_tui::autocomplete::posix_dirname(&normalized_prefix)
    };
    let typed_name = if ends_with_slash || normalized_prefix.is_empty() {
        JsString::default()
    } else {
        pi_tui::autocomplete::posix_basename(&normalized_prefix)
    };
    let display_dir = if typed_dir == "." {
        JsString::default()
    } else {
        typed_dir
    };
    let search_dir = if display_dir.is_empty() {
        &JsString::from(".")
    } else {
        &display_dir
    };
    let Ok(search_dir) = resolve_path(search_dir, cwd, &PathInputOptions::default()) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(encode_node_utf8(&search_dir)) else {
        return Vec::new();
    };
    let typed_name_lower = typed_name.to_lowercase();
    let mut names: Vec<JsString> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|file_type| file_type.is_dir()))
        .map(|entry| JsString::from(entry.file_name().to_string_lossy().as_ref()))
        .filter(|name| name.to_lowercase().starts_with(&typed_name_lower))
        .collect();
    names.sort_by(|a, b| pi_js_compat::collator::locale_compare_utf16(a.units(), b.units()));
    names
        .iter()
        .map(|name| directory_completion_item(name, &display_dir, quoted))
        .collect()
}

fn directory_root_completion(normalized_prefix: &JsString, quoted: bool) -> Option<AutocompleteItem> {
    match normalized_prefix {
        value if value == "~" => Some(directory_completion_value(&"~/".into(), quoted, &"~/".into())),
        value if value == ".." => Some(directory_completion_value(&"../".into(), quoted, &"../".into())),
        value if value == "." => Some(directory_completion_value(&"./".into(), quoted, &"./".into())),
        _ => None,
    }
}

fn directory_completion_item(entry_name: &JsString, display_dir: &JsString, quoted: bool) -> AutocompleteItem {
    let display_path = join_display_directory(display_dir, entry_name);
    directory_completion_value(&display_path, quoted, &js_format!("{}/", entry_name))
}

fn directory_completion_value(display_path: &JsString, quoted: bool, label: &JsString) -> AutocompleteItem {
    let needs_quote = quoted
        || display_path
            .units()
            .iter()
            .any(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit));
    let escaped_path = display_path.replace('"', "\\\"");
    let value = if needs_quote {
        js_format!("\"{}\"", escaped_path)
    } else {
        display_path.to_owned()
    };
    AutocompleteItem {
        value,
        label: label.to_owned(),
        description: None,
    }
}

fn join_display_directory(display_dir: &JsString, entry_name: &JsString) -> JsString {
    if display_dir == "/" {
        return js_format!("/{}/", entry_name);
    }
    if display_dir.ends_with('/') {
        return js_format!("{}{}/", display_dir, entry_name);
    }
    if display_dir.is_empty() {
        js_format!("{}/", entry_name)
    } else {
        js_format!("{}/{}/", display_dir, entry_name)
    }
}

fn model_argument_completions(models: &[Model], prefix: &JsString) -> Option<Vec<AutocompleteItem>> {
    if models.is_empty() {
        return None;
    }
    let items: Vec<ModelSearchItem> = models
        .iter()
        .map(|model| ModelSearchItem {
            id: model.id.clone(),
            provider: model.provider.clone(),
            name: Some(model.name.clone()),
        })
        .collect();
    let filtered = search_models(&items, prefix, |item| item.clone());
    if filtered.is_empty() {
        return None;
    }
    Some(
        filtered
            .iter()
            .map(|item| AutocompleteItem {
                value: js_format!("{}/{}", item.provider, item.id),
                label: (item.id.clone()).into(),
                description: Some((item.provider.clone()).into()),
            })
            .collect(),
    )
}

fn autocomplete_item_from_value(value: &pi_js_compat::js_json::JsValue) -> Option<AutocompleteItem> {
    let object = value.as_object()?;
    let item_value = object.get("value")?.as_string()?;
    let label = object
        .get("label")
        .and_then(pi_js_compat::js_json::JsValue::as_string)
        .unwrap_or(item_value);
    Some(AutocompleteItem {
        value: item_value.to_owned(),
        label: label.to_owned(),
        description: object
            .get("description")
            .and_then(pi_js_compat::js_json::JsValue::as_string)
            .cloned(),
    })
}

/// Shell-quote a value the way the source resume hint does.
pub(crate) fn quote_if_needed(value: &JsString) -> JsString {
    let safe = !value.is_empty()
        && !value.units().iter().any(|unit| {
            !((*unit <= 0x7f && (*unit as u8).is_ascii_alphanumeric())
                || JsString::from("_-./~:@").units().contains(unit))
        });
    if safe {
        return value.to_owned();
    }
    js_format!("'{}'", value.replace('\'', "'\\''"))
}

pub(crate) fn is_skill_invocation(
    text: &JsString,
    prompt_templates: &[crate::core::prompt_templates::PromptTemplate],
) -> bool {
    if crate::parse_skill_block(text).is_some() || text.starts_with("/skill:") {
        return true;
    }
    crate::parse_skill_block(crate::core::prompt_templates::expand_prompt_template(
        JsString::from(text),
        prompt_templates,
    ))
    .is_some()
}

/// `formatResumeCommand`: printable `pi --session ...` hint.
pub fn format_resume_command(
    session_manager: &crate::core::session_manager::SessionManager,
) -> Result<Option<JsString>, crate::core::session_manager::SessionManagerError> {
    use std::io::IsTerminal;

    if !std::io::stdout().is_terminal() {
        return Ok(None);
    }
    if !session_manager.is_persisted() {
        return Ok(None);
    }
    let Some(session_file) = session_manager.get_session_file() else {
        return Ok(None);
    };
    if !exists_sync(session_file) {
        return Ok(None);
    }

    let mut args = vec![crate::config::package_config().app_name.clone()];
    if !session_manager.uses_default_session_dir()? {
        args.push(JsString::from("--session-dir"));
        args.push(quote_if_needed(session_manager.get_session_dir()));
    }
    args.push(JsString::from("--session"));
    args.push(session_manager.get_session_id().to_owned());
    Ok(Some(JsString::join(args, " ")))
}

pub(crate) fn format_follow_up_preview(message: impl Into<JsString>) -> JsString {
    let message = message.into();
    let sender = agent_sender(&message).unwrap_or_else(|| {
        if message.trim() == GENERIC_GOAL_CONTINUATION {
            "goal".into()
        } else {
            "unknown".into()
        }
    });
    let marker = "\nMessage:\n";
    let body = message
        .find(marker)
        .map(|index| {
            let remainder = message.slice(index + marker.len(), message.len());
            remainder
                .find(marker)
                .map_or_else(|| remainder.clone(), |end| remainder.slice(0, end))
        })
        .unwrap_or_else(|| message.clone());
    let body = body.split('\n').next().unwrap_or_default().trim();
    let preview = if body.len() > FOLLOW_UP_BODY_PREVIEW_LENGTH {
        body.slice(0, FOLLOW_UP_BODY_PREVIEW_LENGTH) + "…"
    } else {
        body
    };
    JsString::from("Follow-up from ") + sender + ": " + preview
}

fn agent_sender(message: &JsString) -> Option<JsString> {
    let units = message.units();
    let is_line_end = |unit: u16| matches!(unit, 0x000a | 0x000d | 0x2028 | 0x2029);
    for start in 0..units.len() {
        if start > 0 && !is_line_end(units[start - 1]) {
            continue;
        }
        const PREFIX: &[u16] = &[45, 32, 97, 103, 101, 110, 116, 58];
        if !units[start..].starts_with(PREFIX) {
            continue;
        }
        let line = message.slice(start + PREFIX.len(), message.len());
        let trimmed = line.trim_start();
        let end = trimmed
            .units()
            .iter()
            .position(|unit| is_line_end(*unit))
            .unwrap_or(trimmed.len());
        if end > 0 {
            return Some(trimmed.slice(0, end).trim());
        }
        if line.units().iter().any(|unit| !is_line_end(*unit)) {
            return Some(JsString::default());
        }
    }
    None
}

fn format_session_info(stats: &crate::core::agent_session::SessionStats, name: Option<&JsString>) -> JsString {
    with_theme(|theme| {
        let mut info = js_format!("{}\n\n", theme.bold("Session Info"));
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            info.push_str(&js_format!("{} {}\n", theme.fg(ThemeColor::Dim, "Name:"), name));
        }
        info.push_str(&js_format!(
            "{} {}\n",
            theme.fg(ThemeColor::Dim, "File:"),
            stats.session_file.as_ref().unwrap_or(&JsString::from("In-memory"))
        ));
        info.push_str(&js_format!(
            "{} {}\n\n",
            theme.fg(ThemeColor::Dim, "ID:"),
            stats.session_id
        ));
        info.push_str(&js_format!("{}\n", theme.bold("Messages")));
        for (label, count) in [
            ("User:", stats.user_messages),
            ("Assistant:", stats.assistant_messages),
            ("Tool Calls:", stats.tool_calls),
            ("Tool Results:", stats.tool_results),
            ("Total:", stats.total_messages),
        ] {
            info.push_str(&js_format!("{} {}\n", theme.fg(ThemeColor::Dim, label), count));
        }
        info.push_str(&js_format!("\n{}\n", theme.bold("Tokens")));
        for (label, value) in [("Input:", stats.tokens.input), ("Output:", stats.tokens.output)] {
            info.push_str(&js_format!(
                "{} {}\n",
                theme.fg(ThemeColor::Dim, label),
                to_locale_string(value)
            ));
        }
        if stats.tokens.cache_read > 0.0 {
            info.push_str(&js_format!(
                "{} {}\n",
                theme.fg(ThemeColor::Dim, "Cache Read:"),
                to_locale_string(stats.tokens.cache_read)
            ));
        }
        if stats.tokens.cache_write > 0.0 {
            info.push_str(&js_format!(
                "{} {}\n",
                theme.fg(ThemeColor::Dim, "Cache Write:"),
                to_locale_string(stats.tokens.cache_write)
            ));
        }
        info.push_str(&js_format!(
            "{} {}\n",
            theme.fg(ThemeColor::Dim, "Total:"),
            to_locale_string(stats.tokens.total)
        ));
        if stats.cost > 0.0 {
            info.push_str(&js_format!(
                "\n{}\n{} {}",
                theme.bold("Cost"),
                theme.fg(ThemeColor::Dim, "Total:"),
                pi_js_compat::number::to_fixed(stats.cost, 4)
            ));
        }
        info
    })
}

// ============================================================================
// Loaded-resource formatting
// ============================================================================

fn loaded_theme_source_path(theme: &Theme) -> Option<&JsString> {
    theme.source_path.as_ref().filter(|path| !path.is_empty())
}

pub(crate) fn format_compact_list(items: &[JsString], sort: bool) -> JsString {
    let mut labels: Vec<JsString> = items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .collect();
    if sort {
        labels.sort_by(|left, right| pi_js_compat::collator::locale_compare_utf16(left.units(), right.units()));
    }
    with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("  {}", JsString::join(labels, ", "))))
}

pub(crate) fn section_header(name: &str) -> JsString {
    with_theme(|theme| theme.fg(ThemeColor::MdHeading, &js_format!("[{}]", name)))
}

/// `ExpandableText`: text whose content depends on the expansion state.
pub struct ExpandableText {
    collapsed_text: Box<dyn Fn() -> JsString>,
    expanded_text: Box<dyn Fn() -> JsString>,
    expanded: bool,
    padding_x: usize,
    padding_y: usize,
    text: pi_tui::components::text::Text,
}

impl ExpandableText {
    pub fn new(
        collapsed_text: impl Fn() -> JsString + 'static,
        expanded_text: impl Fn() -> JsString + 'static,
        expanded: bool,
        padding_x: usize,
        padding_y: usize,
    ) -> Self {
        let text = pi_tui::components::text::Text::new(
            if expanded { expanded_text() } else { collapsed_text() },
            padding_x,
            padding_y,
        );
        Self {
            collapsed_text: Box::new(collapsed_text),
            expanded_text: Box::new(expanded_text),
            expanded,
            padding_x,
            padding_y,
            text,
        }
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
        self.text.set_text(if expanded {
            (self.expanded_text)()
        } else {
            (self.collapsed_text)()
        });
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    pub fn padding(&self) -> (usize, usize) {
        (self.padding_x, self.padding_y)
    }
}

impl pi_tui::tui::Component for ExpandableText {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.text.render(width)
    }

    fn invalidate(&mut self) {
        pi_tui::tui::Component::invalidate(&mut self.text);
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

// ============================================================================
// Interactive TUI handle
// ============================================================================

/// Active terminal renderer (`createInteractiveTui`).
pub enum Renderer {
    Main(Rc<TUI>),
}

impl Renderer {
    /// Clones the renderer handle so callers never hold the `RefCell` borrow
    /// across a call that can re-enter the mode (for example input handlers
    /// that switch TUI mode).
    fn clone_ref(&self) -> Self {
        match self {
            Self::Main(tui) => Self::Main(Rc::clone(tui)),
        }
    }

    pub fn terminal(&self) -> Rc<RefCell<dyn Terminal>> {
        match self {
            Self::Main(tui) => TuiExt::terminal(tui.as_ref()),
        }
    }

    pub fn start(&self) -> Result<(), CallbackError> {
        match self {
            Self::Main(tui) => TuiExt::start(tui.as_ref()),
        }
    }

    pub fn stop(&self) -> Result<(), CallbackError> {
        match self {
            Self::Main(tui) => TuiExt::stop(tui.as_ref()),
        }
    }
}

/// `InteractiveTuiOptions`.
pub struct InteractiveTuiOptions {
    pub show_hardware_cursor: bool,
    pub log_directory: JsString,
    pub terminal: Option<Rc<RefCell<dyn Terminal>>>,
}

/// Composition root for selecting the interactive terminal renderer.
pub fn create_interactive_tui(options: InteractiveTuiOptions) -> Renderer {
    let terminal = options
        .terminal
        .unwrap_or_else(|| Rc::new(RefCell::new(ProcessTerminal::new())));
    Renderer::Main(TUI::with_options(
        terminal,
        Some(options.show_hardware_cursor),
        Some(PathBuf::from(encode_node_utf8(&options.log_directory))),
    ))
}

/// Stable TUI handle shared by the mode and its components.
pub struct InteractiveTuiHandle {
    renderer: RefCell<Renderer>,
}

impl ModelSelectorUi for InteractiveTuiHandle {
    fn request_render(&self) {
        InteractiveTuiHandle::request_render(self);
    }
}

impl InteractiveTuiHandle {
    /// Clone the active renderer out of the cell so dispatching input or
    /// rendering cannot re-enter the `RefCell` borrow.
    fn renderer(&self) -> Renderer {
        match &*self.renderer.borrow() {
            Renderer::Main(tui) => Renderer::Main(Rc::clone(tui)),
        }
    }

    pub fn new(renderer: Renderer) -> Rc<Self> {
        Rc::new(Self {
            renderer: RefCell::new(renderer),
        })
    }

    pub fn terminal(&self) -> Rc<RefCell<dyn Terminal>> {
        self.renderer.borrow().clone_ref().terminal()
    }

    pub fn add_child(&self, child: ComponentRef) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::add_child(tui.as_ref(), child),
        }
    }

    pub fn clear(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::clear(tui.as_ref()),
        }
    }

    pub fn set_focus(&self, component: Option<ComponentRef>) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::set_focus(tui.as_ref(), component),
        }
    }

    pub fn get_focused_component(&self) -> Option<ComponentRef> {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::get_focused_component(tui.as_ref()),
        }
    }

    pub fn request_render(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::request_render(tui.as_ref(), false),
        }
    }

    pub fn request_component_render(&self, component: &ComponentRef) -> Result<bool, CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => tui.request_component_render(component),
        }
    }

    pub fn render_now(&self) -> Result<(), CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::render_now(tui.as_ref(), true),
        }
    }

    /// Invalidate the live tree before the next render, not from an input callback.
    pub fn invalidate(&self) {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().request_invalidation(),
        }
    }

    pub fn start(&self) -> Result<(), CallbackError> {
        self.renderer.borrow().clone_ref().start()
    }

    pub fn stop(&self) -> Result<(), CallbackError> {
        self.renderer.borrow().clone_ref().stop()
    }

    pub fn flush_pending(&self) -> Result<(), CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::flush_pending(tui.as_ref()),
        }
    }

    pub fn process_events(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::process_events(tui.as_ref()),
        }
    }

    async fn process_events_with_async(&self, after_event: impl AsyncFnMut() -> bool) {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().process_events_with_async(after_event).await,
        }
    }

    fn flush_pending_renders(&self) -> Result<(), CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().flush_pending_renders(),
        }
    }

    pub fn get_show_hardware_cursor(&self) -> bool {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::get_show_hardware_cursor(tui.as_ref()),
        }
    }

    pub fn get_clear_on_shrink(&self) -> bool {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::get_clear_on_shrink(tui.as_ref()),
        }
    }

    pub fn set_show_hardware_cursor(&self, enabled: bool) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::set_show_hardware_cursor(tui.as_ref(), enabled),
        }
    }

    pub fn set_clear_on_shrink(&self, enabled: bool) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::set_clear_on_shrink(tui.as_ref(), enabled),
        }
    }

    pub fn request_render_force(&self) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::request_render(tui.as_ref(), true),
        }
    }

    pub fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::set_terminal_color_scheme_notifications(tui.as_ref(), enabled),
        }
    }

    pub fn on_terminal_color_scheme_change(
        &self,
        listener: Rc<dyn Fn(pi_tui::terminal_colors::TerminalColorScheme)>,
    ) -> usize {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::on_terminal_color_scheme_change(tui.as_ref(), listener),
        }
    }

    pub fn remove_terminal_color_scheme_listener(&self, id: usize) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => tui.base().remove_terminal_color_scheme_listener(id),
        }
    }

    pub fn query_terminal_background_color(
        &self,
        timeout: Duration,
    ) -> Option<Option<pi_tui::terminal_colors::RgbColor>> {
        let renderer = self.renderer.borrow().clone_ref();
        let query = match &renderer {
            Renderer::Main(tui) => TuiExt::query_terminal_background_color(tui.as_ref(), timeout),
        };
        self.wait_for_terminal_query(|| query.result())
    }

    pub fn query_terminal_color_scheme(
        &self,
        timeout: Duration,
    ) -> Option<Option<pi_tui::terminal_colors::TerminalColorScheme>> {
        let renderer = self.renderer.borrow().clone_ref();
        let query = match &renderer {
            Renderer::Main(tui) => TuiExt::query_terminal_color_scheme(tui.as_ref(), timeout),
        };
        self.wait_for_terminal_query(|| query.result())
    }

    fn wait_for_terminal_query<T>(&self, result: impl Fn() -> Option<T>) -> Option<T> {
        loop {
            self.process_events();
            if let Some(value) = result() {
                return Some(value);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn show_overlay(&self, component: ComponentRef, options: Option<OverlayOptions>) -> OverlayHandle {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::show_overlay(tui.as_ref(), component, options),
        }
    }

    pub fn hide_overlay(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::hide_overlay(tui.as_ref()),
        }
    }

    pub fn has_overlay_entries(&self) -> bool {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().has_overlay_entries(),
        }
    }

    pub fn add_input_listener(&self, listener: Rc<dyn Fn(&JsString) -> TuiInputListenerResult>) -> usize {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::add_input_listener(tui.as_ref(), listener),
        }
    }

    pub fn remove_input_listener(&self, id: usize) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::remove_input_listener(tui.as_ref(), id),
        }
    }

    pub fn set_on_debug(&self, handler: Rc<dyn Fn()>) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::set_on_debug(tui.as_ref(), handler),
        }
    }

    pub fn create_flow_render_region(&self, component: ComponentRef) -> Option<FlowRenderRegion> {
        match self.renderer() {
            Renderer::Main(tui) => Some(TUI::create_flow_render_region(&tui, component)),
        }
    }

    pub fn create_render_region(&self, component: ComponentRef) -> Option<RenderRegion> {
        match self.renderer() {
            Renderer::Main(tui) => Some(TUI::create_render_region(&tui, component)),
        }
    }
}

/// Local host wrapper because `EditorHost` cannot be implemented for `Rc<T>`.
pub struct InteractiveTuiHost(pub Rc<InteractiveTuiHandle>);

impl pi_tui::components::editor::EditorHost for InteractiveTuiHost {
    fn terminal_rows(&self) -> usize {
        self.0.terminal().borrow().rows()
    }

    fn request_render(&self) {
        InteractiveTuiHandle::request_render(self.0.as_ref());
    }

    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        match &*self.0.renderer.borrow() {
            Renderer::Main(tui) => Rc::new(TUI::create_fixed_cell(tui)),
        }
    }
}

impl ExtensionEditorHost for InteractiveTuiHost {
    fn suspend(&self) -> Result<(), CallbackError> {
        self.0.stop()
    }

    fn resume(&self) -> Result<(), CallbackError> {
        self.0.start()
    }

    fn request_forced_render(&self) {
        match &*self.0.renderer.borrow() {
            Renderer::Main(tui) => TuiExt::request_render(tui.as_ref(), true),
        }
    }
}

/// `TUI` surface consumed by the interactive theme controller.
struct InteractiveThemeUi(Rc<InteractiveTuiHandle>);

impl crate::modes::interactive::theme::ThemeUi for InteractiveThemeUi {
    fn invalidate(&self) {
        self.0.invalidate();
    }

    fn request_render(&self) {
        self.0.request_render();
    }

    fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
        self.0.set_terminal_color_scheme_notifications(enabled);
    }

    fn on_terminal_color_scheme_change(
        &self,
        listener: Rc<dyn Fn(crate::modes::interactive::theme::TerminalTheme)>,
    ) -> usize {
        self.0.on_terminal_color_scheme_change(Rc::new(move |scheme| {
            let theme = match scheme {
                pi_tui::terminal_colors::TerminalColorScheme::Dark => {
                    crate::modes::interactive::theme::TerminalTheme::Dark
                }
                pi_tui::terminal_colors::TerminalColorScheme::Light => {
                    crate::modes::interactive::theme::TerminalTheme::Light
                }
            };
            listener(theme);
        }))
    }

    fn query_terminal_background_color(
        &self,
        timeout: Duration,
    ) -> Result<Option<pi_tui::terminal_colors::RgbColor>, crate::modes::interactive::theme::ThemeQueryError> {
        Ok(self.0.query_terminal_background_color(timeout).flatten())
    }

    fn query_terminal_color_scheme(
        &self,
        timeout: Duration,
    ) -> Option<
        Result<
            Option<crate::modes::interactive::theme::TerminalTheme>,
            crate::modes::interactive::theme::ThemeQueryError,
        >,
    > {
        Some(Ok(self.0.query_terminal_color_scheme(timeout).flatten().map(
            |scheme| match scheme {
                pi_tui::terminal_colors::TerminalColorScheme::Dark => {
                    crate::modes::interactive::theme::TerminalTheme::Dark
                }
                pi_tui::terminal_colors::TerminalColorScheme::Light => {
                    crate::modes::interactive::theme::TerminalTheme::Light
                }
            },
        )))
    }
}

/// Component adapter so the mode can hold a typed container and mount it.
pub struct SharedContainer(pub Rc<RefCell<Container>>);

impl SharedContainer {
    pub fn create() -> (Rc<RefCell<Container>>, ComponentRef) {
        let container = Rc::new(RefCell::new(Container::new()));
        let component = component(SharedContainer(Rc::clone(&container)));
        (container, component)
    }
}

impl Component for SharedContainer {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.0.borrow_mut().invalidate();
    }

    fn render_region_children(&self) -> Option<Vec<ComponentRef>> {
        Some(self.0.borrow().children().to_vec())
    }
}

/// Adapter mounting the login dialog while the auth bridge mutates it.
pub struct SharedLoginDialog(pub Rc<RefCell<LoginDialogComponent>>);

impl Component for SharedLoginDialog {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0
            .try_borrow_mut()
            .map(|mut dialog| dialog.render(width))
            .unwrap_or_default()
    }

    fn handle_input(&mut self, data: &JsString) {
        if let Ok(mut dialog) = self.0.try_borrow_mut() {
            dialog.handle_input(data);
        }
    }

    fn invalidate(&mut self) {
        if let Ok(mut dialog) = self.0.try_borrow_mut() {
            dialog.invalidate();
        }
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Focusable for SharedLoginDialog {
    fn focused(&self) -> bool {
        self.0.try_borrow().map(|dialog| dialog.focused()).unwrap_or(false)
    }

    fn set_focused(&mut self, focused: bool) {
        if let Ok(mut dialog) = self.0.try_borrow_mut() {
            dialog.set_focused(focused);
        }
    }
}

/// Adapter mounting the share loader while the command mutates it.
pub struct SharedBorderedLoader(pub Rc<RefCell<BorderedLoader>>);

impl Component for SharedBorderedLoader {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0
            .try_borrow_mut()
            .map(|mut loader| loader.render(width))
            .unwrap_or_default()
    }

    fn handle_input(&mut self, data: &JsString) {
        let on_abort = self.0.borrow().abort_for_input(data);
        if let Some(on_abort) = on_abort {
            on_abort();
        }
    }

    fn invalidate(&mut self) {
        if let Ok(mut loader) = self.0.try_borrow_mut() {
            loader.invalidate();
        }
    }
}

/// Adapter mounting the session selector while its async loads mutate it.
pub struct SharedSessionSelector(pub Rc<tokio::sync::Mutex<SessionSelectorComponent>>);

impl Component for SharedSessionSelector {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0
            .try_lock()
            .map(|mut selector| selector.render(width))
            .unwrap_or_default()
    }

    fn handle_input(&mut self, data: &JsString) {
        if let Ok(mut selector) = self.0.try_lock() {
            selector.handle_input(data);
        }
    }

    fn wants_input(&self) -> bool {
        self.0.try_lock().map(|selector| selector.wants_input()).unwrap_or(true)
    }

    fn invalidate(&mut self) {
        if let Ok(mut selector) = self.0.try_lock() {
            selector.invalidate();
        }
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Focusable for SharedSessionSelector {
    fn focused(&self) -> bool {
        self.0.try_lock().map(|selector| selector.focused()).unwrap_or(false)
    }

    fn set_focused(&mut self, focused: bool) {
        if let Ok(mut selector) = self.0.try_lock() {
            selector.set_focused(focused);
        }
    }
}

/// Adapter mounting the current editor through the component contract.
pub struct AnyEditorHandle(pub Rc<RefCell<dyn EditorComponent>>);

impl Component for AnyEditorHandle {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        let input = self.0.borrow_mut().handle_input_deferred(data);
        input.run(|resume| resume(&mut *self.0.borrow_mut()));
    }

    fn wants_input(&self) -> bool {
        true
    }

    fn invalidate(&mut self) {
        self.0.borrow_mut().invalidate();
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        self.0.borrow_mut().as_focusable_mut()?;
        Some(self)
    }
}

impl Focusable for AnyEditorHandle {
    fn focused(&self) -> bool {
        self.0
            .borrow_mut()
            .as_focusable_mut()
            .is_some_and(|editor| editor.focused())
    }

    fn set_focused(&mut self, focused: bool) {
        if let Some(editor) = self.0.borrow_mut().as_focusable_mut() {
            editor.set_focused(focused);
        }
    }
}

/// Drive the editor's due autocomplete request without keeping a RefCell borrow while waiting.
async fn drive_autocomplete(editor: Rc<RefCell<dyn EditorComponent>>) {
    let now = Instant::now();
    let deadline = editor.borrow().next_autocomplete_poll_at(now);
    let Some(deadline) = deadline else {
        return std::future::pending().await;
    };
    if deadline > now {
        tokio::time::sleep_until(deadline.into()).await;
    }
    std::future::poll_fn(|cx| editor.borrow_mut().poll_autocomplete_request(cx)).await;
}

type EditorSubmitCallback = Pin<Box<dyn Future<Output = ()>>>;

/// `InteractiveModeOptions`.
pub type SteerMultiAgent =
    Arc<dyn Fn(JsString, JsString, JsString) -> BoxFuture<'static, Result<(), JsString>> + Send + Sync>;
/// `cancelMultiAgent`: outer `Err` is a thrown failure; inner `Err` is the rejected
/// `CancelReservedAgentResult` error code; `Ok` carries the returned agent lifecycle.
pub type CancelMultiAgent =
    Arc<dyn Fn(JsString) -> BoxFuture<'static, Result<Result<AgentLifecycle, JsString>, JsString>> + Send + Sync>;

#[derive(Default)]
pub struct InteractiveModeOptions {
    pub migrated_providers: Vec<JsString>,
    pub model_fallback_message: Option<JsString>,
    pub auto_trust_on_reload_cwd: Option<JsString>,
    pub initial_message: Option<JsString>,
    pub initial_images: Option<Vec<ImageContent>>,
    pub initial_messages: Vec<JsString>,
    pub control_message: Option<crate::core::session_control_db::IncomingControlMessage>,
    pub verbose: bool,
    pub control_db_path: Option<JsString>,
    /// Shared first-party multi-agent store for agent slot selection.
    pub multi_agent_store: Option<Arc<MultiAgentStore>>,
    /// Live child sessions that can supply tool completion events before transcript persistence.
    pub multi_agent_runtime_handles: Option<crate::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles>,
    /// Wake an active multi-agent wait after main-session steering is queued.
    pub wake_wait_agents_after_steering: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Submit editor text to the selected agent through the lifecycle coordinator.
    pub steer_multi_agent: Option<SteerMultiAgent>,
    /// Request cancellation of the selected agent's runtime.
    pub cancel_multi_agent: Option<CancelMultiAgent>,
}

/// `PromptActivitySource`: non-streaming work that keeps the prompt animated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PromptActivitySource {
    Bash,
    BranchSummary,
    Compaction,
    Retry,
    SummaryMaterialization,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompactionQueuedMessage {
    text: JsString,
    mode: &'static str,
}

/// Async operations queued by synchronous TUI callbacks.
enum ModeAction {
    Submit(JsString),
    Shutdown,
    ExternalEditor,
    FollowUp,
    Dequeue,
    RefreshEditorBorder,
    CycleModel(CycleDirection),
    NewSession,
    StartProviderLogin(AuthSelectorProvider),
}

/// Run an action on its own local task, signalling when its first poll finishes.
/// Frozen async callbacks start before the next key; pending work must not block input.
fn spawn_mode_action(action: impl Future<Output = ()> + 'static) -> tokio::sync::oneshot::Receiver<()> {
    let (started, receiver) = tokio::sync::oneshot::channel();
    let mut action = Box::pin(action);
    tokio::task::spawn_local(async move {
        let mut started = Some(started);
        std::future::poll_fn(|context| {
            let poll = action.as_mut().poll(context);
            if let Some(started) = started.take() {
                let _ = started.send(());
            }
            poll
        })
        .await;
    });
    receiver
}

/// Shared, thread-safe counters used by the extension UI bridge.
pub struct UiShared {
    owner_thread: std::thread::ThreadId,
    rows: std::sync::atomic::AtomicUsize,
    columns: std::sync::atomic::AtomicUsize,
}

impl UiShared {
    fn new() -> Self {
        Self {
            owner_thread: std::thread::current().id(),
            rows: std::sync::atomic::AtomicUsize::new(24),
            columns: std::sync::atomic::AtomicUsize::new(80),
        }
    }
}

struct PendingClipboardTempFileCleanup {
    session: AgentSession,
    subscription_id: u64,
    text: JsString,
}

/// Requests crossing from extension threads into the TUI thread.
enum UiRequest {
    LifecycleTransition(pi_ai::request::BoxFuture<'static, ()>),
    RendererCompletion(pi_ai::request::BoxFuture<'static, ()>),
    CallOnOwner(Box<dyn FnOnce(&InteractiveMode) + Send>),
    BashOutput(JsString),
    ClipboardTempFilesSettled(u64),
    Select {
        title: JsString,
        options: Vec<JsString>,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    },
    Confirm {
        title: JsString,
        message: JsString,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<bool>,
    },
    Input {
        title: JsString,
        placeholder: Option<JsString>,
        timeout: Option<f64>,
        secret: bool,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    },
    AbortExtensionDialog(Arc<()>),
    Editor {
        title: JsString,
        prefill: Option<JsString>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    },
    Notify {
        message: JsString,
        notify_type: Option<NotifyType>,
    },
    ShowExtensionError {
        extension_path: JsString,
        error: JsString,
        stack: Option<String>,
    },
    RequestRender,
    RequestComponentRender(usize),
    RequestRenderForce,
    SetWorkingMessage(Option<JsString>),
    SetWorkingVisible(bool),
    SetWorkingIndicator(Option<WorkingIndicatorOptions>),
    SetHiddenThinkingLabel(Option<JsString>),
    SetWidget {
        key: JsString,
        content: Option<Vec<JsString>>,
        placement: WidgetPlacement,
    },
    SetWidgetComponent {
        key: JsString,
        content: Option<ExtensionUiComponentFactory>,
        placement: WidgetPlacement,
    },
    SetTitle(JsString),
    SetFooter(Option<ExtensionUiFooterFactory>),
    SetDefaultFooter(Option<ExtensionUiFooterFactory>),
    Custom {
        factory: ExtensionUiCustomFactory,
        options: Option<ExtensionUiCustomOptions>,
        respond: tokio::sync::oneshot::Sender<Result<Option<JsValue>, CallbackError>>,
    },
    AddTerminalInput {
        handler: TerminalInputHandler,
        respond: std::sync::mpsc::Sender<usize>,
    },
    RemoveTerminalInput(usize),
    AddAutocompleteProvider(ExtensionAutocompleteProviderFactory),
    ShowApprovalSelector,
    ShowSandboxSelector,
    RuntimeNewSession {
        options: Option<crate::core::extensions::types::NewSessionOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeFork {
        entry_id: JsString,
        options: Option<crate::core::extensions::types::ForkOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeNavigateTree {
        entry_id: JsString,
        options: Option<crate::core::extensions::types::NavigateTreeOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeSwitchSession {
        path: JsString,
        options: Option<crate::core::extensions::types::SwitchSessionOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeReload {
        respond: tokio::sync::oneshot::Sender<()>,
    },
    RuntimeRestart {
        options: Option<crate::core::extensions::types::RestartOptions>,
        respond: tokio::sync::oneshot::Sender<Result<(), crate::core::extensions::types::HandlerError>>,
    },
    AbortAndRestoreQueued,
    ShutdownRequested,
}

thread_local! {
    static MODE_REGISTRY: std::cell::RefCell<HashMap<usize, std::rc::Weak<InteractiveMode>>> =
        std::cell::RefCell::new(HashMap::new());
    static NEXT_MODE_ID: std::cell::Cell<usize> = const { std::cell::Cell::new(1) };
}

fn register_mode(mode: &Rc<InteractiveMode>) -> usize {
    NEXT_MODE_ID.with(|next| {
        let id = next.get();
        next.set(id + 1);
        MODE_REGISTRY.with(|registry| {
            registry.borrow_mut().insert(id, Rc::downgrade(mode));
        });
        id
    })
}

/// `resolveEnabledModelsPersistTarget`.
fn resolve_enabled_models_persist_target(
    project_enabled_models: Option<&JsValue>,
    patterns: Option<Vec<JsString>>,
) -> (Option<Vec<JsString>>, crate::core::settings_manager::SettingsScope) {
    use crate::core::settings_manager::SettingsScope;
    if project_enabled_models.is_none() {
        return (patterns, SettingsScope::Global);
    }
    (Some(patterns.unwrap_or_default()), SettingsScope::Project)
}

/// `sortNamedSessionsFirst`: order named sessions first, then by modification time.
fn sort_named_sessions_first(
    sessions: Vec<crate::core::session_manager::SessionInfo>,
) -> Vec<crate::core::session_manager::SessionInfo> {
    let mut sessions = sessions;
    pi_js_compat::array_sort::js_array_sort(&mut sessions, |a, b| {
        let a_named = crate::modes::interactive::components::session_selector_search::has_session_name(a);
        let b_named = crate::modes::interactive::components::session_selector_search::has_session_name(b);
        if a_named != b_named {
            return if a_named { -1.0 } else { 1.0 };
        }
        b.modified - a.modified
    });
    sessions
}

fn tree_filter_mode(mode: TreeFilterMode) -> FilterMode {
    match mode {
        TreeFilterMode::Default => FilterMode::Default,
        TreeFilterMode::NoTools => FilterMode::NoTools,
        TreeFilterMode::UserOnly => FilterMode::UserOnly,
        TreeFilterMode::LabeledOnly => FilterMode::LabeledOnly,
        TreeFilterMode::All => FilterMode::All,
    }
}

fn with_mode<R>(id: usize, f: impl FnOnce(Rc<InteractiveMode>) -> R) -> Option<R> {
    MODE_REGISTRY.with(|registry| {
        let mode = registry.borrow().get(&id).and_then(std::rc::Weak::upgrade)?;
        Some(f(mode))
    })
}

fn create_compaction_queue_delivery_error_handler(
    mode_id: usize,
) -> Rc<dyn Fn(crate::core::agent_session::AgentSessionError)> {
    Rc::new(move |error| {
        if let Some(mode) = with_mode(mode_id, |mode| mode) {
            mode.show_compaction_queue_delivery_error(&error);
        }
    })
}

fn create_compaction_queue_prompt_error_handler(
    mode_id: usize,
    restore_queue: Vec<CompactionQueuedMessage>,
) -> Rc<dyn Fn(crate::core::agent_session::AgentSessionError, bool)> {
    Rc::new(move |error, accepted| {
        if let Some(mode) = with_mode(mode_id, |mode| mode) {
            if accepted {
                mode.restore_compaction_queue(restore_queue.clone(), error.message());
            } else {
                mode.show_compaction_queue_delivery_error(&error);
            }
        }
    })
}

fn prompt_compaction_queue_message(
    session: AgentSession,
    message: CompactionQueuedMessage,
    preflight_result: PromptPreflightCallback,
) -> PromptFuture<crate::core::agent_session::AgentSessionError> {
    let streaming_behavior = if message.mode == "steer" {
        StreamingBehavior::Steer
    } else {
        StreamingBehavior::FollowUp
    };
    Box::pin(async move {
        session
            .prompt(
                &message.text,
                PromptOptions {
                    streaming_behavior: Some(streaming_behavior),
                    preflight_result: Some(preflight_result),
                    ..PromptOptions::default()
                },
            )
            .await
    })
}

/// Completes an extension UI request with the value the mode sends back.
async fn await_ui_response<T, E: Into<HandlerError>>(
    receiver: tokio::sync::oneshot::Receiver<Result<T, E>>,
) -> Result<T, HandlerError> {
    receiver
        .await
        .map_err(|error| HandlerError::new(error.to_string()))?
        .map_err(Into::into)
}

/// Sends a pending UI response once, then drops the shared slot.
fn respond_once<T>(responder: &RefCell<Option<tokio::sync::oneshot::Sender<T>>>, value: T) {
    if let Some(respond) = responder.borrow_mut().take() {
        let _ = respond.send(value);
    }
}

/// Cancels a selector, restoring the editor and repainting.
fn cancel_restores_editor(mode_id: usize) -> Rc<dyn Fn()> {
    Rc::new(move || {
        with_mode(mode_id, |mode| {
            mode.restore_editor();
            mode.ui.request_render();
        });
    })
}

/// TUI-thread implementation of `ExtensionUiContext`.
struct InteractiveUiContext {
    id: usize,
    sender: std::sync::mpsc::Sender<UiRequest>,
    shared: Arc<UiShared>,
}

impl InteractiveUiContext {
    fn send(&self, request: UiRequest) {
        if self.sender.send(request).is_err() {
            // The TUI thread is gone; extension requests become no-ops, matching
            // the source's noOpUIContext after shutdown.
        }
    }

    /// Read or update live UI state before returning. The owner must not wait on its own queue.
    fn call_on_owner<T: Send + 'static>(&self, call: impl FnOnce(&InteractiveMode) -> T + Send + 'static) -> Option<T> {
        if std::thread::current().id() == self.shared.owner_thread {
            return with_mode(self.id, |mode| call(&mode));
        }
        let (respond, response) = std::sync::mpsc::channel();
        let request = UiRequest::CallOnOwner(Box::new(move |mode| {
            let _ = respond.send(call(mode));
        }));
        self.sender.send(request).ok()?;
        response.recv().ok()
    }

    fn update_state(
        &self,
        update: impl FnOnce(&InteractiveMode) -> Result<(), CallbackError> + Send + 'static,
    ) -> Result<(), CallbackError> {
        self.call_on_owner(update).unwrap_or(Ok(()))
    }

    fn request_abortable_dialog<T: Default + Send + 'static>(
        &self,
        opts: Option<&ExtensionUiDialogOptions>,
        request: impl FnOnce(Option<AbortSignal>, tokio::sync::oneshot::Sender<T>) -> UiRequest,
    ) -> BoxFuture<'_, Result<T, CallbackError>> {
        let signal = opts.and_then(|opts| opts.signal.clone());
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Box::pin(async { Ok(T::default()) });
        }
        let (respond, receiver) = tokio::sync::oneshot::channel();
        self.send(request(signal, respond));
        Box::pin(async move { receiver.await.map_err(|error| CallbackError::new(error.to_string())) })
    }
}

impl ExtensionUiContext for InteractiveUiContext {
    fn select<'a>(
        &'a self,
        title: &JsString,
        options: &[JsString],
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        self.request_abortable_dialog(opts, |signal, respond| UiRequest::Select {
            title: title.to_owned(),
            options: options.to_vec(),
            timeout: opts.and_then(|opts| opts.timeout),
            signal,
            respond,
        })
    }

    fn confirm<'a>(
        &'a self,
        title: &JsString,
        message: &JsString,
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<bool, CallbackError>> {
        self.request_abortable_dialog(opts, |signal, respond| UiRequest::Confirm {
            title: title.to_owned(),
            message: message.to_owned(),
            timeout: opts.and_then(|opts| opts.timeout),
            signal,
            respond,
        })
    }

    fn input<'a>(
        &'a self,
        title: &JsString,
        placeholder: Option<&JsString>,
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        self.request_abortable_dialog(opts, |signal, respond| UiRequest::Input {
            title: title.to_owned(),
            placeholder: placeholder.cloned(),
            timeout: opts.and_then(|opts| opts.timeout),
            secret: opts.and_then(|opts| opts.secret).unwrap_or(false),
            signal,
            respond,
        })
    }

    fn notify(
        &self,
        message: &JsString,
        notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.send(UiRequest::Notify {
            message: message.to_owned(),
            notify_type,
        });
        Ok(())
    }

    fn request_render(&self) {
        self.send(UiRequest::RequestRender);
    }

    fn on_terminal_input(&self, handler: TerminalInputHandler) -> Box<dyn Fn() + Send + Sync> {
        let (respond, receiver) = std::sync::mpsc::channel();
        self.send(UiRequest::AddTerminalInput { handler, respond });
        let id = receiver.recv().unwrap_or_default();
        let sender = self.sender.clone();
        Box::new(move || {
            let _ = sender.send(UiRequest::RemoveTerminalInput(id));
        })
    }

    fn set_status(&self, key: &JsString, text: Option<ExtensionStatus>) -> Result<(), CallbackError> {
        let key = key.to_owned();
        self.update_state(move |mode| {
            mode.set_extension_status(&key, text);
            Ok(())
        })
    }

    fn set_working_message(&self, message: Option<&JsString>) {
        self.send(UiRequest::SetWorkingMessage(message.cloned()));
    }

    fn set_working_visible(&self, visible: bool) {
        self.send(UiRequest::SetWorkingVisible(visible));
    }

    fn set_working_indicator(&self, options: Option<&WorkingIndicatorOptions>) {
        self.send(UiRequest::SetWorkingIndicator(options.cloned()));
    }

    fn set_hidden_thinking_label(&self, label: Option<&JsString>) {
        self.send(UiRequest::SetHiddenThinkingLabel(label.cloned()));
    }

    fn set_widget(
        &self,
        key: &JsString,
        content: Option<&[JsString]>,
        options: Option<&ExtensionWidgetOptions>,
    ) -> Result<(), CallbackError> {
        self.send(UiRequest::SetWidget {
            key: key.to_owned(),
            content: content.map(<[JsString]>::to_vec),
            placement: options
                .and_then(|options| options.placement)
                .unwrap_or(WidgetPlacement::AboveEditor),
        });
        Ok(())
    }

    fn set_widget_component(
        &self,
        key: &JsString,
        content: Option<ExtensionUiComponentFactory>,
        options: Option<&ExtensionWidgetOptions>,
    ) {
        self.send(UiRequest::SetWidgetComponent {
            key: key.to_owned(),
            content,
            placement: options
                .and_then(|options| options.placement)
                .unwrap_or(WidgetPlacement::AboveEditor),
        });
    }

    fn set_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        self.send(UiRequest::SetFooter(factory));
    }

    fn set_default_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        self.send(UiRequest::SetDefaultFooter(factory));
    }

    fn set_header(&self, factory: Option<ExtensionUiHeaderFactory>) -> Result<(), CallbackError> {
        self.call_on_owner(move |mode| mode.set_extension_header(factory))
            .ok_or_else(|| CallbackError::new("Interactive UI is not available"))?
    }

    fn custom<'a>(
        &'a self,
        factory: ExtensionUiCustomFactory,
        options: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        self.send(UiRequest::Custom {
            factory,
            options,
            respond,
        });
        Box::pin(async move { receiver.await.map_err(|error| CallbackError::new(error.to_string()))? })
    }

    fn set_title(&self, title: &JsString) -> Result<(), CallbackError> {
        self.send(UiRequest::SetTitle(title.to_owned()));
        Ok(())
    }

    fn paste_to_editor(&self, text: &JsString) -> Result<(), CallbackError> {
        let paste = js_format!("\x1b[200~{}\x1b[201~", text);
        self.update_state(move |mode| {
            mode.editor().borrow_mut().handle_input(&paste);
            mode.ui.request_render();
            Ok(())
        })
    }

    fn set_editor_text(&self, text: &JsString) -> Result<(), CallbackError> {
        let text = text.to_owned();
        self.update_state(move |mode| {
            mode.editor().borrow_mut().set_text(&text)?;
            mode.ui.request_render();
            Ok(())
        })
    }

    fn get_editor_text(&self) -> Result<JsString, CallbackError> {
        self.call_on_owner(|mode| mode.editor().borrow().get_expanded_text())
            .unwrap_or_else(|| Ok(JsString::default()))
    }

    fn add_autocomplete_provider(&self, factory: ExtensionAutocompleteProviderFactory) {
        self.send(UiRequest::AddAutocompleteProvider(factory));
    }

    fn set_editor_component(&self, factory: Option<ExtensionEditorFactory>) {
        self.update_state(move |mode| mode.set_custom_editor_component(factory))
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    }

    fn get_editor_component(&self) -> Option<ExtensionEditorFactory> {
        self.call_on_owner(|mode| mode.editor_component_factory.borrow().clone())
            .flatten()
    }

    fn editor<'a>(
        &'a self,
        title: &JsString,
        prefill: Option<&JsString>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        self.send(UiRequest::Editor {
            title: title.to_owned(),
            prefill: prefill.cloned(),
            respond,
        });
        Box::pin(async move { receiver.await.map_err(|error| CallbackError::new(error.to_string())) })
    }

    fn get_all_themes(&self) -> Vec<ThemeInfo> {
        crate::modes::interactive::theme::get_available_themes_with_paths()
            .unwrap_or_else(|error| {
                crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message())
            })
            .into_iter()
            .map(|info| crate::core::extensions::types::ThemeInfo {
                name: info.name,
                path: info.path,
            })
            .collect()
    }

    fn get_theme(&self, name: &JsString) -> Option<Arc<Theme>> {
        crate::modes::interactive::theme::get_theme_by_name(name)
    }

    fn set_theme(&self, name: &JsString) -> ThemeSetResult {
        with_mode(self.id, |mode| mode.set_theme_name(name)).unwrap_or(ThemeSetResult {
            success: false,
            error: Some("UI not available".into()),
        })
    }

    fn set_theme_object(&self, theme: Arc<Theme>) -> ThemeSetResult {
        with_mode(self.id, |mode| mode.set_theme_instance(theme)).unwrap_or(ThemeSetResult {
            success: false,
            error: Some("UI not available".into()),
        })
    }

    fn get_tools_expanded(&self) -> bool {
        self.call_on_owner(|mode| mode.tool_output_expanded.get())
            .unwrap_or(false)
    }

    fn set_tools_expanded(&self, expanded: bool) {
        self.update_state(move |mode| mode.set_tools_expanded(expanded))
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    }

    fn theme(&self) -> Result<Arc<Theme>, CallbackError> {
        crate::modes::interactive::theme::try_current_theme()
            .map_err(|error| CallbackError::from_error(error.message(), error))
    }
}

// Factories delivered through UiRequest stay Send + Sync; direct UI-thread factories need not.
type LocalExtensionUiCustomFactory = Rc<
    dyn Fn(
        crate::core::extensions::ExtensionUiFactoryContext,
        ExtensionUiDone,
    ) -> crate::core::extensions::ExtensionUiCustomResult,
>;

/// Thread-safe TUI handle passed to extension component factories.
struct InteractiveUiTuiBackend {
    mode_id: usize,
    shared: Arc<UiShared>,
    sender: std::sync::mpsc::Sender<UiRequest>,
}

impl ExtensionUiTuiBackend for InteractiveUiTuiBackend {
    fn full_redraws(&self) -> Option<usize> {
        with_mode(self.mode_id, |mode| match mode.ui.renderer() {
            Renderer::Main(tui) => tui.full_redraws(),
        })
    }

    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        with_mode(self.mode_id, |mode| {
            pi_tui::components::editor::EditorHost::create_fixed_cell(&InteractiveTuiHost(Rc::clone(&mode.ui)))
        })
        .expect("extension fixed cells must be created on the owning live UI thread")
    }

    fn show_overlay(
        &self,
        inner: Box<dyn ExtensionUiComponent>,
        options: Option<crate::core::extensions::ExtensionUiOverlayOptions>,
    ) -> Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle> {
        with_mode(self.mode_id, |mode| {
            let component = component(ExtensionComponentAdapter { inner: inner.into() });
            Rc::new(InteractiveOverlayHandle(
                mode.ui.show_overlay(component, options.map(Into::into)),
            )) as Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle>
        })
        .expect("extension overlays must be created on the owning live UI thread")
    }

    fn request_render(&self) {
        let _ = self.sender.send(UiRequest::RequestRender);
    }

    fn request_component_render(&self, component_identity: usize) {
        let _ = self.sender.send(UiRequest::RequestComponentRender(component_identity));
    }

    fn request_render_force(&self) {
        let _ = self.sender.send(UiRequest::RequestRenderForce);
    }

    fn stop(&self) -> Result<(), CallbackError> {
        with_mode(self.mode_id, |mode| mode.ui.stop()).expect("extension TUI stop requires the owning live UI thread")
    }

    fn start(&self) -> Result<(), CallbackError> {
        with_mode(self.mode_id, |mode| mode.ui.start()).expect("extension TUI start requires the owning live UI thread")
    }

    fn terminal_rows(&self) -> usize {
        self.shared.rows.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn terminal_columns(&self) -> usize {
        self.shared.columns.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Extension widget content: string lines or a factory-built component.
enum ExtensionWidget {
    Lines(Vec<JsString>),
    Component(ComponentRef),
}

/// Maximum widget lines before the truncation marker (source `MAX_WIDGET_LINES`).
const MAX_WIDGET_LINES: usize = 10;

/// Adapts a UI-local extension component to the `pi-tui` component contract.
struct ExtensionComponentAdapter {
    inner: Rc<dyn ExtensionUiComponent>,
}

/// Source `tui.ts` overlay handle, without moving its `Rc` state off-thread.
struct InteractiveOverlayHandle(OverlayHandle);

impl crate::core::extensions::ExtensionUiOverlayHandle for InteractiveOverlayHandle {
    fn hide(&self) {
        self.0.hide();
    }
    fn set_hidden(&self, hidden: bool) {
        self.0.set_hidden(hidden);
    }
    fn is_hidden(&self) -> bool {
        self.0.is_hidden()
    }
    fn focus(&self) {
        self.0.focus();
    }
    fn unfocus(&self) {
        self.0.unfocus();
    }
    fn unfocus_to(&self, target: Option<ComponentRef>) {
        self.0.unfocus_to(target);
    }
    fn is_focused(&self) -> bool {
        self.0.is_focused()
    }
}

impl Focusable for ExtensionComponentAdapter {
    fn focused(&self) -> bool {
        self.inner.focused() == Some(true)
    }

    fn set_focused(&mut self, focused: bool) {
        self.inner.set_focused(focused);
    }
}

impl Component for ExtensionComponentAdapter {
    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        self.inner.focused()?;
        Some(self)
    }

    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.inner.render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        self.inner.handle_input(data);
    }

    fn invalidate(&mut self) {
        self.inner.invalidate();
    }

    fn dispose(&mut self) {
        self.inner.dispose();
    }

    fn wants_input(&self) -> bool {
        self.inner.wants_input()
    }

    fn wants_key_release(&self) -> bool {
        self.inner.wants_key_release()
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

thread_local! {
    /// The mode currently driving this thread's UI. `onUserMessagePrepared`
    /// must be `Send + Sync` because `PromptOptions` is shared with the core
    /// session, but the callback runs on the UI thread; this lets the
    /// no-capture callback reach the active mode without changing that API.
    static ACTIVE_INTERACTIVE_MODE: RefCell<Option<std::rc::Weak<InteractiveMode>>> = const { RefCell::new(None) };
}

/// `onUserMessagePrepared` callback: renders the submitted user bubble before
/// the turn starts. The callback captures nothing, so it satisfies the
/// `Send + Sync` callback type while reaching the thread-local mode.
fn prepared_user_message_callback() -> crate::core::agent_session::UserMessagePreparedCallback {
    Arc::new(|message: &AgentMessage| {
        ACTIVE_INTERACTIVE_MODE.with(|slot| {
            if let Some(mode) = slot.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                mode.render_prepared_user_message(message);
            }
        });
    })
}

// ============================================================================
// InteractiveMode
// ============================================================================

/// UI work produced by a provider auth flow running off the TUI thread.
enum AuthUiEvent {
    Prompt(
        AuthPrompt,
        tokio::sync::oneshot::Sender<Result<Option<JsString>, JsString>>,
    ),
    Notify(AuthEvent),
}

type ManualCodePromise = tokio::sync::watch::Sender<Option<Result<JsString, CallbackError>>>;

/// `AuthInteraction` backed by the mode's UI loop.
struct InteractiveAuthInteraction {
    sender: std::sync::Mutex<std::sync::mpsc::Sender<AuthUiEvent>>,
    signal: pi_js_compat::abort::AbortSignal,
    manual_code: ManualCodePromise,
}

impl InteractiveAuthInteraction {
    fn notify_ui(&self, event: AuthEvent) {
        let _ = self.send(AuthUiEvent::Notify(event));
    }

    fn send(&self, event: AuthUiEvent) -> Result<(), CallbackError> {
        self.sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(event)
            .map_err(|_| CallbackError::new("Login cancelled"))
    }

    async fn request_prompt(&self, prompt: AuthPrompt) -> Result<Option<JsString>, CallbackError> {
        let prompt_signal = prompt.signal.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.send(AuthUiEvent::Prompt(prompt, sender))?;
        let result = match prompt_signal {
            Some(signal) => tokio::select! {
                result = receiver => result,
                _ = signal.wait() => return Err(CallbackError::new("Login cancelled")),
            },
            None => receiver.await,
        };
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(message)) => Err(CallbackError::new(message)),
            Err(_) => Err(CallbackError::new("Login cancelled")),
        }
    }
}

impl AuthInteraction for InteractiveAuthInteraction {
    fn signal(&self) -> pi_js_compat::abort::AbortSignal {
        self.signal.clone()
    }

    fn prompt(&self, prompt: AuthPrompt) -> pi_ai::request::BoxFuture<'_, Result<JsString, CallbackError>> {
        Box::pin(async move {
            self.request_prompt(prompt)
                .await?
                .ok_or_else(|| CallbackError::new("Login cancelled"))
        })
    }

    fn notify(&self, event: AuthEvent) -> Result<(), CallbackError> {
        self.notify_ui(event);
        Ok(())
    }
}

impl pi_ai::oauth::OAuthLoginCallbacks for InteractiveAuthInteraction {
    fn on_auth(&self, info: pi_ai::oauth::OAuthAuthInfo) -> Result<(), CallbackError> {
        self.notify_ui(AuthEvent::AuthUrl {
            url: info.url,
            instructions: info.instructions,
        });
        Ok(())
    }
    fn on_device_code(&self, info: pi_ai::oauth::OAuthDeviceCodeInfo) -> Result<(), CallbackError> {
        self.notify_ui(AuthEvent::DeviceCode {
            user_code: info.user_code,
            verification_uri: info.verification_uri,
            interval_seconds: info.interval_seconds,
            expires_in_seconds: info.expires_in_seconds,
        });
        Ok(())
    }
    fn on_prompt(
        &self,
        prompt: pi_ai::oauth::OAuthPrompt,
    ) -> pi_ai::request::BoxFuture<'_, Result<JsString, CallbackError>> {
        self.prompt(AuthPrompt {
            signal: Some(self.signal.clone()),
            kind: AuthPromptKind::Text {
                message: prompt.message,
                placeholder: prompt.placeholder,
            },
        })
    }
    fn on_progress(&self, message: &JsString) -> Result<(), CallbackError> {
        self.notify_ui(AuthEvent::Progress {
            message: message.clone(),
        });
        Ok(())
    }
    fn on_manual_code_input(&self) -> Option<pi_ai::request::BoxFuture<'_, Result<JsString, CallbackError>>> {
        Some(Box::pin(async move {
            let mut receiver = self.manual_code.subscribe();
            loop {
                if let Some(result) = receiver.borrow_and_update().clone() {
                    return result;
                }
                receiver
                    .changed()
                    .await
                    .expect("manual promise sender lives with callbacks");
            }
        }))
    }
    fn on_select(
        &self,
        prompt: pi_ai::oauth::OAuthSelectPrompt,
    ) -> pi_ai::request::BoxFuture<'_, Result<Option<JsString>, CallbackError>> {
        Box::pin(async move {
            self.request_prompt(AuthPrompt {
                signal: Some(self.signal.clone()),
                kind: AuthPromptKind::Select {
                    message: prompt.message,
                    options: prompt
                        .options
                        .into_iter()
                        .map(|option| pi_ai::auth::types::AuthSelectOption {
                            id: option.id,
                            label: option.label,
                            description: None,
                        })
                        .collect(),
                },
            })
            .await
        })
    }
    fn signal(&self) -> Option<pi_js_compat::abort::AbortSignal> {
        Some(self.signal.clone())
    }
}

/// Active auth flow UI state polled by the mode loop.
struct AuthUiState {
    receiver: std::sync::mpsc::Receiver<AuthUiEvent>,
    dialog: Rc<RefCell<LoginDialogComponent>>,
    manual_code: ManualCodePromise,
    uses_callback_server: bool,
}

/// Which session the status loader reflects (`workingLoaderView`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkingLoaderView {
    Main,
    Child,
}

fn hidden_loader_indicator() -> pi_tui::LoaderIndicatorOptions {
    pi_tui::LoaderIndicatorOptions {
        frames: Some(Vec::new()),
        interval_ms: None,
    }
}

/// Sets the text of a mounted `Loader` component.
fn set_loader_message(loader: &ComponentRef, message: impl Into<JsString>) {
    if let Some(loader) = loader
        .borrow_mut()
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Loader>())
    {
        loader.set_message(message);
    }
}

fn stop_loader(loader: &ComponentRef) {
    if let Some(loader) = loader
        .borrow_mut()
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Loader>())
    {
        loader.stop();
    }
}

/// `InteractiveMode`: TUI rendering and user interaction for the coding agent.
/// Frozen core-target shape guard, expressed without optional capability methods.
pub enum ResolvedMutationTarget {
    Core(Arc<dyn crate::core::extensions::types::SessionMutationTarget>),
    Interactive(Arc<dyn crate::core::extensions::types::ViewedSessionMutationTarget>),
}

pub type InteractiveSessionMutationTargetResolver =
    Arc<dyn Fn() -> Result<Option<ResolvedMutationTarget>, HandlerError> + Send + Sync>;

pub fn bind_interactive_mode_session_mutation_target_resolver(
    mode: &InteractiveMode,
    resolver: InteractiveSessionMutationTargetResolver,
) {
    *mode.session_mutation_target_resolver.borrow_mut() = Some(resolver);
}

#[derive(Clone)]
struct MountedHeader {
    component: ComponentRef,
    set_expanded: Option<HeaderExpansionHandler>,
}

struct ExtensionOverlayRegistration {
    overlay: Rc<RefCell<Option<OverlayHandle>>>,
    component: Rc<dyn ExtensionUiComponent>,
}

type ExtensionDialogCallbacks = (Arc<()>, Rc<dyn Fn(JsString)>, Rc<dyn Fn()>);

struct ExtensionDialogAbort {
    _subscription: AbortSubscription,
    on_cancel: Rc<dyn Fn()>,
}

struct ExtensionEditorDialog {
    token: Arc<()>,
    component: ComponentRef,
    dispose: Rc<dyn Fn()>,
    abort: Option<ExtensionDialogAbort>,
}

#[derive(Clone)]
struct LiveCompactionDisplay {
    entry_id: JsString,
    result: crate::core::compaction::CompactionResult,
    timestamp: JsString,
}

/// The constructed containers, editor, and footer for a new interactive mode.
struct InteractiveViewParts {
    header_container: Rc<RefCell<Container>>,
    loaded_resources_container: Rc<RefCell<Container>>,
    chat_container: Rc<RefCell<crate::modes::interactive::components::render_region_container::RenderRegionContainer>>,
    transcript_tail_container: Rc<RefCell<Container>>,
    pending_messages_container: Rc<RefCell<Container>>,
    status_container: Rc<RefCell<Container>>,
    widget_container_above: Rc<RefCell<Container>>,
    widget_container_below: Rc<RefCell<Container>>,
    editor_container: Rc<RefCell<Container>>,
    footer_container: Rc<RefCell<Container>>,
    root_compositor: RefCell<Option<ComponentRef>>,
    transcript_tail_region: RefCell<Option<Rc<FlowRenderRegion>>>,
    status_render_region: RefCell<Option<Rc<RenderRegion>>>,
    editor: RefCell<Rc<RefCell<dyn EditorComponent>>>,
    default_editor: Rc<RefCell<CustomEditor>>,
    editor_handle: RefCell<ComponentRef>,
    footer: Rc<RefCell<FooterComponent>>,
    footer_data_provider: Arc<FooterDataProvider>,
    branch_change_subscription: RefCell<Option<crate::core::footer_data_provider::BranchChangeSubscription>>,
    keybindings: KeybindingsManager,
}

impl InteractiveViewParts {
    fn new(
        session: &AgentSession,
        ui: &Rc<InteractiveTuiHandle>,
        agent_dir: &JsString,
        control_db_path: Option<&JsString>,
        editor_padding_x: usize,
        autocomplete_max_visible: usize,
    ) -> Result<Self, CallbackError> {
        let header_container = SharedContainer::create().0;
        let loaded_resources_container = SharedContainer::create().0;
        use crate::modes::interactive::components::render_region_container::RenderRegionContainer;
        let chat_ui = Rc::clone(ui);
        let chat_container = Rc::new(RefCell::new(RenderRegionContainer::new(Rc::new(move |child| {
            chat_ui
                .create_render_region(child)
                .expect("interactive renderer supports chat regions")
        }))));
        let transcript_tail_container = SharedContainer::create().0;
        let pending_messages_container = SharedContainer::create().0;
        let status_container = SharedContainer::create().0;
        let widget_container_above = SharedContainer::create().0;
        let widget_container_below = SharedContainer::create().0;
        let editor_container = SharedContainer::create().0;
        let footer_container = SharedContainer::create().0;

        let keybindings = KeybindingsManager::create(Some(agent_dir)).map_err(CallbackError::from)?;
        keybindings.clone().install();

        let prompt_templates = session.prompt_templates();
        let default_editor = Rc::new(RefCell::new(
            CustomEditor::new(
                Rc::new(InteractiveTuiHost(Rc::clone(ui))),
                crate::modes::interactive::theme::get_editor_theme(),
                keybindings.clone(),
                CustomEditorOptions {
                    editor: EditorOptions {
                        padding_x: Some(editor_padding_x),
                        autocomplete_max_visible: Some(autocomplete_max_visible),
                    },
                    legacy_prompt_history_path: Some(node_join(agent_dir, "prompt-history.json")),
                    prompt_history_control_db_path: control_db_path.cloned(),
                    prompt_history_filter: Some(Rc::new(move |text| !is_skill_invocation(text, &prompt_templates))),
                },
            )
            .map_err(CallbackError::from)?,
        ));
        let editor: Rc<RefCell<dyn EditorComponent>> = default_editor.clone();
        let editor_handle: ComponentRef = component(AnyEditorHandle(Rc::clone(&editor)));

        let footer_data_provider = Arc::new(FooterDataProvider::new(session.cwd()));
        let footer = Rc::new(RefCell::new(FooterComponent::new(
            Arc::new(session.clone()),
            Arc::clone(&footer_data_provider),
        )));
        footer
            .borrow_mut()
            .set_auto_compact_enabled(session.auto_compaction_enabled());
        Ok(Self {
            header_container,
            loaded_resources_container,
            chat_container,
            transcript_tail_container,
            pending_messages_container,
            status_container,
            widget_container_above,
            widget_container_below,
            editor_container,
            footer_container,
            root_compositor: RefCell::new(None),
            transcript_tail_region: RefCell::new(None),
            status_render_region: RefCell::new(None),
            editor: RefCell::new(editor),
            default_editor,
            editor_handle: RefCell::new(editor_handle),
            footer,
            footer_data_provider,
            branch_change_subscription: RefCell::new(None),
            keybindings,
        })
    }
}

/// Current input, streaming display, and prompt activity state.
struct ModeInteractionState {
    hide_thinking_block: Cell<bool>,
    output_pad: Cell<usize>,
    hidden_thinking_label: RefCell<JsString>,
    streaming_component: RefCell<Option<ComponentRef>>,
    streaming_message: RefCell<Option<AssistantMessage>>,
    duplicate_turn_assistant_messages: RefCell<Vec<(JsString, pi_ai::types::AssistantMessage)>>,
    executing_tool_names: RefCell<IndexMap<JsString, String>>,
    executing_tool_started_at: RefCell<IndexMap<JsString, f64>>,
    completed_tool_timings: RefCell<IndexMap<JsString, (f64, f64)>>,
    extension_widgets_above: RefCell<IndexMap<JsString, ExtensionWidget>>,
    extension_widgets_below: RefCell<IndexMap<JsString, ExtensionWidget>>,
    extension_overlays: RefCell<Vec<ExtensionOverlayRegistration>>,
    restore_extension_editor_slot: RefCell<Option<Rc<dyn Fn()>>>,
    last_status_spacer: RefCell<Option<ComponentRef>>,
    last_status_text: RefCell<Option<ComponentRef>>,
    last_sigint_time: Cell<f64>,
    last_escape_time: Cell<f64>,
    working_message: RefCell<Option<JsString>>,
    current_working_default_message: RefCell<JsString>,
    working_loader_view: RefCell<Option<WorkingLoaderView>>,
    retry_loader: RefCell<Option<ComponentRef>>,
    retry_countdown: RefCell<Option<CountdownTimer>>,
    retry_escape_handler: RefCell<Option<Rc<dyn Fn()>>>,
    auto_compaction_escape_handler: RefCell<Option<Rc<dyn Fn()>>>,
    auto_compaction_loader: RefCell<Option<ComponentRef>>,
    auto_compaction_source_hint: RefCell<Option<crate::core::compaction::CompactionSourceInfo>>,
    thinking_started_at: Cell<Option<f64>>,
    completed_thinking_ms: Cell<Option<f64>>,
    thinking_timer_next: Cell<Option<f64>>,
    tool_waiting_timer_next: Cell<Option<f64>>,
    child_activity_timer_next: Cell<Option<f64>>,
    working_visible: Cell<bool>,
    working_indicator_options: RefCell<Option<WorkingIndicatorOptions>>,
    prompt_activity_sources: RefCell<std::collections::BTreeSet<PromptActivitySource>>,
    response_complete_notification:
        RefCell<Option<Box<dyn crate::core::desktop_notification::DesktopNotificationHandle>>>,
}

impl ModeInteractionState {
    fn new(hide_thinking_block: bool, output_pad: usize) -> Self {
        Self {
            hide_thinking_block: Cell::new(hide_thinking_block),
            output_pad: Cell::new(output_pad),
            hidden_thinking_label: RefCell::new("Thinking...".into()),
            streaming_component: RefCell::new(None),
            streaming_message: RefCell::new(None),
            duplicate_turn_assistant_messages: RefCell::new(Vec::new()),
            executing_tool_names: RefCell::new(IndexMap::new()),
            executing_tool_started_at: RefCell::new(IndexMap::new()),
            completed_tool_timings: RefCell::new(IndexMap::new()),
            extension_widgets_above: RefCell::new(IndexMap::new()),
            extension_widgets_below: RefCell::new(IndexMap::new()),
            extension_overlays: RefCell::new(Vec::new()),
            restore_extension_editor_slot: RefCell::new(None),
            last_status_spacer: RefCell::new(None),
            last_status_text: RefCell::new(None),
            last_sigint_time: Cell::new(0.0),
            last_escape_time: Cell::new(0.0),
            working_message: RefCell::new(None),
            current_working_default_message: RefCell::new("Thinking...".into()),
            working_loader_view: RefCell::new(None),
            retry_loader: RefCell::new(None),
            retry_countdown: RefCell::new(None),
            retry_escape_handler: RefCell::new(None),
            auto_compaction_escape_handler: RefCell::new(None),
            auto_compaction_loader: RefCell::new(None),
            auto_compaction_source_hint: RefCell::new(None),
            thinking_started_at: Cell::new(None),
            completed_thinking_ms: Cell::new(None),
            thinking_timer_next: Cell::new(None),
            tool_waiting_timer_next: Cell::new(None),
            child_activity_timer_next: Cell::new(None),
            working_visible: Cell::new(true),
            working_indicator_options: RefCell::new(None),
            prompt_activity_sources: RefCell::new(std::collections::BTreeSet::new()),
            response_complete_notification: RefCell::new(None),
        }
    }
}

type PendingToolComponents = IndexMap<JsString, Rc<RefCell<ToolExecutionComponent>>>;

pub struct InteractiveMode {
    runtime: AgentSessionRuntime,
    auto_trust_on_reload_cwd: RefCell<Option<JsString>>,
    options: InteractiveModeOptions,
    multi_agent_store: Option<Arc<MultiAgentStore>>,
    child_view: RefCell<Option<ChildAgentView>>,
    session_mutation_target_resolver: RefCell<Option<InteractiveSessionMutationTargetResolver>>,
    child_view_watch_events: RefCell<Option<std::sync::mpsc::Receiver<ChildViewWatchEvent>>>,
    child_view_watch_sender: std::sync::mpsc::Sender<ChildViewWatchEvent>,
    multi_agent_updates: RefCell<Option<tokio::sync::mpsc::UnboundedReceiver<(AgentSnapshot, bool)>>>,
    multi_agent_subscription: RefCell<Option<crate::core::multi_agent_store::AgentSubscription>>,
    agent_slot_input_listener: Cell<Option<usize>>,
    interrupt_input_listener: Cell<Option<usize>>,
    ui: Rc<InteractiveTuiHandle>,
    header_container: Rc<RefCell<Container>>,
    loaded_resources_container: Rc<RefCell<Container>>,
    chat_container: Rc<RefCell<crate::modes::interactive::components::render_region_container::RenderRegionContainer>>,
    transcript_tail_container: Rc<RefCell<Container>>,
    pending_messages_container: Rc<RefCell<Container>>,
    status_container: Rc<RefCell<Container>>,
    widget_container_above: Rc<RefCell<Container>>,
    widget_container_below: Rc<RefCell<Container>>,
    editor_container: Rc<RefCell<Container>>,
    footer_container: Rc<RefCell<Container>>,
    root_compositor: RefCell<Option<ComponentRef>>,
    transcript_tail_region: RefCell<Option<Rc<FlowRenderRegion>>>,
    status_render_region: RefCell<Option<Rc<RenderRegion>>>,
    editor: RefCell<Rc<RefCell<dyn EditorComponent>>>,
    default_editor: Rc<RefCell<CustomEditor>>,
    editor_handle: RefCell<ComponentRef>,
    footer: Rc<RefCell<FooterComponent>>,
    footer_data_provider: Arc<FooterDataProvider>,
    branch_change_subscription: RefCell<Option<crate::core::footer_data_provider::BranchChangeSubscription>>,
    keybindings: KeybindingsManager,
    version: JsString,
    is_initialized: Cell<bool>,
    actions: RefCell<VecDeque<ModeAction>>,
    editor_submit_callbacks: RefCell<Vec<EditorSubmitCallback>>,
    pending_user_inputs: RefCell<VecDeque<JsString>>,
    user_input_available: tokio::sync::Notify,
    events: RefCell<Option<tokio::sync::mpsc::UnboundedSender<AgentSessionEvent>>>,
    ui_requests: RefCell<Option<std::sync::mpsc::Receiver<UiRequest>>>,
    ui_sender: std::sync::mpsc::Sender<UiRequest>,
    ui_shared: Arc<UiShared>,
    ui_id: Cell<usize>,
    unsubscribe: RefCell<Option<(AgentSession, u64)>>,
    shutdown_requested: Cell<bool>,
    is_shutting_down: Arc<AtomicBool>,
    signal_handlers: RefCell<Vec<tokio::task::JoinHandle<()>>>,
    interaction: ModeInteractionState,
    tool_output_expanded: Cell<bool>,
    is_bash_mode: Cell<bool>,
    pending_tools: RefCell<PendingToolComponents>,
    extension_editor_dialogs: RefCell<Vec<ExtensionEditorDialog>>,
    loading_animation: RefCell<Option<ComponentRef>>,
    now_millis: RefCell<Rc<dyn Fn() -> f64>>,
    compaction_queued_messages: RefCell<Vec<CompactionQueuedMessage>>,
    custom_footer: RefCell<Option<ComponentRef>>,
    default_extension_footer: RefCell<Option<ComponentRef>>,
    built_in_header: RefCell<Option<MountedHeader>>,
    custom_header: RefCell<Option<MountedHeader>>,
    changelog_markdown: RefCell<Option<JsString>>,
    startup_notices_shown: Cell<bool>,
    http_fetch: RefCell<Option<Arc<dyn Fetch>>>,
    anthropic_subscription_warning_shown: Cell<bool>,
    terminal_current_directory: RefCell<Option<JsString>>,
    theme_controller: RefCell<crate::modes::interactive::theme::InteractiveThemeController>,
    debug_handler: RefCell<Option<Rc<dyn Fn()>>>,
    terminal_input_listeners: RefCell<Vec<(usize, TerminalInputHandler)>>,
    autocomplete_provider: RefCell<Option<Rc<dyn pi_tui::autocomplete::AutocompleteProvider>>>,
    autocomplete_provider_wrappers: RefCell<Vec<ExtensionAutocompleteProviderFactory>>,
    editor_component_factory: RefCell<Option<ExtensionEditorFactory>>,
    fd_path: RefCell<Option<JsString>>,
    clipboard_temp_files: RefCell<crate::utils::clipboard_temp_files::ClipboardTempFileTracker>,
    pending_clipboard_temp_file_cleanups: RefCell<IndexMap<u64, PendingClipboardTempFileCleanup>>,
    next_clipboard_temp_file_cleanup_id: Cell<u64>,
    pending_compaction_summary_edit_id: RefCell<Option<JsString>>,
    live_compaction_display: RefCell<Option<LiveCompactionDisplay>>,
    active_session_selector: RefCell<Option<Rc<tokio::sync::Mutex<SessionSelectorComponent>>>>,
    active_bash_components: RefCell<Vec<ComponentRef>>,
    pending_bash_components: RefCell<Vec<ComponentRef>>,
    active_daxnuts_animations: RefCell<Vec<Rc<RefCell<DaxnutsComponent>>>>,
    active_armin_animations: RefCell<Vec<Rc<RefCell<ArminComponent>>>>,
    provisional_user_messages: RefCell<Vec<(AgentMessage, Vec<ComponentRef>)>>,
    auth_ui: RefCell<Option<AuthUiState>>,
}

/// A selected child transcript watch event delivered from the notify thread.
enum ChildViewWatchEvent {
    Changed,
    Error,
    ToolExecutionEnd {
        agent_id: JsString,
        event: Box<AgentSessionEvent>,
    },
}

fn agent_event(event: &AgentSessionEvent) -> Option<&AgentEvent> {
    match event {
        AgentSessionEvent::Agent(event) => Some(event),
        AgentSessionEvent::Message(message) => Some(&message.event),
        _ => None,
    }
}

fn format_aborted_message(retry_attempt: u64) -> JsString {
    if retry_attempt == 0 {
        return JsString::from("Operation aborted");
    }
    js_format!(
        "Aborted after {} retry attempt{}",
        retry_attempt,
        if retry_attempt > 1 { "s" } else { "" }
    )
}

/// Capture the retry count in the UI-only message before the session resets it.
fn snapshot_session_event_for_display(event: &AgentSessionEvent, retry_attempt: u64) -> AgentSessionEvent {
    let mut snapshot = event.clone();
    let agent_event = match &mut snapshot {
        AgentSessionEvent::Agent(event) => Some(event),
        AgentSessionEvent::Message(message) => Some(&mut message.event),
        _ => None,
    };
    if let Some(AgentEvent::MessageEnd {
        message: AgentMessage::Assistant(assistant),
    }) = agent_event
        && assistant.stop_reason == pi_ai::types::StopReason::Aborted
    {
        assistant.error_message = Some(format_aborted_message(retry_attempt));
    }
    snapshot
}

/// Selected child agent transcript shown in place of the main conversation.
struct ChildAgentView {
    transcript_path: Option<JsString>,
    agent_id: JsString,
    live_session: Option<Arc<dyn ChildAgentSession>>,
    live_event_subscription: Option<u64>,
    session_manager: Option<Arc<std::sync::Mutex<SessionManager>>>,
    watcher: Option<notify::RecommendedWatcher>,
    watch_path: Option<JsString>,
    reload_deadline: Option<Instant>,
    watch_retry_deadline: Option<Instant>,
    reload_retries: u32,
}

/// Agent slot selection keybindings (`AGENT_SLOT_KEYBINDINGS`).
const AGENT_SLOT_KEYBINDINGS: [(&str, i64); 9] = [
    ("app.agent.slot1", 0),
    ("app.agent.slot2", 1),
    ("app.agent.slot3", 2),
    ("app.agent.slot4", 3),
    ("app.agent.slot5", 4),
    ("app.agent.slot6", 5),
    ("app.agent.slot7", 6),
    ("app.agent.slot8", 7),
    ("app.agent.slot9", 8),
];

/// Maximum number of child transcript reload retries after a partial write.
const MAX_CHILD_TRANSCRIPT_RELOAD_RETRIES: u32 = 3;
/// Maximum agent log bytes rendered in the live placeholder.
const MAX_AGENT_LOG_VIEW_BYTES: usize = 64 * 1024;

/// `findReadableAgentFilePath`.
fn find_readable_agent_file_path(agent: &AgentSnapshot, label: &JsString) -> Option<JsString> {
    agent
        .result
        .as_ref()
        .and_then(|result| result.file_refs.as_ref())
        .and_then(|file_refs| {
            file_refs
                .iter()
                .find(|file_ref| file_ref.label.as_ref() == Some(label) && exists_sync(&file_ref.path))
                .map(|file_ref| file_ref.path.clone())
        })
}

/// `isCompleteJsonlFile`: an empty file or one ending in a newline.
fn is_complete_jsonl_file(path: &JsString) -> std::io::Result<bool> {
    let metadata = std::fs::metadata(encode_node_utf8(path))?;
    let size = metadata.len();
    if size == 0 {
        return Ok(true);
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(encode_node_utf8(path))?;
    file.seek(SeekFrom::Start(size - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] == b'\n')
}

/// Reads a child agent transcript for the selected-agent view.
pub fn read_child_transcript(path: &JsString, session_dir: &JsString) -> Option<Vec<AgentMessage>> {
    let path = read_session_transcript_path(path);
    if !exists_sync(&path) {
        return None;
    }
    let manager = SessionManager::open_read_only(&path, Some(session_dir)).ok()?;
    Some(manager.build_session_context().messages)
}

fn is_steerable_agent(agent: &AgentSnapshot) -> bool {
    let has_parent = agent.parent_id.as_ref() == Some(&JsString::from("main"));
    let has_transcript = agent
        .transcript
        .as_ref()
        .is_some_and(|transcript| !transcript.session_id.is_empty());
    has_parent
        && has_transcript
        && matches!(
            agent.lifecycle,
            AgentLifecycle::Running | AgentLifecycle::WaitingForInput | AgentLifecycle::SteeringPending
        )
}

fn is_interruptible_lifecycle(lifecycle: AgentLifecycle) -> bool {
    matches!(
        lifecycle,
        AgentLifecycle::Running | AgentLifecycle::SteeringPending | AgentLifecycle::Cancelling
    )
}

fn runtime_auth_status_callback(
    runtime: crate::core::model_registry::ModelRegistry,
) -> super::components::oauth_selector::GetAuthStatus {
    Rc::new(move |id| runtime.get_provider_auth_status(id))
}

impl InteractiveMode {
    /// Builds the interactive mode. Must run inside a tokio runtime context
    /// because [`FooterDataProvider`] captures the current runtime handle.
    pub async fn new(
        runtime: AgentSessionRuntime,
        options: InteractiveModeOptions,
        terminal: Option<Rc<RefCell<dyn Terminal>>>,
    ) -> Result<Rc<Self>, CallbackError> {
        let session = runtime.clone().session().clone();
        let settings_handle = session.settings_manager_handle();
        let settings = session.settings_manager();
        let show_hardware_cursor = settings.get_show_hardware_cursor();
        let clear_on_shrink = settings.get_clear_on_shrink();
        let editor_padding_x = settings.get_editor_padding_x() as usize;
        let autocomplete_max_visible = settings.get_autocomplete_max_visible() as usize;
        let hide_thinking_block = settings.get_hide_thinking_block();
        let output_pad = settings.get_output_pad() as usize;
        let theme_name = settings.get_theme().cloned();
        let agent_dir = session.agent_dir().to_owned();
        drop(settings);

        let mode_slot: Rc<RefCell<Option<std::rc::Weak<InteractiveMode>>>> = Rc::new(RefCell::new(None));
        let renderer = create_interactive_tui(InteractiveTuiOptions {
            show_hardware_cursor,
            log_directory: agent_dir.clone(),
            terminal,
        });
        let ui = InteractiveTuiHandle::new(renderer);
        ui.set_clear_on_shrink(clear_on_shrink);

        let theme_controller = Self::create_theme_controller(&session, &ui, &settings_handle, &mode_slot)?;

        let view = InteractiveViewParts::new(
            &session,
            &ui,
            &agent_dir,
            options.control_db_path.as_ref(),
            editor_padding_x,
            autocomplete_max_visible,
        )?;

        let mode = Self::assemble_mode(
            runtime,
            options,
            ui,
            theme_controller,
            view,
            hide_thinking_block,
            output_pad,
        );
        mode.register_and_mount(&mode_slot);

        let _ = theme_name;

        Ok(mode)
    }

    fn assemble_mode(
        runtime: AgentSessionRuntime,
        options: InteractiveModeOptions,
        ui: Rc<InteractiveTuiHandle>,
        theme_controller: crate::modes::interactive::theme::InteractiveThemeController,
        view: InteractiveViewParts,
        hide_thinking_block: bool,
        output_pad: usize,
    ) -> Rc<Self> {
        let (ui_sender, ui_receiver) = std::sync::mpsc::channel();
        let shared = Arc::new(UiShared::new());
        let multi_agent_store = options.multi_agent_store.clone();
        let (child_view_watch_sender, child_view_watch_events) = std::sync::mpsc::channel();

        Rc::new(Self {
            runtime,
            auto_trust_on_reload_cwd: RefCell::new(options.auto_trust_on_reload_cwd.clone()),
            options,
            multi_agent_store,
            child_view: RefCell::new(None),
            session_mutation_target_resolver: RefCell::new(None),
            child_view_watch_events: RefCell::new(Some(child_view_watch_events)),
            child_view_watch_sender,
            multi_agent_updates: RefCell::new(None),
            multi_agent_subscription: RefCell::new(None),
            agent_slot_input_listener: Cell::new(None),
            interrupt_input_listener: Cell::new(None),
            ui,
            header_container: view.header_container,
            loaded_resources_container: view.loaded_resources_container,
            chat_container: view.chat_container,
            transcript_tail_container: view.transcript_tail_container,
            pending_messages_container: view.pending_messages_container,
            status_container: view.status_container,
            widget_container_above: view.widget_container_above,
            widget_container_below: view.widget_container_below,
            editor_container: view.editor_container,
            footer_container: view.footer_container,
            root_compositor: view.root_compositor,
            transcript_tail_region: view.transcript_tail_region,
            status_render_region: view.status_render_region,
            editor: view.editor,
            default_editor: view.default_editor,
            editor_handle: view.editor_handle,
            footer: view.footer,
            footer_data_provider: view.footer_data_provider,
            branch_change_subscription: view.branch_change_subscription,
            keybindings: view.keybindings,
            version: crate::config::package_config().version.clone(),
            is_initialized: Cell::new(false),
            actions: RefCell::new(VecDeque::new()),
            editor_submit_callbacks: RefCell::default(),
            pending_user_inputs: RefCell::default(),
            user_input_available: tokio::sync::Notify::new(),
            events: RefCell::new(None),
            ui_requests: RefCell::new(Some(ui_receiver)),
            ui_sender,
            ui_shared: shared,
            ui_id: Cell::new(0),
            unsubscribe: RefCell::new(None),
            shutdown_requested: Cell::new(false),
            is_shutting_down: Arc::new(AtomicBool::new(false)),
            signal_handlers: RefCell::new(Vec::new()),
            interaction: ModeInteractionState::new(hide_thinking_block, output_pad),
            tool_output_expanded: Cell::new(false),
            is_bash_mode: Cell::new(false),
            pending_tools: RefCell::new(IndexMap::new()),
            extension_editor_dialogs: RefCell::new(Vec::new()),
            loading_animation: RefCell::new(None),
            now_millis: RefCell::new(Rc::new(js_now_millis)),
            compaction_queued_messages: RefCell::new(Vec::new()),
            custom_footer: RefCell::new(None),
            default_extension_footer: RefCell::new(None),
            built_in_header: RefCell::new(None),
            custom_header: RefCell::new(None),
            changelog_markdown: RefCell::new(None),
            startup_notices_shown: Cell::new(false),
            http_fetch: RefCell::new(None),
            anthropic_subscription_warning_shown: Cell::new(false),
            terminal_current_directory: RefCell::new(None),
            theme_controller: RefCell::new(theme_controller),
            debug_handler: RefCell::new(None),
            terminal_input_listeners: RefCell::new(Vec::new()),
            autocomplete_provider: RefCell::new(None),
            autocomplete_provider_wrappers: RefCell::new(Vec::new()),
            editor_component_factory: RefCell::new(None),
            fd_path: RefCell::new(None),
            clipboard_temp_files: RefCell::new(crate::utils::clipboard_temp_files::ClipboardTempFileTracker::new()),
            pending_clipboard_temp_file_cleanups: RefCell::new(IndexMap::new()),
            next_clipboard_temp_file_cleanup_id: Cell::new(1),
            pending_compaction_summary_edit_id: RefCell::new(None),
            live_compaction_display: RefCell::new(None),
            active_session_selector: RefCell::new(None),
            active_bash_components: RefCell::new(Vec::new()),
            pending_bash_components: RefCell::new(Vec::new()),
            active_daxnuts_animations: RefCell::new(Vec::new()),
            active_armin_animations: RefCell::new(Vec::new()),
            provisional_user_messages: RefCell::new(Vec::new()),
            auth_ui: RefCell::new(None),
        })
    }

    fn create_theme_controller(
        session: &AgentSession,
        ui: &Rc<InteractiveTuiHandle>,
        settings_handle: &crate::core::settings_manager::SharedSettingsManager,
        mode_slot: &Rc<RefCell<Option<std::rc::Weak<InteractiveMode>>>>,
    ) -> Result<crate::modes::interactive::theme::InteractiveThemeController, CallbackError> {
        let loader_themes = session.resource_loader().get_themes();
        let registered: Vec<Arc<Theme>> = loader_themes.themes.into_iter().map(Arc::new).collect();
        if !registered.is_empty() {
            let _ = crate::modes::interactive::theme::set_registered_themes(registered);
        }
        let error_slot = Rc::clone(mode_slot);
        crate::modes::interactive::theme::InteractiveThemeController::new(
            Rc::new(InteractiveThemeUi(Rc::clone(ui))),
            Arc::clone(settings_handle),
            Rc::new(move |message: &JsString| {
                if let Some(mode) = error_slot.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    mode.show_error(message);
                }
            }),
            Rc::new({
                let ui = Rc::clone(ui);
                move || ui.request_render()
            }),
        )
        .map_err(CallbackError::from)
    }

    fn register_and_mount(self: &Rc<Self>, mode_slot: &Rc<RefCell<Option<std::rc::Weak<InteractiveMode>>>>) {
        *mode_slot.borrow_mut() = Some(Rc::downgrade(self));

        let id = register_mode(self);
        self.ui_id.set(id);
        self.install_runtime_hooks();

        self.editor_container
            .borrow_mut()
            .add_child(Rc::clone(&self.editor_handle.borrow()));
        self.footer_container
            .borrow_mut()
            .add_child(component(FooterHandle(Rc::clone(&self.footer))));
    }

    fn ui_context(&self) -> Arc<dyn ExtensionUiContext> {
        Arc::new(InteractiveUiContext {
            id: self.ui_id.get(),
            sender: self.ui_sender.clone(),
            shared: Arc::clone(&self.ui_shared),
        })
    }

    fn create_project_trust_context(&self, cwd: &JsString) -> crate::core::extensions::types::ProjectTrustContext {
        crate::core::extensions::types::ProjectTrustContext {
            cwd: cwd.clone(),
            mode: crate::core::extensions::types::ExtensionMode::Tui,
            has_ui: true,
            ui: self.ui_context(),
        }
    }

    fn project_trust_context_factory(&self) -> crate::core::agent_session_runtime::ProjectTrustContextFactory {
        let ui = self.ui_context();
        Arc::new(move |cwd| {
            Ok(crate::core::extensions::types::ProjectTrustContext {
                cwd: cwd.clone(),
                mode: crate::core::extensions::types::ExtensionMode::Tui,
                has_ui: true,
                ui: ui.clone(),
            })
        })
    }

    fn session(&self) -> AgentSession {
        self.runtime.session()
    }

    fn install_runtime_hooks(self: &Rc<Self>) {
        let id = self.ui_id.get();
        let owner_thread = std::thread::current().id();
        let sender = self.ui_sender.clone();
        self.runtime
            .set_host_transition_executor(Some(Arc::new(move |transition| {
                sender
                    .send(UiRequest::LifecycleTransition(transition))
                    .map_err(|_| CallbackError::new("Agent session runtime is not available"))?;
                // Drain older worker submissions before scheduling this owner's submission.
                if std::thread::current().id() == owner_thread {
                    with_mode(id, |mode| mode.spawn_pending_ui_requests())
                        .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))??;
                }
                Ok(())
            })));
        self.runtime.set_before_session_invalidate(Some(Arc::new(move || {
            with_mode(id, |mode| mode.reset_extension_ui())
                .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))?
        })));
        self.runtime.set_before_process_restart(Some(Arc::new(move || {
            let result = with_mode(id, |mode| {
                mode.theme_controller.borrow_mut().disable_auto_sync();
                mode.ui.terminal().borrow_mut().drain_input(1000, 50);
                mode.stop()
            })
            .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))
            .and_then(|result| result);
            Box::pin(async move { result })
        })));
        self.runtime.set_rebind_session(Some(Arc::new(move |_| {
            let (respond, receiver) = tokio::sync::oneshot::channel();
            with_mode(id, |mode| {
                tokio::task::spawn_local(async move {
                    let result = mode.rebind_current_session(true).await;
                    if result.is_ok() {
                        for diagnostic in mode.runtime.take_unreported_diagnostics() {
                            match diagnostic.diagnostic_type.as_str() {
                                "error" => mode.show_error(diagnostic.message),
                                "warning" => mode.show_warning(diagnostic.message),
                                _ => mode.show_status(diagnostic.message),
                            }
                        }
                    }
                    let _ = respond.send(result);
                });
            })
            .expect("runtime rebind requires its live UI owner");
            Box::pin(async move {
                receiver
                    .await
                    .map_err(|_| CallbackError::new("Agent session runtime is not available"))?
            })
        })));
    }

    fn spawn_pending_ui_requests(self: &Rc<Self>) -> Result<(), CallbackError> {
        loop {
            let request = self
                .ui_requests
                .borrow_mut()
                .as_mut()
                .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))?
                .try_recv();
            let request = match request {
                Ok(request) => request,
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(CallbackError::new("Agent session runtime is not available"));
                }
            };
            match request {
                UiRequest::LifecycleTransition(transition) | UiRequest::RendererCompletion(transition) => {
                    tokio::task::spawn_local(transition);
                }
                request => {
                    let mode = Rc::clone(self);
                    tokio::task::spawn_local(async move {
                        mode.handle_ui_request(request).await;
                    });
                }
            }
        }
    }

    /// The editor currently mounted in the editor container.
    fn editor(&self) -> Rc<RefCell<dyn EditorComponent>> {
        Rc::clone(&self.editor.borrow())
    }

    fn settings<R>(&self, f: impl FnOnce(&crate::core::settings_manager::SettingsManager) -> R) -> R {
        f(&self.session().settings_manager())
    }

    fn cwd(&self) -> JsString {
        self.session().cwd().to_owned()
    }

    fn markdown_theme(&self) -> Rc<dyn pi_tui::components::markdown::MarkdownTheme> {
        let indent = self.settings(|settings| settings.get_code_block_indent());
        Rc::new(SettingsMarkdownTheme {
            inner: Rc::from(crate::modes::interactive::theme::get_markdown_theme()),
            code_block_indent: indent,
        })
    }

    /// Frozen `setHiddenThinkingLabel`: relabels every displayed assistant message and the streaming one.
    fn apply_hidden_thinking_label(&self, label: Option<JsString>) {
        let label = label.unwrap_or_else(|| "Thinking...".into());
        *self.interaction.hidden_thinking_label.borrow_mut() = label.clone();
        let children = self.chat_container.borrow().children().to_vec();
        let streaming = self.interaction.streaming_component.borrow().clone();
        for child in children.iter().chain(streaming.iter()) {
            if let Some(component) = child
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component.set_hidden_thinking_label(label.clone());
            }
        }
        self.ui.request_render();
    }

    fn update_output_padding(&self, padding: u8) {
        let output_pad = padding as usize;
        self.settings_mut(|settings| settings.set_output_pad(padding));
        self.interaction.output_pad.set(output_pad);
        if let Some(streaming) = self.interaction.streaming_component.borrow().as_ref()
            && let Some(component) = streaming
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
        {
            component.set_output_pad(output_pad);
        }
        self.rebuild_chat_from_messages();
    }

    fn output_pad(&self) -> usize {
        self.interaction.output_pad.get()
    }

    fn rebuild_root_compositor(&self) {
        self.transcript_tail_region.borrow_mut().take();
        self.status_render_region.borrow_mut().take();
        let transcript_tail_ref = component(SharedContainer(Rc::clone(&self.transcript_tail_container)));
        let status_ref = component(SharedContainer(Rc::clone(&self.status_container)));
        let tail_region = self.ui.create_flow_render_region(Rc::clone(&transcript_tail_ref));
        let status_region = self.ui.create_render_region(Rc::clone(&status_ref));
        let tail_region = tail_region.map(Rc::new);
        let status_region = status_region.map(Rc::new);
        *self.transcript_tail_region.borrow_mut() = tail_region.clone();
        *self.status_render_region.borrow_mut() = status_region.clone();

        let on_transcript_tail_layout: Rc<dyn Fn(pi_tui::tui::FlowRenderRegionLayout)> = match tail_region {
            Some(region) => Rc::new(move |layout| region.place(layout)),
            None => Rc::new(|_| {}),
        };
        let on_status_layout: Rc<dyn Fn(pi_tui::tui::RenderRegionRect)> = match status_region {
            Some(region) => Rc::new(move |rect| region.place(rect)),
            None => Rc::new(|_| {}),
        };
        let widget_above_ref = component(SharedContainer(Rc::clone(&self.widget_container_above)));
        // Frozen `widgetAboveRenderRegion.place`: widgets above the editor get a component render region.
        let on_widget_above_layout = self
            .ui
            .create_render_region(Rc::clone(&widget_above_ref))
            .map(|region| Rc::new(move |rect| region.place(rect)) as Rc<dyn Fn(pi_tui::tui::RenderRegionRect)>);
        let height_ui = Rc::clone(&self.ui);
        let mode_id = self.ui_id.get();
        let root = create_interactive_root_compositor(InteractiveRootCompositorOptions {
            get_height: Rc::new(move || height_ui.terminal().borrow().rows()),
            header: component(SharedContainer(Rc::clone(&self.header_container))),
            loaded_resources: component(SharedContainer(Rc::clone(&self.loaded_resources_container))),
            chat: component(
                crate::modes::interactive::components::render_region_container::SharedRenderRegionContainer(Rc::clone(
                    &self.chat_container,
                )),
            ),
            transcript_tail: transcript_tail_ref,
            pending_messages: component(SharedContainer(Rc::clone(&self.pending_messages_container))),
            on_transcript_tail_layout,
            status: status_ref,
            widget_above: widget_above_ref,
            editor: component(SharedContainer(Rc::clone(&self.editor_container))),
            widget_below: component(SharedContainer(Rc::clone(&self.widget_container_below))),
            footer: component(SharedContainer(Rc::clone(&self.footer_container))),
            on_status_layout,
            on_chat_layout: {
                let chat = Rc::clone(&self.chat_container);
                Rc::new(move |rect| chat.borrow_mut().place(rect))
            },
            on_widget_above_layout,
            on_editor_layout: Rc::new(move |rect| {
                with_mode(mode_id, |mode| mode.handle_editor_layout(rect));
            }),
        });
        *self.root_compositor.borrow_mut() = Some(component(root));
    }

    /// `handleEditorLayout`: positions the currently installed editor, not the one present at mount.
    fn handle_editor_layout(&self, rect: pi_tui::tui::RenderRegionRect) {
        let editor = self.editor();
        let mounted = self
            .editor_container
            .borrow()
            .children()
            .iter()
            .any(|child| Rc::ptr_eq(child, &self.editor_handle.borrow()));
        if !mounted {
            crate::modes::interactive::working_editor::clear_working_editor_position(&mut *editor.borrow_mut());
            return;
        }
        crate::modes::interactive::working_editor::position_working_editor(
            &mut *editor.borrow_mut(),
            rect.row,
            rect.col,
        );
    }

    fn mount_interactive_tui(&self) {
        self.rebuild_root_compositor();
        if let Some(root) = self.root_compositor.borrow().clone() {
            self.ui.add_child(root);
        }
    }

    fn update_terminal_current_directory(&self) {
        let cwd = self.cwd();
        if self.terminal_current_directory.borrow().as_ref() == Some(&cwd) {
            return;
        }
        *self.terminal_current_directory.borrow_mut() = Some(cwd.clone());
        let sequence = crate::utils::terminal_current_directory::format_terminal_current_directory_sequence(&cwd)
            .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()));
        let terminal = self.ui.terminal();
        terminal.borrow_mut().write(&JsString::from(&sequence));
    }

    fn update_terminal_title(&self) {
        let cwd = self.cwd();
        let basename = node_basename(&cwd);
        let title = match self.session().session_name() {
            Some(name) => js_format!(
                "{} - {} - {}",
                crate::config::package_config().app_title,
                name,
                basename
            ),
            None => js_format!("{} - {}", crate::config::package_config().app_title, basename),
        };
        self.ui.terminal().borrow_mut().set_title(&title);
    }

    /// `getStartupExpansionState`.
    fn startup_expansion_state(&self) -> bool {
        self.options.verbose || self.tool_output_expanded.get()
    }

    fn show_status(&self, message: impl Into<JsString>) {
        let message = message.into();
        let last = self.chat_container.borrow().children().last().cloned();
        let second_last = {
            let container = self.chat_container.borrow();
            let children = container.children();
            children.get(children.len().saturating_sub(2)).cloned()
        };
        let last_status_text = self.interaction.last_status_text.borrow().clone();
        let last_status_spacer = self.interaction.last_status_spacer.borrow().clone();
        if let (Some(last), Some(second_last), Some(last_text), Some(last_spacer)) =
            (last, second_last, last_status_text, last_status_spacer)
            && Rc::ptr_eq(&last, &last_text)
            && Rc::ptr_eq(&second_last, &last_spacer)
        {
            if let Some(text) = last
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Text>())
            {
                text.set_text(with_theme(|theme| theme.fg(ThemeColor::Dim, &message)));
            }
            self.ui.request_render();
            return;
        }

        let spacer = component(Spacer::new(1));
        let text = component(Text::new(with_theme(|theme| theme.fg(ThemeColor::Dim, &message)), 1, 0));
        {
            let mut chat = self.chat_container.borrow_mut();
            chat.add_child(Rc::clone(&spacer));
            chat.add_child(Rc::clone(&text));
        }
        *self.interaction.last_status_spacer.borrow_mut() = Some(spacer);
        *self.interaction.last_status_text.borrow_mut() = Some(text);
        self.ui.request_render();
    }

    fn show_config_file_errors(&self) {
        if let Some(error) = self.session().model_registry().get_error() {
            self.show_error(&js_format!("models.json error: {}", error));
        }
        if let Some(error) = self.keybindings.get_error() {
            self.show_error(&js_format!(
                "keybindings.json error: {}; using default keybindings",
                error
            ));
        }
    }

    fn show_extension_error(&self, extension_path: &JsString, error: &JsString, stack: Option<&str>) {
        let message = js_format!("Extension \"{}\" error: {}", extension_path, error);
        self.chat_container.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Error, &message)),
            1,
            0,
        )));
        if let Some(stack) = stack {
            let stack_lines: Vec<JsString> = stack
                .split('\n')
                .skip(1)
                .map(|line| {
                    let trimmed = pi_js_compat::string::js_trim(line);
                    with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("  {}", trimmed)))
                })
                .collect();
            let stack_text = JsString::join(stack_lines, "\n");
            if !stack_text.is_empty() {
                self.chat_container
                    .borrow_mut()
                    .add_child(component(Text::new(stack_text, 1, 0)));
            }
        }
        self.ui.request_render();
    }

    fn show_error(&self, message: impl Into<JsString>) {
        let message = message.into();
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let text = component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Error, &js_format!("Error: {}", message))),
            self.output_pad(),
            0,
        ));
        self.chat_container.borrow_mut().add_child(text);
        self.ui.request_render();
    }

    fn show_warning(&self, message: impl Into<JsString>) {
        let message = message.into();
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let text = component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Warning, &js_format!("Warning: {}", message))),
            1,
            0,
        ));
        self.chat_container.borrow_mut().add_child(text);
        self.ui.request_render();
    }

    /// Frozen `themeController.setThemeInstance`: an in-memory theme also stops terminal auto-sync.
    fn set_theme_instance(&self, theme: Arc<Theme>) -> ThemeSetResult {
        let result = self.theme_controller.borrow_mut().set_theme_instance(theme);
        self.update_editor_border_color();
        ThemeSetResult {
            success: result.success,
            error: result.error,
        }
    }

    fn set_theme_name(&self, name: &JsString) -> ThemeSetResult {
        let result = self.theme_controller.borrow_mut().set_theme_name(name, false);
        if result.success {
            self.settings_mut(|settings| {
                if settings.get_theme() != Some(name) {
                    settings.set_theme(name);
                }
            });
            self.update_editor_border_color();
        }
        ThemeSetResult {
            success: result.success,
            error: result.error,
        }
    }

    fn settings_mut<R>(&self, f: impl FnOnce(&mut crate::core::settings_manager::SettingsManager) -> R) -> R {
        f(&mut self.session().settings_manager())
    }
}

/// `customFooter?.dispose?.()`: extension components expose an optional
/// `dispose`; the adapter forwards it to `ExtensionUiComponent::dispose`.
fn dispose_extension_component(component_ref: &ComponentRef) {
    let Ok(mut component) = component_ref.try_borrow_mut() else {
        return;
    };
    if let Some(any) = component.as_any_mut()
        && let Some(adapter) = any.downcast_mut::<ExtensionComponentAdapter>()
    {
        adapter.inner.dispose();
    }
}

/// Component adapter for the shared footer component.
pub struct FooterHandle(pub Rc<RefCell<FooterComponent>>);

impl Component for FooterHandle {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.0.borrow_mut().invalidate();
    }
}

async fn spawn_external_editor(command: &JsString, path: &JsString) -> Result<bool, CallbackError> {
    let mut parts = command.split(' ');
    let executable = parts.next().unwrap_or_default();
    let mut arguments = parts.collect::<Vec<_>>();
    arguments.push(path.clone());
    pi_js_compat::node_child_process::validate_spawn_arguments(&executable, &arguments)
        .map_err(|error| CallbackError::from(*error))?;
    let child = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(encode_node_utf8(
        &executable,
    )))
    .args(arguments.iter().map(encode_node_utf8))
    .stdin(std::process::Stdio::inherit())
    .stdout(std::process::Stdio::inherit())
    .stderr(std::process::Stdio::inherit())
    .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) if pi_js_compat::node_child_process::spawn_error_is_async(&error) => {
            let message = pi_js_compat::node_fs::node_spawn_error_record(&error, &executable).message;
            return Err(CallbackError::new(js_format!(
                "External editor failed: could not start {}: {}",
                executable,
                message
            )));
        }
        Err(error) => {
            return Err(CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(
                pi_js_compat::node_fs::node_spawn_error_record(&error, &executable),
            )));
        }
    };
    Ok(child.wait().await?.success())
}

fn get_builtin_command_conflict_diagnostics(
    commands: Vec<crate::core::extensions::ResolvedCommand>,
) -> Vec<ResourceDiagnostic> {
    let names: std::collections::HashSet<JsString> = crate::core::slash_commands::builtin_slash_commands()
        .iter()
        .map(|command| command.name.into())
        .collect();
    commands
        .into_iter()
        .filter(|command| names.contains(&command.name))
        .map(|command| {
            let message = if command.invocation_name == command.name {
                js_format!(
                    "Extension command '/{}' conflicts with built-in interactive command. Skipping in autocomplete.",
                    command.name
                )
            } else {
                js_format!(
                    "Extension command '/{}' conflicts with built-in interactive command. Available as '/{}'.",
                    command.name,
                    command.invocation_name
                )
            };
            ResourceDiagnostic {
                diagnostic_type: ResourceDiagnosticType::Warning,
                message,
                path: Some(command.source_info.path),
                collision: None,
            }
        })
        .collect()
}

fn read_hotkey_section(title: &str, rows: &[(&[&str], &str)]) -> JsString {
    use crate::modes::interactive::components::keybinding_hints::key_display_text;
    let mut text = js_format!("**{}**\n| Key | Action |\n|-----|--------|\n", title);
    for (actions, description) in rows {
        let keys = JsString::join(
            actions
                .iter()
                .map(|action| js_format!("`{}`", key_display_text(*action))),
            " / ",
        );
        text.push_str(js_format!("| {} | {} |\n", keys, description));
    }
    text
}

fn read_navigation_hotkeys() -> JsString {
    read_hotkey_section(
        "Navigation",
        &[
            (
                &[
                    "tui.editor.cursorUp",
                    "tui.editor.cursorDown",
                    "tui.editor.cursorLeft",
                    "tui.editor.cursorRight",
                ],
                "Move cursor / browse history",
            ),
            (
                &["tui.editor.cursorWordLeft", "tui.editor.cursorWordRight"],
                "Move by word",
            ),
            (&["tui.editor.cursorLineStart"], "Start of line"),
            (&["tui.editor.cursorLineEnd"], "End of line"),
            (&["tui.editor.jumpForward"], "Jump forward to character"),
            (&["tui.editor.jumpBackward"], "Jump backward to character"),
            (&["tui.editor.pageUp", "tui.editor.pageDown"], "Scroll by page"),
        ],
    )
}

fn read_editing_hotkeys() -> JsString {
    let newline = if cfg!(target_os = "windows") {
        "New line (Ctrl+Enter on Windows Terminal)"
    } else {
        "New line"
    };
    read_hotkey_section(
        "Editing",
        &[
            (&["tui.input.submit"], "Send message"),
            (&["tui.input.newLine"], newline),
            (&["tui.editor.deleteWordBackward"], "Delete word backwards"),
            (&["tui.editor.deleteWordForward"], "Delete word forwards"),
            (&["tui.editor.deleteToLineStart"], "Delete to start of line"),
            (&["tui.editor.deleteToLineEnd"], "Delete to end of line"),
            (&["tui.editor.yank"], "Paste the most-recently-deleted text"),
            (&["tui.editor.yankPop"], "Cycle through the deleted text after pasting"),
            (&["tui.editor.undo"], "Undo"),
        ],
    )
}

fn read_other_hotkeys() -> JsString {
    let mut text = read_hotkey_section(
        "Other",
        &[
            (&["tui.input.tab"], "Path completion / accept autocomplete"),
            (&["app.interrupt"], "Cancel autocomplete / abort streaming"),
            (&["app.clear"], "Clear editor (first) / exit (second)"),
            (&["app.exit"], "Exit (when editor is empty)"),
            (&["app.suspend"], "Suspend to background"),
            (&["app.thinking.cycle"], "Cycle thinking level"),
            (&["app.model.cycleForward", "app.model.cycleBackward"], "Cycle models"),
            (&["app.model.select"], "Open model selector"),
            (&["app.tools.expand"], "Toggle tool output expansion"),
            (&["app.tool.background"], "Detach running tool to background"),
            (&["app.thinking.toggle"], "Toggle thinking block visibility"),
            (&["app.editor.external"], "Edit message in external editor"),
            (&["app.message.followUp"], "Queue follow-up message"),
            (&["app.message.dequeue"], "Restore queued messages"),
            (&["app.clipboard.pasteImage"], "Paste image from clipboard"),
            (&["app.agent.select"], "Open agent switcher"),
        ],
    );
    text.push_str(
        "| `/` | Slash commands |\n| `!` | Run bash command |\n| `!!` | Run bash command (excluded from context) |\n",
    );
    text
}

/// `MarkdownTheme` wrapper applying the configured code-block indent.
struct SettingsMarkdownTheme {
    inner: Rc<dyn pi_tui::components::markdown::MarkdownTheme>,
    code_block_indent: JsString,
}

impl pi_tui::components::markdown::MarkdownTheme for SettingsMarkdownTheme {
    fn heading(&self, text: &JsString) -> JsString {
        self.inner.heading(text)
    }
    fn link(&self, text: &JsString) -> JsString {
        self.inner.link(text)
    }
    fn link_url(&self, text: &JsString) -> JsString {
        self.inner.link_url(text)
    }
    fn code(&self, text: &JsString) -> JsString {
        self.inner.code(text)
    }
    fn code_block(&self, text: &JsString) -> JsString {
        self.inner.code_block(text)
    }
    fn code_block_border(&self, text: &JsString) -> JsString {
        self.inner.code_block_border(text)
    }
    fn quote(&self, text: &JsString) -> JsString {
        self.inner.quote(text)
    }
    fn quote_border(&self, text: &JsString) -> JsString {
        self.inner.quote_border(text)
    }
    fn hr(&self, text: &JsString) -> JsString {
        self.inner.hr(text)
    }
    fn list_bullet(&self, text: &JsString) -> JsString {
        self.inner.list_bullet(text)
    }
    fn bold(&self, text: &JsString) -> JsString {
        self.inner.bold(text)
    }
    fn italic(&self, text: &JsString) -> JsString {
        self.inner.italic(text)
    }
    fn strikethrough(&self, text: &JsString) -> JsString {
        self.inner.strikethrough(text)
    }
    fn underline(&self, text: &JsString) -> JsString {
        self.inner.underline(text)
    }
    fn highlight_code(&self, code: &JsString, lang: Option<&JsString>) -> Option<Vec<JsString>> {
        self.inner.highlight_code(code, lang)
    }
    fn code_block_indent(&self) -> JsString {
        self.code_block_indent.clone()
    }
}

#[cfg(unix)]
fn spawn_signal_handlers(mode: &Rc<InteractiveMode>) -> Vec<tokio::task::JoinHandle<()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let terminate = {
        let mode = Rc::clone(mode);
        tokio::task::spawn_local(async move {
            let Ok(mut signals) = signal(SignalKind::terminate()) else {
                return;
            };
            if signals.recv().await.is_some() {
                kill_tracked_detached_children();
                tokio::task::spawn_local(async move {
                    mode.shutdown_from_signal().await;
                });
            }
        })
    };
    let hangup = {
        let mode = Rc::clone(mode);
        tokio::task::spawn_local(async move {
            let Ok(mut signals) = signal(SignalKind::hangup()) else {
                return;
            };
            while signals.recv().await.is_some() {
                kill_tracked_detached_children();
                let mode = Rc::clone(&mode);
                tokio::task::spawn_local(async move {
                    mode.restart_from_signal().await;
                });
            }
        })
    };
    vec![terminate, hangup]
}

#[cfg(not(unix))]
fn spawn_signal_handlers(_mode: &Rc<InteractiveMode>) -> Vec<tokio::task::JoinHandle<()>> {
    Vec::new()
}

fn json_string(object: &JsObject, key: &JsString) -> JsString {
    object
        .get(key)
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default()
}

/// Result of [`changelog_display_for`]: the markdown to show, and whether the
/// seen version must be recorded (fresh install or new entries).
struct ChangelogDisplay {
    markdown: Option<JsString>,
    update_version: bool,
}

fn changelog_display_for(last_version: Option<&JsString>, changelog_path: &std::path::Path) -> ChangelogDisplay {
    let entries = crate::utils::changelog::parse_changelog(&changelog_path.display().to_string());
    let Some(last_version) = last_version.filter(|version| !version.is_empty()) else {
        return ChangelogDisplay {
            markdown: None,
            update_version: true,
        };
    };
    let Some(new_entries) = crate::utils::changelog::get_new_entries(&entries, last_version) else {
        return ChangelogDisplay {
            markdown: None,
            update_version: true,
        };
    };
    if new_entries.is_empty() {
        return ChangelogDisplay {
            markdown: None,
            update_version: false,
        };
    }
    let markdown = new_entries
        .iter()
        .map(|entry| {
            let entry_version = format!("{}.{}.{}", entry.major, entry.minor, entry.patch);
            crate::utils::changelog::normalize_changelog_links_for_entry(&entry.content, &entry_version)
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    ChangelogDisplay {
        markdown: Some((markdown).into()),
        update_version: true,
    }
}

fn expand_component(child: &ComponentRef, expanded: bool) {
    let mut child = child.borrow_mut();
    let Some(view) = child.as_any_mut() else { return };
    macro_rules! expand {
        ($component:ty) => {
            if let Some(component) = view.downcast_mut::<$component>() {
                component.set_expanded(expanded);
                return;
            }
        };
    }
    expand!(ExpandableText);
    expand!(ToolExecutionComponent);
    expand!(BashExecutionComponent);
    expand!(SkillInvocationMessageComponent);
    expand!(CompactionSummaryMessageComponent);
    expand!(BranchSummaryMessageComponent);
    expand!(CustomMessageComponent);
    expand!(CustomEntryComponent);
    expand!(crate::modes::interactive::components::coordination_message::CoordinationMessageComponent);
}

/// Only an explicit `false` lets the editor continue dispatching the key.
trait EditorActionOutcome {
    fn handled(self) -> bool;
}

impl EditorActionOutcome for bool {
    fn handled(self) -> bool {
        self
    }
}

impl EditorActionOutcome for () {
    fn handled(self) -> bool {
        true
    }
}

impl InteractiveMode {
    fn is_extension_command(&self, text: &JsString) -> bool {
        let Some(command) = text.strip_prefix('/') else {
            return false;
        };
        // `/^\/(\S*)/`: the name ends at the first whitespace, so `/ name` has an empty name.
        let name = command
            .units()
            .split(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
            .next()
            .map(|part| JsString::from_utf16(part.to_vec()))
            .unwrap_or_default();
        self.session().extension_runner().get_command(name).is_some()
    }

    async fn handle_slash_command(&self, name: &JsString, args: &JsString) -> Result<bool, CallbackError> {
        let accepts_arguments = ["model", "export", "import", "cd", "name", "compact", "login"]
            .iter()
            .any(|command| name == *command);
        if !args.is_empty() && !accepts_arguments {
            return Ok(false);
        }
        // Frozen clears the editor before awaiting these long-running commands, so a draft typed meanwhile
        // survives; the remaining built-ins clear after they finish.
        let clears_before = ["scoped-models", "model", "clone", "new", "compact", "reload"]
            .iter()
            .any(|command| name == *command)
            || (name == "login" && !args.is_empty());
        if clears_before {
            self.clear_editor()?;
        }
        match name {
            value if value == "hotkeys" => self.handle_hotkeys_command(),
            value if value == "settings" => {
                self.show_settings_selector();
            }
            value if value == "scoped-models" => {
                self.show_models_selector().await?;
            }
            value if value == "model" => {
                let search = (!args.is_empty()).then(|| args.to_owned());
                self.handle_model_command(search).await?;
            }
            value if value == "export" => {
                self.handle_export_command(js_format!("/export {}", args)).await;
            }
            value if value == "import" => {
                self.handle_import_command(js_format!("/import {}", args)).await?;
            }
            value if value == "share" => {
                self.handle_share_command().await;
            }
            value if value == "copy" => {
                self.handle_copy_command().await;
            }
            value if value == "cd" => {
                self.handle_cd_command(js_format!("/cd {}", args)).await;
            }
            value if value == "name" => self.handle_name_command(args)?,
            value if value == "unname" => self.handle_unname_command()?,
            value if value == "session" => self.handle_session_command(),
            value if value == "tools" => self.handle_tools_command(),
            value if value == "extensions" => self.handle_extensions_command(),
            value if value == "changelog" => self.handle_changelog_command()?,
            value if value == "fork" => self.show_user_message_selector(),
            value if value == "clone" => self.handle_clone_command().await?,
            value if value == "tree" => self.show_tree_selector(None, None),
            value if value == "trust" => self.show_trust_selector(),
            value if value == "login" => {
                if args.is_empty() {
                    self.show_oauth_selector(false).await;
                } else {
                    self.handle_login_command(args).await;
                }
            }
            value if value == "logout" => self.show_oauth_selector(true).await,
            value if value == "new" => self.handle_clear_command().await,
            value if value == "continue" => {
                if self.session().is_streaming() {
                    self.cancel_streaming_and_submit_queued_messages().await?;
                    return Ok(true);
                } else {
                    self.clear_editor()?;
                    if let Err(error) = self.session().continue_run().await {
                        self.show_error(error.message());
                    }
                }
            }
            value if value == "compact" => {
                let instructions = (!args.is_empty()).then(|| JsString::from(args));
                self.handle_compact_command(instructions).await;
            }
            value if value == "reload" => self.handle_reload_command().await,
            value if value == "resume" => self.show_session_selector(),
            value if value == "agents" => self.show_agent_switcher(),
            value if value == "quit" => self.shutdown_requested.set(true),
            value if value == "arminsayshi" => self.handle_armin_says_hi(),
            value if value == "dementedelves" => self.handle_demented_delves(),
            // Extension commands and templates reach `session.prompt` like ordinary text.
            _ => return Ok(false),
        }
        if !clears_before {
            self.clear_editor()?;
        }
        Ok(true)
    }

    fn to_settings_queue_mode(mode: QueueMode) -> SteeringMode {
        match mode {
            QueueMode::All => SteeringMode::All,
            QueueMode::OneAtATime => SteeringMode::OneAtATime,
        }
    }

    fn to_harness_queue_mode(mode: SteeringMode) -> QueueMode {
        match mode {
            SteeringMode::All => QueueMode::All,
            SteeringMode::OneAtATime => QueueMode::OneAtATime,
        }
    }

    fn rebuild_chat_from_messages(&self) {
        self.chat_container.borrow_mut().clear();
        let entries = self.session().session_manager().build_context_entries();
        self.render_session_entries(&entries);
    }

    async fn handle_clear_command(&self) {
        self.stop_working_loader();
        self.status_container.borrow_mut().clear();
        let runtime = self.runtime.clone();
        match runtime
            .new_session(crate::core::agent_session_runtime::NewSessionOptions {
                parent_session: None,
                setup: None,
                with_session: None,
            })
            .await
        {
            Ok(result) if !result.cancelled => {
                // The runtime rebind already rendered the new session, its resources and diagnostics.
                let mut chat = self.chat_container.borrow_mut();
                chat.add_child(component(Spacer::new(1)));
                chat.add_child(component(Text::new(
                    with_theme(|theme| theme.fg(ThemeColor::Accent, "\u{2713} New session started")),
                    1,
                    1,
                )));
                drop(chat);
                self.ui.request_render();
            }
            Ok(_) => {}
            Err(error) => self.handle_fatal_runtime_error(&JsString::from("Failed to create session"), error),
        }
    }

    async fn show_extension_confirm(&self, title: &JsString, message: &JsString) -> bool {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        let _ = self.ui_sender.send(UiRequest::Confirm {
            title: title.to_owned(),
            message: message.to_owned(),
            timeout: None,
            signal: None,
            respond,
        });
        receiver.await.unwrap_or(false)
    }

    fn set_extension_status(&self, key: &JsString, text: Option<ExtensionStatus>) {
        self.footer_data_provider.set_extension_status(key, text);
        self.footer.borrow_mut().invalidate();
        self.ui.request_render();
    }
}

/// `formatCompactionStartLabel`.
pub fn format_compaction_start_label(reason: &JsString, cancel_hint: &JsString) -> JsString {
    let prefix = if reason == "manual" {
        "Compacting context"
    } else if reason == "idle" {
        "Compacting idle context before its prompt cache expires"
    } else {
        "Auto-compacting"
    };
    let overflow_prefix = if reason == "overflow" {
        "Context overflow detected, "
    } else {
        ""
    };
    js_format!("{}{}... {}", overflow_prefix, prefix, cancel_hint)
}

/// `formatCompactionFailureMessage`.
pub fn format_compaction_failure_message(
    error_message: impl Into<JsString>,
    reason: &JsString,
    source_hint: Option<&crate::core::compaction::CompactionSourceInfo>,
) -> JsString {
    let error_message = error_message.into();
    let error_message = &error_message;
    let original_error = format_compaction_original_error(error_message, reason);
    let mut lines = vec![format_compaction_failure_summary(error_message, reason)];
    if let Some(source) = source_hint {
        lines.push(js_format!("Model: {}/{}.", source.provider, source.model));
    }
    if is_compaction_timeout(error_message) {
        lines.push("The compaction request did not finish before the timeout.".into());
    }
    lines.push(format_compaction_save_impact(reason));
    lines.push(JsString::from("Original error: ") + format_compaction_sentence(&original_error));
    JsString::join(lines, "\n")
}

fn is_compaction_timeout(error_message: &JsString) -> bool {
    error_message.to_lowercase().contains("timed out")
}

fn format_compaction_save_impact(reason: &JsString) -> JsString {
    if reason == "manual" || reason == "idle" {
        "No compaction was saved; context remains unchanged.".into()
    } else {
        "No compaction was saved; the previous context is still too large.".into()
    }
}

fn format_compaction_sentence(text: &JsString) -> JsString {
    if text.ends_with(".") || text.ends_with("!") || text.ends_with("?") {
        text.into()
    } else {
        text.clone() + "."
    }
}

fn format_compaction_failure_summary(error_message: &JsString, reason: &JsString) -> JsString {
    if is_compaction_timeout(error_message) {
        return if reason == "overflow" {
            "Context overflow recovery failed after compaction timeout."
        } else {
            "Compaction failed after timeout."
        }
        .into();
    }
    if reason == "overflow" {
        "Context overflow recovery failed during compaction."
    } else {
        "Compaction failed."
    }
    .into()
}

fn format_compaction_original_error(error_message: &JsString, reason: &JsString) -> JsString {
    let prefixes: &[&JsString] = if reason == "overflow" {
        &[&JsString::from("Context overflow recovery failed: ")]
    } else {
        &[
            &JsString::from("Compaction failed: "),
            &JsString::from("Auto-compaction failed: "),
        ]
    };
    for prefix in prefixes {
        if let Some(rest) = error_message.strip_prefix(*prefix) {
            return rest;
        }
    }
    error_message.into()
}

/// `formatCompactionSourceLogMessage`.
fn format_compaction_source_log_message(source: Option<&crate::core::compaction::CompactionSourceInfo>) -> JsString {
    let Some(source) = source else {
        return JsString::from("Compaction completed");
    };
    js_format!("Compaction completed ({}/{})", source.provider, source.model)
}

/// `checkTmuxKeyboardSetup`; returns the warning to show, if any.
pub async fn check_tmux_keyboard_setup() -> Option<JsString> {
    let tmux_env = std::env::var_os("TMUX");
    check_tmux_keyboard_setup_with(tmux_env.as_deref(), &"tmux".into()).await
}

/// Runs the tmux keyboard check against an explicit environment and program.
pub async fn check_tmux_keyboard_setup_with(
    tmux_env: Option<&std::ffi::OsStr>,
    program: &JsString,
) -> Option<JsString> {
    // Frozen `if (!process.env.TMUX)`: an empty value is falsy too.
    if tmux_env.is_none_or(std::ffi::OsStr::is_empty) {
        return None;
    }
    let keys_option = JsString::from("extended-keys");
    let format_option = JsString::from("extended-keys-format");
    let (extended_keys, extended_keys_format) = tokio::join!(
        run_tmux_show(program, &keys_option),
        run_tmux_show(program, &format_option),
    );
    tmux_keyboard_warning(extended_keys.as_ref(), extended_keys_format.as_ref())
}

fn tmux_keyboard_warning(
    extended_keys: Option<&JsString>,
    extended_keys_format: Option<&JsString>,
) -> Option<JsString> {
    let extended_keys = extended_keys?;
    if extended_keys != "on" && extended_keys != "always" {
        return Some(
            ("tmux extended-keys is off. Modified Enter keys may not work. Add `set -g extended-keys on` to ~/.tmux.conf and restart tmux."
                .to_owned()).into(),
        );
    }
    if extended_keys_format == Some(&JsString::from("xterm")) {
        return Some(
            ("tmux extended-keys-format is xterm. Pi works best with csi-u. Add `set -g extended-keys-format csi-u` to ~/.tmux.conf and restart tmux."
                .to_owned()).into(),
        );
    }
    None
}

async fn run_tmux_show(program: &JsString, option: &JsString) -> Option<JsString> {
    let child = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(encode_node_utf8(
        program,
    )))
    .args(["show", "-gv"])
    .arg(encode_node_utf8(option))
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true)
    .spawn()
    .ok()?;
    let output = tokio::time::timeout(Duration::from_millis(2_000), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some((pi_js_compat::string::js_trim(&String::from_utf8_lossy(&output.stdout)).to_owned()).into())
}

/// `isMainSessionDisplayEvent`.
fn is_main_session_display_event(event: &AgentSessionEvent) -> bool {
    matches!(
        event,
        AgentSessionEvent::Agent(
            AgentEvent::AgentStart
                | AgentEvent::AgentEnd { .. }
                | AgentEvent::MessageStart { .. }
                | AgentEvent::MessageUpdate { .. }
                | AgentEvent::MessageEnd { .. }
                | AgentEvent::ModelRequestStart
                | AgentEvent::ModelRequestEnd
                | AgentEvent::ToolExecutionStart { .. }
                | AgentEvent::ToolExecutionUpdate { .. }
                | AgentEvent::ToolExecutionEnd { .. }
        ) | AgentSessionEvent::CompactionStart(_)
            | AgentSessionEvent::CompactionEnd(_)
            | AgentSessionEvent::EntryAppended(_)
            | AgentSessionEvent::QueueUpdate(_)
    )
}

mod agent_view;
mod bash_command;
mod bindings;
mod chat_messages;
mod commands;
mod compaction;
mod editor_input;
mod editor_widgets;
mod event_display;
mod extension_dialogs;
mod extension_ui;
mod follow_up_queue;
mod loaded_resources;
mod login;
mod main_loop;
mod model_selectors;
mod session_navigation;
mod settings_actions;
mod signals;
mod trust_selectors;
mod working_loader;

#[cfg(test)]
mod ui_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lossless_ui_bridge_tests;
