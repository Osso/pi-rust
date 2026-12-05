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

    /// `setPromptActivity`.
    fn set_prompt_activity(&self, source: PromptActivitySource, active: bool) {
        if active {
            self.interaction.prompt_activity_sources.borrow_mut().insert(source);
        } else {
            self.interaction.prompt_activity_sources.borrow_mut().remove(&source);
        }
        self.sync_working_editor_state();
    }

    fn loader_indicator_options(&self) -> Option<pi_tui::LoaderIndicatorOptions> {
        self.interaction
            .working_indicator_options
            .borrow()
            .clone()
            .map(|options| pi_tui::LoaderIndicatorOptions {
                frames: options.frames,
                interval_ms: options.interval_ms.map(|interval| interval.max(0.0) as u64),
            })
    }

    /// `syncWorkingEditorState`.
    fn sync_working_editor_state(&self) {
        let editor = self.editor();
        let is_mounted = self
            .editor_container
            .borrow()
            .children()
            .iter()
            .any(|child| Rc::ptr_eq(child, &self.editor_handle.borrow()));
        let mut editor_ref = editor.borrow_mut();
        // Frozen `syncWorkingEditor(editor, false)` passes no indicator options.
        crate::modes::interactive::working_editor::sync_working_editor(&mut *editor_ref, false, None);
        if !is_mounted {
            crate::modes::interactive::working_editor::clear_working_editor_position(&mut *editor_ref);
        }
    }

    /// `isViewingAgentSession`.
    fn is_viewing_agent_session(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        store
            .get_selected_agent_id()
            .is_some_and(|agent_id| store.get_agent(&agent_id).is_some())
    }

    /// `isSelectedChildWorking`.
    fn is_selected_child_working(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        let Some(agent_id) = store.get_selected_agent_id() else {
            return false;
        };
        store.get_agent(&agent_id).is_some_and(|agent| {
            matches!(
                agent.lifecycle,
                AgentLifecycle::Running | AgentLifecycle::SteeringPending | AgentLifecycle::Cancelling
            )
        })
    }

    fn now_millis(&self) -> f64 {
        (self.now_millis.borrow())()
    }

    /// `getWorkingLoaderMessage`.
    fn get_working_loader_message(&self) -> JsString {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return self
                .interaction
                .working_message
                .borrow()
                .clone()
                .unwrap_or_else(|| self.interaction.current_working_default_message.borrow().clone());
        };
        let Some(selected_agent_id) = store.get_selected_agent_id() else {
            return self
                .interaction
                .working_message
                .borrow()
                .clone()
                .unwrap_or_else(|| self.interaction.current_working_default_message.borrow().clone());
        };
        let Some(activity) = store
            .get_agent(&selected_agent_id)
            .and_then(|agent| agent.current_activity)
        else {
            return "Working...".into();
        };
        let started_at = match &activity {
            AgentCurrentActivity::Thinking { started_at } | AgentCurrentActivity::Tool { started_at, .. } => started_at,
        };
        let started_at = pi_js_compat::date::date_parse_utf16(started_at.units());
        if started_at.is_nan() {
            return "Working...".into();
        }
        match activity {
            AgentCurrentActivity::Thinking { .. } => js_format!(
                "Thinking... {}",
                format_elapsed_duration(self.now_millis() - started_at)
            ),
            AgentCurrentActivity::Tool { tool_name, .. } => {
                self.get_tool_waiting_message(&tool_name, Some(started_at), true)
            }
        }
    }

    /// `getThinkingWorkingMessage`.
    fn get_thinking_working_message(&self) -> JsString {
        let Some(started_at) = self.interaction.thinking_started_at.get() else {
            return JsString::from("Thinking...");
        };
        let elapsed_ms = self.now_millis() - started_at;
        let duration = if elapsed_ms < MIN_VISIBLE_ELAPSED_MS {
            JsString::from("0s")
        } else {
            (format_elapsed_duration(elapsed_ms)).into()
        };
        js_format!("Thinking... {}", duration)
    }

    /// `getToolWaitingMessage`.
    fn get_tool_waiting_message(
        &self,
        tool_name: impl Into<JsString>,
        started_at: Option<f64>,
        show_elapsed: bool,
    ) -> JsString {
        let tool_name = tool_name.into();
        let base_message = if tool_name == "bash" {
            "Waiting for command...".into()
        } else {
            pi_js_compat::js_format!("Waiting for tool: {}...", tool_name)
        };
        if !show_elapsed {
            return base_message;
        }
        let Some(started_at) = started_at else {
            return base_message;
        };
        let elapsed_ms = self.now_millis() - started_at;
        if elapsed_ms < MIN_VISIBLE_ELAPSED_MS {
            return base_message;
        }
        pi_js_compat::js_format!("{} {}", base_message, format_elapsed_duration(elapsed_ms))
    }

    /// `setDefaultWorkingMessage`.
    fn set_default_working_message(&self, message: impl Into<JsString>) {
        let message = message.into();
        *self.interaction.current_working_default_message.borrow_mut() = message.clone();
        let has_loader = self.loading_animation.borrow().is_some();
        let has_override = self.interaction.working_message.borrow().is_some();
        let is_child_view = *self.interaction.working_loader_view.borrow() == Some(WorkingLoaderView::Child);
        if has_loader
            && !has_override
            && !is_child_view
            && let Some(loader) = self.loading_animation.borrow().as_ref()
        {
            set_loader_message(loader, message.clone());
        }
    }

    /// `setWorkingMessageForActiveTools`.
    fn set_working_message_for_active_tools(&self) {
        let first_tool = self
            .interaction
            .executing_tool_names
            .borrow()
            .iter()
            .next()
            .map(|(tool_call_id, tool_name)| (tool_call_id.clone(), tool_name.clone()));
        let Some((tool_call_id, tool_name)) = first_tool else {
            self.set_default_working_message(self.get_thinking_working_message());
            return;
        };
        let started_at = self
            .interaction
            .executing_tool_started_at
            .borrow()
            .get(&tool_call_id)
            .copied();
        self.set_default_working_message(self.get_tool_waiting_message(&tool_name, started_at, true));
    }

    /// `updateThinkingWorkingMessage`.
    fn update_thinking_working_message(&self) {
        if !self.interaction.executing_tool_names.borrow().is_empty() {
            return;
        }
        self.set_default_working_message(self.get_thinking_working_message());
    }

    /// `startThinkingTimer`.
    fn start_thinking_timer(&self) {
        self.stop_thinking_timer();
        self.interaction.completed_thinking_ms.set(None);
        self.interaction.thinking_started_at.set(Some(self.now_millis()));
        self.update_thinking_working_message();
        self.interaction
            .thinking_timer_next
            .set(Some(self.now_millis() + MIN_VISIBLE_ELAPSED_MS));
    }

    /// `stopThinkingTimer`.
    fn stop_thinking_timer(&self) {
        self.interaction.thinking_timer_next.set(None);
        if let Some(started_at) = self.interaction.thinking_started_at.get() {
            self.interaction
                .completed_thinking_ms
                .set(Some(self.now_millis() - started_at));
        }
        self.interaction.thinking_started_at.set(None);
    }

    /// `startToolWaitingTimer`.
    fn start_tool_waiting_timer(&self) {
        if self.interaction.tool_waiting_timer_next.get().is_some() {
            return;
        }
        self.interaction
            .tool_waiting_timer_next
            .set(Some(self.now_millis() + MIN_VISIBLE_ELAPSED_MS));
    }

    /// `stopToolWaitingTimerIfIdle`.
    fn stop_tool_waiting_timer_if_idle(&self) {
        if !self.interaction.executing_tool_names.borrow().is_empty()
            || self.interaction.tool_waiting_timer_next.get().is_none()
        {
            return;
        }
        self.interaction.tool_waiting_timer_next.set(None);
    }

    /// `startChildActivityTimer`.
    fn start_child_activity_timer(&self) {
        if self.interaction.child_activity_timer_next.get().is_some() {
            return;
        }
        self.interaction
            .child_activity_timer_next
            .set(Some(self.now_millis() + MIN_VISIBLE_ELAPSED_MS));
    }

    /// `stopChildActivityTimer`.
    fn stop_child_activity_timer(&self) {
        self.interaction.child_activity_timer_next.set(None);
    }

    /// Drives the ported `setInterval` callbacks and the retry countdown.
    fn poll_timers(&self) {
        let now = self.now_millis();
        if let Some(next) = self.interaction.thinking_timer_next.get()
            && now >= next
        {
            self.interaction
                .thinking_timer_next
                .set(Some(now + MIN_VISIBLE_ELAPSED_MS));
            self.update_thinking_working_message();
        }
        if let Some(next) = self.interaction.tool_waiting_timer_next.get()
            && now >= next
        {
            self.interaction
                .tool_waiting_timer_next
                .set(Some(now + MIN_VISIBLE_ELAPSED_MS));
            self.set_working_message_for_active_tools();
        }
        if let Some(next) = self.interaction.child_activity_timer_next.get()
            && now >= next
        {
            self.interaction
                .child_activity_timer_next
                .set(Some(now + MIN_VISIBLE_ELAPSED_MS));
            if *self.interaction.working_loader_view.borrow() == Some(WorkingLoaderView::Child)
                && let Some(loader) = self.loading_animation.borrow().as_ref()
            {
                set_loader_message(loader, self.get_working_loader_message());
            }
        }
        let mut countdown = self.interaction.retry_countdown.borrow_mut().take();
        if let Some(timer) = countdown.as_mut()
            && !timer.poll(Instant::now())
        {
            *self.interaction.retry_countdown.borrow_mut() = countdown;
        }
        for loader in [
            self.loading_animation.borrow().clone(),
            self.interaction.retry_loader.borrow().clone(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(loader) = loader
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Loader>())
            {
                loader.poll(Instant::now());
            }
        }
        // Frozen BashExecutionComponent runs its own one-second elapsed-time interval.
        let active_bash = self.active_bash_components.borrow().clone();
        for bash in active_bash {
            if let Some(bash) = bash
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
            {
                bash.poll_timer(Instant::now());
            }
        }
        self.poll_extension_dialog_countdowns(Instant::now());
        self.poll_chat_animations(Instant::now());
    }

    fn poll_chat_animations(&self, now: Instant) {
        // The frozen intervals retain animations until they stop, even if chat is cleared.
        self.active_daxnuts_animations.borrow_mut().retain(|animation| {
            let mut animation = animation.borrow_mut();
            animation.poll(now);
            animation.is_running()
        });
        self.active_armin_animations.borrow_mut().retain(|animation| {
            let mut animation = animation.borrow_mut();
            animation.poll(now);
            animation.is_running()
        });
    }

    fn next_timer_poll_delay(&self) -> Duration {
        let now = Instant::now();
        let daxnuts = self.active_daxnuts_animations.borrow();
        let armin = self.active_armin_animations.borrow();
        let daxnuts_deadlines = daxnuts
            .iter()
            .filter_map(|animation| animation.borrow().next_deadline());
        let armin_deadlines = armin.iter().filter_map(|animation| animation.borrow().next_deadline());
        daxnuts_deadlines
            .chain(armin_deadlines)
            .map(|deadline| deadline.saturating_duration_since(now))
            .fold(Duration::from_millis(PARTIAL_UPDATE_RENDER_THROTTLE_MS), Duration::min)
    }

    fn poll_extension_dialog_countdowns(&self, now: Instant) {
        // Expiry can close a dialog (including one covered by another dialog).
        let dialogs: Vec<_> = self
            .extension_editor_dialogs
            .borrow()
            .iter()
            .map(|dialog| Rc::clone(&dialog.component))
            .collect();
        for dialog in dialogs {
            let mut dialog = dialog.borrow_mut();
            let Some(component) = dialog.as_any_mut() else {
                continue;
            };
            if let Some(selector) = component.downcast_mut::<ExtensionSelectorComponent>() {
                selector.poll_countdown(now);
            } else if let Some(input) = component.downcast_mut::<ExtensionInputComponent>() {
                input.poll_countdown(now);
            }
        }
    }

    /// `getWorkingLoaderIndicator`.
    fn get_working_loader_indicator(&self, _view: WorkingLoaderView) -> Option<pi_tui::LoaderIndicatorOptions> {
        self.loader_indicator_options()
    }

    /// `updateWorkingLoaderIndicator`.
    fn update_working_loader_indicator(&self) {
        if self.loading_animation.borrow().is_none() || self.interaction.working_loader_view.borrow().is_none() {
            return;
        }
        let indicator = self.get_working_loader_indicator(
            self.interaction
                .working_loader_view
                .borrow()
                .unwrap_or(WorkingLoaderView::Main),
        );
        if let Some(loader) = self.loading_animation.borrow().as_ref()
            && let Some(loader) = loader
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Loader>())
        {
            loader.set_indicator(indicator);
        }
    }

    /// `createWorkingLoader`.
    fn create_working_loader(&self, indicator: Option<pi_tui::LoaderIndicatorOptions>) -> ComponentRef {
        let ui = Rc::clone(&self.ui);
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            ui.request_render();
        });
        component(Loader::new(
            request_render,
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            self.get_working_loader_message(),
            indicator,
        ))
    }

    /// `stopWorkingLoader`.
    fn stop_working_loader(&self) {
        self.stop_child_activity_timer();
        let Some(loader) = self.loading_animation.borrow_mut().take() else {
            return;
        };
        stop_loader(&loader);
        *self.interaction.working_loader_view.borrow_mut() = None;
        self.status_container.borrow_mut().remove_child(&loader);
    }

    /// `stopRetryLoader`.
    fn stop_retry_loader(&self) {
        self.stop_status_loader(&self.interaction.retry_loader);
    }

    /// Stops the compaction loader and clears its status row.
    fn stop_auto_compaction_loader(&self) {
        self.stop_status_loader(&self.interaction.auto_compaction_loader);
    }

    fn stop_status_loader(&self, slot: &RefCell<Option<ComponentRef>>) {
        let Some(loader) = slot.borrow_mut().take() else {
            return;
        };
        stop_loader(&loader);
        self.status_container.borrow_mut().remove_child(&loader);
    }

    /// `syncWorkingLoaderVisibility`.
    fn sync_working_loader_visibility(&self) {
        let viewing_child = self.is_viewing_agent_session();
        let should_show = self.interaction.working_visible.get()
            && if viewing_child {
                self.is_selected_child_working()
            } else {
                self.session().is_streaming()
            };
        self.sync_working_editor_state();
        if !should_show {
            self.stop_working_loader();
            return;
        }

        let desired_view = if viewing_child {
            WorkingLoaderView::Child
        } else {
            WorkingLoaderView::Main
        };
        if self.loading_animation.borrow().is_some()
            && *self.interaction.working_loader_view.borrow() == Some(desired_view)
        {
            if let Some(loader) = self.loading_animation.borrow().as_ref() {
                set_loader_message(loader, self.get_working_loader_message());
            }
            return;
        }
        self.stop_working_loader();
        let loader = self.create_working_loader(self.get_working_loader_indicator(desired_view));
        *self.loading_animation.borrow_mut() = Some(Rc::clone(&loader));
        *self.interaction.working_loader_view.borrow_mut() = Some(desired_view);
        self.status_container.borrow_mut().add_child(loader);
        if viewing_child {
            self.start_child_activity_timer();
        }
    }

    /// `setWorkingVisible`.
    fn set_working_visible(&self, visible: bool) {
        self.interaction.working_visible.set(visible);
        self.sync_working_loader_visibility();
        self.ui.request_render();
    }

    /// `setWorkingIndicator`.
    fn set_working_indicator(&self, options: Option<WorkingIndicatorOptions>) {
        *self.interaction.working_indicator_options.borrow_mut() = options;
        self.sync_working_editor_state();
        self.update_working_loader_indicator();
        self.ui.request_render();
    }

    /// `addCompletedThinkingDurationBeforeToolCall`.
    fn add_completed_thinking_duration_before_tool_call(&self, message: &AssistantMessage) {
        let elapsed_ms = self
            .interaction
            .thinking_started_at
            .get()
            .map(|started_at| self.now_millis() - started_at)
            .or_else(|| self.interaction.completed_thinking_ms.get());
        self.interaction.completed_thinking_ms.set(None);
        let Some(elapsed_ms) = elapsed_ms else {
            return;
        };
        if elapsed_ms < MIN_VISIBLE_ELAPSED_MS {
            return;
        }
        if !message.content.iter().any(
            |content| matches!(content, pi_ai::types::AssistantContent::ToolCall(call) if call.name != "wait_agent"),
        ) {
            return;
        }
        let duration = format_elapsed_duration(elapsed_ms);
        self.chat_container.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Muted, &js_format!("Thought for {}", duration))),
            1,
            0,
        )));
    }

    fn settings<R>(&self, f: impl FnOnce(&crate::core::settings_manager::SettingsManager) -> R) -> R {
        f(&self.session().settings_manager())
    }

    fn cwd(&self) -> JsString {
        self.session().cwd().to_owned()
    }

    /// `selectAgentView`.
    fn select_agent_view(&self, agent_id: &JsString) -> Result<bool, CallbackError> {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        if agent_id == "main" {
            store.clear_selected_agent_view();
            self.clear_child_agent_view();
            self.loaded_resources_container.borrow_mut().clear();
            self.show_loaded_resources(false, true)?;
            self.chat_container.borrow_mut().clear();
            self.render_initial_messages();
            self.sync_working_loader_visibility();
            self.update_selected_agent_selection_widgets();
            return Ok(true);
        }
        let Some(selected) = store.get_agent(agent_id) else {
            return Ok(false);
        };
        let previous = store.get_selected_agent_id();
        if !matches!(
            store.select_agent_view_with_status(agent_id),
            crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
        ) {
            return Ok(false);
        }
        if !self.open_child_agent_view(&selected)? {
            self.restore_previous_agent_selection(previous.as_ref());
            return Ok(false);
        }
        self.loaded_resources_container.borrow_mut().clear();
        self.sync_working_loader_visibility();
        self.update_selected_agent_selection_widgets();
        Ok(true)
    }

    /// `selectAgentSlot`.
    fn select_agent_slot(&self, slot_index: i64) -> Result<bool, CallbackError> {
        if slot_index == 0 {
            return self.select_agent_view(&"main".into());
        }
        let Some(store) = self.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        let previous_selected_agent_id = store.get_selected_agent_id();
        match store.select_active_agent_slot_target_with_status(slot_index) {
            crate::core::multi_agent_store::ActiveAgentTargetSelectionResult::NotFound { .. } => Ok(false),
            crate::core::multi_agent_store::ActiveAgentTargetSelectionResult::Inactive { agent } => {
                self.show_inactive_agent_selection_status(&agent);
                Ok(true)
            }
            crate::core::multi_agent_store::ActiveAgentTargetSelectionResult::Ok(agent) => {
                if !self.open_child_agent_view(&agent)? {
                    self.restore_previous_agent_selection(previous_selected_agent_id.as_ref());
                    return Ok(false);
                }
                self.loaded_resources_container.borrow_mut().clear();
                self.sync_working_loader_visibility();
                self.update_selected_agent_selection_widgets();
                Ok(true)
            }
        }
    }

    /// `showInactiveAgentSelectionStatus`.
    fn show_inactive_agent_selection_status(&self, agent: &AgentSnapshot) {
        self.show_status(crate::core::multi_agent_store::format_inactive_agent_selection_message(
            agent,
        ));
    }

    /// `registerAgentSlotKeyHandlers`.
    fn register_agent_slot_key_handlers(self: &Rc<Self>) {
        for (keybinding, slot_index) in AGENT_SLOT_KEYBINDINGS {
            self.default_editor.borrow_mut().on_action(
                keybinding,
                Self::editor_action(self, move |mode| {
                    mode.select_agent_slot(slot_index)
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
                }),
            );
        }
    }

    /// `registerGlobalAgentSlotInputHandler`.
    fn register_global_agent_slot_input_handler(&self) {
        if let Some(id) = self.agent_slot_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
        let id = self.ui_id.get();
        let listener_id = self.ui.add_input_listener(Rc::new(move |data: &JsString| {
            if pi_tui::keys::is_key_release(data) {
                return TuiInputListenerResult::default();
            }
            let consumed = with_mode(id, |mode| {
                AGENT_SLOT_KEYBINDINGS.into_iter().any(|(keybinding, slot_index)| {
                    mode.keybindings.matches(data, keybinding)
                        && mode
                            .select_agent_slot(slot_index)
                            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
                })
            })
            .unwrap_or(false);
            TuiInputListenerResult {
                consume: consumed,
                data: None,
            }
        }));
        self.agent_slot_input_listener.set(Some(listener_id));
    }

    fn register_global_interrupt_input_handler(&self) {
        if let Some(id) = self.interrupt_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
        let mode_id = self.ui_id.get();
        let listener = self.ui.add_input_listener(Rc::new(move |data: &JsString| {
            let consumed = with_mode(mode_id, |mode| {
                if pi_tui::keys::is_key_release(data) || !mode.keybindings.matches(data, "app.interrupt") {
                    return false;
                }
                let editor_focused = mode
                    .ui
                    .get_focused_component()
                    .is_some_and(|focused| Rc::ptr_eq(&focused, &mode.editor_handle.borrow()));
                if mode.keybindings.matches(data, "tui.select.cancel") && !editor_focused {
                    return false;
                }
                if mode.session().cancel_supervisor_review() {
                    mode.stop_working_loader();
                    mode.status_container.borrow_mut().clear();
                    mode.ui.request_render();
                    return true;
                }
                let session = mode.session();
                InteractiveMode::dispatch_streaming_interrupt(
                    session.is_streaming(),
                    session.is_compacting(),
                    || session.abort_compaction(),
                    || {
                        tokio::task::spawn_local(async move {
                            if let Err(error) = mode.cancel_streaming_and_submit_queued_messages().await {
                                mode.show_error(&error.message);
                            }
                        });
                    },
                )
            })
            .unwrap_or(false);
            TuiInputListenerResult {
                consume: consumed,
                data: None,
            }
        }));
        self.interrupt_input_listener.set(Some(listener));
    }

    fn dispatch_streaming_interrupt(
        is_streaming: bool,
        is_compacting: bool,
        abort_compaction: impl FnOnce(),
        cancel_turn: impl FnOnce(),
    ) -> bool {
        if !is_streaming {
            return false;
        }
        if is_compacting {
            abort_compaction();
        } else {
            cancel_turn();
        }
        true
    }

    fn restore_previous_agent_selection(&self, agent_id: Option<&JsString>) {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return;
        };
        match agent_id {
            Some(agent_id) => {
                if !matches!(
                    store.select_agent_view_with_status(agent_id),
                    crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
                ) {
                    store.clear_selected_agent_view();
                }
            }
            None => store.clear_selected_agent_view(),
        }
    }

    /// `updateSelectedAgentSelectionWidgets`.
    fn update_selected_agent_selection_widgets(&self) {
        self.render_widgets();
        self.footer.borrow_mut().invalidate();
        self.ui.request_render();
    }

    fn find_live_child_agent_session(
        &self,
        agent_id: &JsString,
    ) -> Result<Option<Arc<dyn ChildAgentSession>>, CallbackError> {
        let Some(handles) = self.options.multi_agent_runtime_handles.as_ref() else {
            return Ok(None);
        };
        let sessions = handles
            .sessions
            .lock()
            .map_err(|error| CallbackError::new(error.to_string()))?;
        Ok(sessions.get(agent_id).cloned())
    }

    /// `openChildAgentView`.
    fn open_child_agent_view(&self, agent: &AgentSnapshot) -> Result<bool, CallbackError> {
        let transcript_path = agent
            .transcript
            .as_ref()
            .and_then(|transcript| transcript.path.as_ref())
            .filter(|path| !path.is_empty())
            .map(read_session_transcript_path);
        self.clear_child_agent_view();
        let live_session = self.find_live_child_agent_session(&agent.id)?;
        let live_event_subscription = live_session.as_ref().and_then(|session| {
            let sender = self.child_view_watch_sender.clone();
            let agent_id = agent.id.clone();
            let is_shutting_down = Arc::clone(&self.is_shutting_down);
            session.subscribe_events(Arc::new(move |event| {
                if !matches!(agent_event(event), Some(AgentEvent::ToolExecutionEnd { .. })) {
                    return;
                }
                if let Err(error) = sender.send(ChildViewWatchEvent::ToolExecutionEnd {
                    agent_id: agent_id.clone(),
                    event: Box::new(event.clone()),
                }) && !is_shutting_down.load(Ordering::SeqCst)
                {
                    eprintln!("could not queue live child tool completion: {error}");
                }
            }))
        });
        *self.child_view.borrow_mut() = Some(ChildAgentView {
            transcript_path: transcript_path.clone(),
            agent_id: agent.id.clone(),
            live_session,
            live_event_subscription,
            session_manager: None,
            watcher: None,
            watch_path: None,
            reload_deadline: None,
            watch_retry_deadline: None,
            reload_retries: 0,
        });
        let Some(path) = transcript_path.as_ref() else {
            self.render_live_agent_placeholder(agent, None);
            return Ok(true);
        };
        if !exists_sync(path) {
            self.render_live_agent_placeholder(agent, Some(path));
            return Ok(true);
        }
        let session_dir = self.session().session_manager().get_session_dir().to_owned();
        match SessionManager::open_read_only(path, Some(&session_dir)) {
            Ok(manager) => {
                if let Some(view) = self.child_view.borrow_mut().as_mut() {
                    view.session_manager = Some(Arc::new(std::sync::Mutex::new(manager)));
                }
            }
            Err(_) => {
                self.render_live_agent_placeholder(agent, Some(path));
                self.schedule_selected_agent_transcript_reload(false);
                return Ok(true);
            }
        }
        self.watch_selected_agent_transcript(path);
        self.render_selected_agent_view()
    }

    /// `watchSelectedAgentTranscript`.
    fn watch_selected_agent_transcript(&self, transcript_path: &JsString) {
        let watch_path = if exists_sync(transcript_path) {
            transcript_path.to_owned()
        } else {
            node_dirname(transcript_path)
        };
        let target_name = std::ffi::OsString::from(encode_node_utf8(&node_basename(transcript_path)));
        let is_file_watch = &watch_path == transcript_path;
        let sender = self.child_view_watch_sender.clone();
        let listener_sender = sender.clone();
        let watcher = watch_with_error_handler(
            Path::new(&encode_node_utf8(&watch_path)),
            move |_kind: WatchEventKind, path: Option<PathBuf>| {
                let matches_target = path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .is_none_or(|name| name == target_name);
                if is_file_watch || matches_target {
                    let _ = listener_sender.send(ChildViewWatchEvent::Changed);
                }
            },
            move || {
                let _ = sender.send(ChildViewWatchEvent::Error);
            },
        );
        if let Some(view) = self.child_view.borrow_mut().as_mut() {
            view.watcher = watcher;
            view.watch_path = Some(watch_path);
        }
    }

    /// `scheduleSelectedAgentTranscriptReload`.
    fn schedule_selected_agent_transcript_reload(&self, reset_retries: bool) {
        if let Some(view) = self.child_view.borrow_mut().as_mut() {
            if reset_retries {
                view.reload_retries = 0;
            }
            view.reload_deadline = Some(Instant::now() + Duration::from_millis(50));
        }
    }

    /// Drives `fs.watch` events, the reload debounce, and the watch retry.
    fn poll_child_view_events(&self) {
        let events: Vec<ChildViewWatchEvent> = self
            .child_view_watch_events
            .borrow()
            .as_ref()
            .map(|receiver| receiver.try_iter().collect())
            .unwrap_or_default();
        for event in events {
            match event {
                ChildViewWatchEvent::Changed => self.schedule_selected_agent_transcript_reload(true),
                ChildViewWatchEvent::Error => {
                    if let Some(view) = self.child_view.borrow_mut().as_mut() {
                        view.watcher = None;
                        view.watch_path = None;
                        view.watch_retry_deadline =
                            Some(Instant::now() + Duration::from_millis(FS_WATCH_RETRY_DELAY_MS));
                    }
                }
                ChildViewWatchEvent::ToolExecutionEnd { agent_id, event } => {
                    let is_current_child = self
                        .child_view
                        .borrow()
                        .as_ref()
                        .is_some_and(|view| view.agent_id == agent_id);
                    if is_current_child {
                        self.show_child_tool_completion(&event);
                    }
                }
            }
        }

        let retry_due = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.watch_retry_deadline)
            .is_some_and(|deadline| Instant::now() >= deadline);
        if retry_due {
            let retry = self.child_view.borrow_mut().as_mut().and_then(|view| {
                view.watch_retry_deadline = None;
                view.transcript_path.clone()
            });
            if let Some(path) = retry
                && self.selected_child_view_matches()
            {
                self.watch_selected_agent_transcript(&path);
                self.schedule_selected_agent_transcript_reload(true);
            }
        }

        let reload_due = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.reload_deadline)
            .is_some_and(|deadline| Instant::now() >= deadline);
        if reload_due {
            if let Some(view) = self.child_view.borrow_mut().as_mut() {
                view.reload_deadline = None;
            }
            self.reload_selected_agent_transcript()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }
    }

    fn selected_child_view_matches(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        self.child_view
            .borrow()
            .as_ref()
            .is_some_and(|view| store.get_selected_agent_id().as_ref() == Some(&view.agent_id))
    }

    /// `reloadSelectedAgentTranscript`.
    fn reload_selected_agent_transcript(&self) -> Result<(), CallbackError> {
        if self.child_view.borrow().is_none() || !self.selected_child_view_matches() {
            return Ok(());
        }
        let Some(path) = self.child_view.borrow_mut().as_mut().and_then(|view| {
            let path = read_session_transcript_path(view.transcript_path.as_ref()?);
            view.transcript_path = Some(path.clone());
            Some(path)
        }) else {
            return Ok(());
        };
        if !exists_sync(&path) {
            let rewatch = self
                .child_view
                .borrow()
                .as_ref()
                .is_some_and(|view| view.watch_path.as_ref() == Some(&path));
            if rewatch {
                self.watch_selected_agent_transcript(&path);
            }
            return Ok(());
        }
        if !is_archived_session_file(&path) && !is_complete_jsonl_file(&path).unwrap_or(false) {
            self.retry_selected_agent_transcript_reload();
            return Ok(());
        }
        let session_dir = self.session().session_manager().get_session_dir().to_owned();
        let Ok(manager) = SessionManager::open_read_only(&path, Some(&session_dir)) else {
            self.retry_selected_agent_transcript_reload();
            return Ok(());
        };
        let watch_path = {
            let mut view = self.child_view.borrow_mut();
            let Some(view) = view.as_mut() else {
                return Ok(());
            };
            view.session_manager = Some(Arc::new(std::sync::Mutex::new(manager)));
            view.reload_retries = 0;
            view.watch_path.clone()
        };
        if watch_path.as_ref() != Some(&path) {
            self.watch_selected_agent_transcript(&path);
        }
        if self.render_selected_agent_view()? {
            self.ui.request_render();
        }
        Ok(())
    }

    /// `retrySelectedAgentTranscriptReload`.
    fn retry_selected_agent_transcript_reload(&self) {
        let should_retry = {
            let mut view = self.child_view.borrow_mut();
            let Some(view) = view.as_mut() else {
                return;
            };
            if view.reload_retries >= MAX_CHILD_TRANSCRIPT_RELOAD_RETRIES {
                false
            } else {
                view.reload_retries += 1;
                true
            }
        };
        if should_retry {
            self.schedule_selected_agent_transcript_reload(false);
        }
    }

    /// `renderSelectedAgentView`.
    fn build_selected_agent_footer_override(&self) -> Result<Option<FooterSessionOverride>, CallbackError> {
        let Some(session_manager) = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.session_manager.clone())
        else {
            return Ok(None);
        };
        let agent_id = self
            .child_view
            .borrow()
            .as_ref()
            .map(|view| view.agent_id.clone())
            .unwrap_or_default();
        let manager = session_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session_context = manager.build_session_context();
        let persisted_settings = manager.read_persisted_session_settings()?;
        let selected_agent = self
            .multi_agent_store
            .as_ref()
            .and_then(|store| store.get_agent(&agent_id));
        let thinking_level = persisted_settings
            .as_ref()
            .and_then(|settings| settings.thinking_level.clone())
            .or_else(|| {
                selected_agent
                    .as_ref()
                    .and_then(|agent| agent.model.as_ref())
                    .and_then(|model| model.thinking_level.clone().map(JsString::from))
            })
            .unwrap_or_else(|| session_context.thinking_level.clone());
        let selected_model = persisted_settings
            .and_then(|settings| settings.model)
            .or_else(|| {
                selected_agent
                    .as_ref()
                    .and_then(|agent| agent.model.as_ref())
                    .map(|model| crate::core::session_manager::PersistedSessionModel {
                        provider: model.provider_id.as_str().into(),
                        model_id: model.model_id.as_str().into(),
                    })
            })
            .or_else(|| {
                session_context
                    .model
                    .as_ref()
                    .map(|model| crate::core::session_manager::PersistedSessionModel {
                        provider: model.provider.clone(),
                        model_id: model.model_id.clone(),
                    })
            });
        let model =
            selected_model.and_then(|model| self.session().model_registry().find(&model.provider, &model.model_id));
        let context_window = model.as_ref().map_or(0.0, |model| model.context_window);
        let branch_entries = manager.get_branch(None);
        let tokens =
            crate::core::agent_session::estimate_branch_context_tokens(&branch_entries, &session_context.messages);
        let context_usage = (context_window > 0.0).then(|| ContextUsage {
            tokens: Some(tokens),
            context_window,
            percent: Some(tokens / context_window * 100.0),
        });
        Ok(Some(FooterSessionOverride {
            cwd: manager.get_cwd().to_owned(),
            session_manager: Some(crate::core::readonly_session_manager::create_readonly_session_manager(
                Arc::clone(&session_manager),
            )),
            model,
            thinking_level,
            context_usage,
        }))
    }

    fn refresh_selected_agent_footer_override(&self) -> Result<(), CallbackError> {
        if self.child_view.borrow().is_none() {
            return Ok(());
        }
        if let Some(footer_override) = self.build_selected_agent_footer_override()? {
            self.footer.borrow_mut().set_session_override(footer_override.clone());
            self.footer_data_provider.set_session_override(footer_override);
        }
        Ok(())
    }

    fn render_selected_agent_view(&self) -> Result<bool, CallbackError> {
        let Some(footer_override) = self.build_selected_agent_footer_override()? else {
            return Ok(false);
        };
        let manager_handle = footer_override
            .session_manager
            .as_ref()
            .expect("child footer has manager");
        let entries = manager_handle.build_context_entries();
        let source_cwd = manager_handle.get_cwd();
        self.footer.borrow_mut().set_session_override(footer_override.clone());
        self.footer_data_provider.set_session_override(footer_override);
        self.chat_container.borrow_mut().clear();
        self.render_session_entries_with_cwd(&entries, Some(&source_cwd), false);
        self.apply_finished_child_tool_calls();
        Ok(true)
    }

    fn apply_finished_child_tool_calls(&self) {
        let finished_tool_calls = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.live_session.as_ref())
            .map(|session| session.finished_tool_calls())
            .unwrap_or_default();
        for event in finished_tool_calls {
            self.show_child_tool_completion(&event);
        }
    }

    fn show_child_tool_completion(&self, event: &AgentSessionEvent) {
        let Some(AgentEvent::ToolExecutionEnd {
            tool_call_id,
            result,
            is_error,
            started_at,
            finished_at,
            ..
        }) = agent_event(event)
        else {
            return;
        };
        let tool_call_id = JsString::from(tool_call_id.clone());
        let tool = self.pending_tools.borrow_mut().shift_remove(&tool_call_id);
        let Some(tool) = tool else {
            return;
        };
        {
            let mut tool = tool.borrow_mut();
            tool.mark_execution_started(*started_at, ToolExecutionStartOptions::default());
            tool.update_result(
                ToolExecutionResult {
                    content: result.content.clone(),
                    details: result.details.clone(),
                    is_error: *is_error,
                },
                false,
                Some(*finished_at),
            );
        }
        self.ui.request_render();
    }

    /// `findReadableAgentLogPath`.
    fn find_readable_agent_log_path(&self, agent: &AgentSnapshot) -> Option<JsString> {
        let known_output = find_readable_agent_file_path(agent, &JsString::from("Pyrun output"))
            .or_else(|| find_readable_agent_file_path(agent, &JsString::from("Bash output")));
        if known_output.is_some() {
            return known_output;
        }
        agent
            .result
            .as_ref()
            .and_then(|result| result.file_refs.as_ref())
            .and_then(|file_refs| {
                file_refs
                    .iter()
                    .find(|file_ref| {
                        file_ref.label.as_ref() != Some(&JsString::from("Pyrun script")) && exists_sync(&file_ref.path)
                    })
                    .map(|file_ref| file_ref.path.clone())
            })
    }

    /// `readAgentLogPreview`.
    fn read_agent_log_preview(&self, log_path: &JsString) -> JsString {
        self.read_agent_log_preview_unchecked(log_path).unwrap_or_else(|error| {
            js_format!(
                "Unable to read log: {}",
                crate::core::tools::node_fs::node_read_error(&error, log_path)
            )
        })
    }

    /// `readAgentLogPreviewUnchecked`.
    fn read_agent_log_preview_unchecked(&self, log_path: &JsString) -> std::io::Result<JsString> {
        let log_size = std::fs::metadata(encode_node_utf8(log_path))?.len() as usize;
        if log_size <= MAX_AGENT_LOG_VIEW_BYTES {
            // readFileSync(logPath, "utf8")
            let bytes = std::fs::read(encode_node_utf8(log_path))?;
            return Ok(JsString::from(String::from_utf8_lossy(&bytes).as_ref()));
        }
        let start_offset = log_size - MAX_AGENT_LOG_VIEW_BYTES;
        let bytes = std::fs::read(encode_node_utf8(log_path))?;
        let tail = String::from_utf8_lossy(&bytes[start_offset..]);
        Ok(js_format!(
            "[Showing last {} bytes]\n{}",
            MAX_AGENT_LOG_VIEW_BYTES,
            JsString::from(tail.as_ref())
        ))
    }

    /// `renderLiveAgentPlaceholder`.
    fn render_live_agent_placeholder(&self, agent: &AgentSnapshot, transcript_path: Option<&JsString>) {
        let footer_override = FooterSessionOverride {
            cwd: agent.cwd.clone(),
            session_manager: None,
            model: None,
            thinking_level: "off".into(),
            context_usage: None,
        };
        self.footer.borrow_mut().set_session_override(footer_override.clone());
        self.footer_data_provider.set_session_override(footer_override);
        if let Some(path) = transcript_path {
            self.watch_selected_agent_transcript(path);
        }
        let transcript_status = transcript_path.map_or_else(
            || JsString::from("Transcript file has not been assigned yet."),
            |path| js_format!("Transcript file has not been written yet: {}", path),
        );
        let script_path = find_readable_agent_file_path(agent, &JsString::from("Pyrun script"));
        let log_path = self.find_readable_agent_log_path(agent);
        let chat = Rc::clone(&self.chat_container);
        chat.borrow_mut().clear();
        chat.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| {
                theme.bold(theme.fg(
                    ThemeColor::Accent,
                    &js_format!("Viewing live agent: {}", agent.display_name),
                ))
            }),
            1,
            0,
        )));
        chat.borrow_mut().add_child(component(Spacer::new(1)));
        chat.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| {
                theme.fg(
                    ThemeColor::Dim,
                    &js_format!("{} {}", agent.id, lifecycle_name(agent.lifecycle)),
                )
            }),
            1,
            0,
        )));
        chat.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Dim, &transcript_status)),
            1,
            0,
        )));
        if let Some(script_path) = script_path {
            chat.borrow_mut().add_child(component(Spacer::new(1)));
            chat.borrow_mut().add_child(component(Text::new(
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("Script: {}", script_path))),
                1,
                0,
            )));
            chat.borrow_mut()
                .add_child(component(Text::new(self.read_agent_log_preview(&script_path), 1, 0)));
        }
        if let Some(log_path) = log_path {
            chat.borrow_mut().add_child(component(Spacer::new(1)));
            chat.borrow_mut().add_child(component(Text::new(
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("Log: {}", log_path))),
                1,
                0,
            )));
            chat.borrow_mut()
                .add_child(component(Text::new(self.read_agent_log_preview(&log_path), 1, 0)));
        }
    }

    /// `clearChildAgentView`.
    fn clear_child_agent_view(&self) {
        if let Some(view) = self.child_view.borrow_mut().take()
            && let (Some(session), Some(subscription_id)) = (view.live_session, view.live_event_subscription)
        {
            session.unsubscribe_events(subscription_id);
        }
        self.footer.borrow_mut().clear_session_override();
        self.footer_data_provider.clear_session_override();
    }

    /// `subscribeToMultiAgentStore`.
    fn subscribe_to_multi_agent_store(&self) {
        if let Some(subscription) = self.multi_agent_subscription.borrow_mut().take() {
            subscription.unsubscribe();
        }
        *self.multi_agent_updates.borrow_mut() = None;
        let Some(store) = self.multi_agent_store.as_ref() else {
            return;
        };
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let subscription = store.subscribe_agent_updates(move |previous, current| {
            let model_changed = previous.and_then(|agent| agent.model.as_ref()) != current.model.as_ref();
            let _ = sender.send((current.clone(), model_changed));
            Ok(())
        });
        *self.multi_agent_updates.borrow_mut() = Some(receiver);
        *self.multi_agent_subscription.borrow_mut() = Some(subscription);
    }

    /// Handles `subscribeAgentUpdates` callbacks on the UI thread.
    fn poll_multi_agent_updates(&self) {
        let mut updates = Vec::new();
        if let Some(receiver) = self.multi_agent_updates.borrow_mut().as_mut() {
            while let Ok(update) = receiver.try_recv() {
                updates.push(update);
            }
        }
        for (current, model_changed) in updates {
            let Some(store) = self.multi_agent_store.as_ref() else {
                continue;
            };
            let selected_agent_id = store.get_selected_agent_id();
            let terminal = matches!(
                current.lifecycle,
                AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
            );
            // The store clears terminal selection after notification, before the UI drains the queue.
            let cleared_terminal_view = terminal
                && selected_agent_id.is_none()
                && self
                    .child_view
                    .borrow()
                    .as_ref()
                    .is_some_and(|view| view.agent_id == current.id);
            if selected_agent_id.as_ref() != Some(&current.id) && !cleared_terminal_view {
                continue;
            }
            if terminal {
                self.select_agent_view(&"main".into())
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                continue;
            }
            let transcript_path = current
                .transcript
                .as_ref()
                .and_then(|transcript| transcript.path.clone());
            let child_path = self
                .child_view
                .borrow()
                .as_ref()
                .and_then(|view| view.transcript_path.clone());
            if transcript_path.is_some() && transcript_path != child_path {
                self.open_child_agent_view(&current)
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }
            if model_changed {
                self.refresh_selected_agent_footer_override()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }
            self.sync_working_loader_visibility();
            self.update_selected_agent_selection_widgets();
            self.ui.request_render();
        }
    }

    async fn submit_selected_agent_steering(
        &self,
        message: &JsString,
        submitted_text: &JsString,
    ) -> Result<bool, CallbackError> {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        let Some(agent_id) = store.get_selected_agent_id() else {
            return Ok(false);
        };
        let Some(agent) = store.get_agent(&agent_id) else {
            return Ok(false);
        };
        if !is_steerable_agent(&agent) {
            self.show_error(JsString::from("Could not steer ") + &agent.display_name + ": agent is not steerable");
            self.editor().borrow_mut().set_text(submitted_text)?;
            return Ok(true);
        }
        let Some(steer) = self.options.steer_multi_agent.clone() else {
            self.show_error(
                JsString::from("Could not steer ") + &agent.display_name + ": lifecycle coordinator unavailable",
            );
            self.editor().borrow_mut().set_text(submitted_text)?;
            return Ok(true);
        };
        let session_id = self.session().session_manager().get_session_id().to_owned();
        match steer(agent_id, message.into(), session_id).await {
            Ok(()) => {
                let result = self.editor().borrow_mut().add_to_history(message);
                match result {
                    Ok(()) => {
                        self.clear_editor()?;
                        self.ui.request_render();
                    }
                    Err(error) => {
                        self.show_error(error.message);
                        self.editor().borrow_mut().set_text(submitted_text)?;
                    }
                }
            }
            Err(error) => {
                self.show_error(error);
                self.editor().borrow_mut().set_text(submitted_text)?;
            }
        }
        Ok(true)
    }

    fn cancel_selected_agent_turn(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        let Some(agent_id) = store.get_selected_agent_id() else {
            return false;
        };
        let Some(agent) = store.get_agent(&agent_id) else {
            return false;
        };
        if !is_interruptible_lifecycle(agent.lifecycle) {
            return false;
        }
        let Some(cancel) = self.options.cancel_multi_agent.clone() else {
            self.show_status(
                JsString::from("Could not cancel ") + &agent.display_name + ": lifecycle coordinator unavailable",
            );
            self.ui.request_render();
            return true;
        };
        self.show_status(JsString::from("Requesting cancellation for ") + &agent.display_name + "...");
        let display_name = agent.display_name.clone();
        let id = self.ui_id.get();
        tokio::task::spawn_local(async move {
            let cancelled = cancel(agent_id).await;
            with_mode(id, |mode| {
                mode.update_selected_agent_selection_widgets();
                match cancelled {
                    Ok(Ok(AgentLifecycle::Aborted)) => {
                        mode.show_status(JsString::from("Cancelled ") + &display_name + ".")
                    }
                    Ok(Ok(_)) => mode.show_status(JsString::from("Cancellation requested for ") + &display_name + "."),
                    Ok(Err(error)) | Err(error) => {
                        mode.show_status(JsString::from("Could not cancel ") + &display_name + ": " + error)
                    }
                }
                mode.ui.request_render();
            });
        });
        true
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

    fn get_user_message_text(message: &AgentMessage) -> JsString {
        let AgentMessage::User(user) = message else {
            return JsString::default();
        };
        match &user.content {
            pi_ai::types::UserContent::Text(text) => text.clone(),
            pi_ai::types::UserContent::Blocks(blocks) => JsString::join(
                blocks.iter().filter_map(|block| match block {
                    pi_ai::types::UserContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                }),
                "",
            ),
        }
    }

    fn mermaid_mode_source(&self) -> Rc<dyn Fn() -> crate::core::settings_manager::MermaidRenderingMode> {
        let session = self.session();
        Rc::new(move || session.settings_manager().get_mermaid_rendering_mode())
    }

    fn user_message_component(&self, text: JsString) -> UserMessageComponent {
        let mut message = UserMessageComponent::new(text, Some(self.markdown_theme()), self.output_pad());
        message.set_mermaid_mode_source(self.mermaid_mode_source());
        message
    }

    fn add_message_to_chat(&self, message: &AgentMessage, populate_history: bool) {
        let coordination = crate::modes::interactive::coordination_visibility::is_coordination_message(message);
        let previous_child_count = self.chat_container.borrow().children().len();
        match message {
            AgentMessage::User(user) => {
                let message_text = Self::get_user_message_text(message);
                if message_text.is_empty() {
                    return;
                }
                let text = crate::modes::interactive::coordination_visibility::compact_coordination_text(
                    &message_text,
                    coordination,
                );
                if !self.chat_container.borrow().children().is_empty() {
                    self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                }
                let skill_block = crate::parse_skill_block(&text);
                let is_skill_block = skill_block.is_some();
                if let Some(skill_block) = skill_block {
                    let user_message = skill_block.user_message.clone();
                    let mut skill = SkillInvocationMessageComponent::new(skill_block, self.markdown_theme());
                    skill.set_expanded(self.tool_output_expanded.get());
                    self.chat_container.borrow_mut().add_child(component(skill));
                    if let Some(user_message) = user_message {
                        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                        self.chat_container
                            .borrow_mut()
                            .add_child(component(self.user_message_component(user_message)));
                    }
                } else {
                    self.chat_container
                        .borrow_mut()
                        .add_child(component(self.user_message_component(text.clone())));
                }
                if populate_history
                    && user.input_source != Some(pi_ai::types::InputSource::Extension)
                    && !is_skill_block
                {
                    self.add_rendered_message_to_editor_history(&text)
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error.message));
                }
            }
            AgentMessage::Assistant(assistant) => {
                let mut component_value = AssistantMessageComponent::new(
                    Some((**assistant).clone()),
                    self.interaction.hide_thinking_block.get(),
                    Some(self.markdown_theme()),
                    Some(self.interaction.hidden_thinking_label.borrow().clone()),
                    self.output_pad(),
                );
                component_value.set_mermaid_mode_source(self.mermaid_mode_source());
                self.chat_container.borrow_mut().add_child(component(component_value));
            }
            AgentMessage::ToolResult(_) => {}
            AgentMessage::Custom(object) => self.add_custom_message_to_chat(object),
        }
        if coordination && self.chat_container.borrow().children().len() > previous_child_count {
            use crate::modes::interactive::components::coordination_message::CoordinationMessageComponent;
            let mut chat = self.chat_container.borrow_mut();
            let mut retained = chat.children().to_vec();
            let components = retained.split_off(previous_child_count);
            let session = self.session();
            let hidden = Rc::new(move || session.settings_manager().get_hide_coordination_messages());
            chat.set_children(retained);
            chat.add_child(component(CoordinationMessageComponent::new(components, hidden)));
        }
    }

    /// `renderPreparedUserMessage`: render the user bubble at submit time and
    /// remember its components so `message_start` can reuse them.
    fn render_prepared_user_message(&self, message: &AgentMessage) {
        if message.role() != "user" || self.is_viewing_agent_session() {
            return;
        }
        let previous_child_count = self.chat_container.borrow().children().len();
        self.add_message_to_chat(message, false);
        let components: Vec<ComponentRef> = self
            .chat_container
            .borrow()
            .children()
            .iter()
            .skip(previous_child_count)
            .cloned()
            .collect();
        if components.is_empty() {
            return;
        }
        Self::set_user_messages_in_transit(&components, true);
        self.provisional_user_messages
            .borrow_mut()
            .push((message.clone(), components));
        self.ui.request_render();
    }

    /// `consumePreparedUserMessage`: reuse the provisional components when they
    /// are still mounted in the chat.
    fn consume_prepared_user_message(&self, message: &AgentMessage) -> bool {
        let index = self
            .provisional_user_messages
            .borrow()
            .iter()
            .position(|(prepared, _)| prepared == message);
        let Some(index) = index else {
            return false;
        };
        let (_, components) = self.provisional_user_messages.borrow_mut().remove(index);
        let children = self.chat_container.borrow().children().to_vec();
        let remain = !components.is_empty()
            && components
                .iter()
                .all(|component| children.iter().any(|child| Rc::ptr_eq(child, component)));
        if remain {
            Self::set_user_messages_in_transit(&components, false);
            return true;
        }
        self.remove_components_from_chat(&components);
        false
    }

    fn set_user_messages_in_transit(components: &[ComponentRef], in_transit: bool) {
        use crate::modes::interactive::components::coordination_message::CoordinationMessageComponent;
        for component in components {
            let mut component = component.borrow_mut();
            let Some(component) = component.as_any_mut() else {
                continue;
            };
            if let Some(user) = component.downcast_mut::<UserMessageComponent>() {
                user.set_in_transit(in_transit);
            } else if let Some(coordination) = component.downcast_mut::<CoordinationMessageComponent>() {
                coordination.set_in_transit(in_transit);
            }
        }
    }

    fn discard_prepared_user_message(&self, message: &AgentMessage) {
        let index = self
            .provisional_user_messages
            .borrow()
            .iter()
            .position(|(prepared, _)| prepared == message);
        if let Some(index) = index {
            let (_, components) = self.provisional_user_messages.borrow_mut().remove(index);
            self.remove_components_from_chat(&components);
        }
    }

    /// `removeProvisionalUserMessages`.
    fn remove_provisional_user_messages(&self) -> bool {
        let entries = std::mem::take(&mut *self.provisional_user_messages.borrow_mut());
        let mut removed = false;
        for (_, components) in entries {
            removed = self.remove_components_from_chat(&components) || removed;
        }
        removed
    }

    /// `removeComponentsFromChat`.
    fn remove_components_from_chat(&self, components: &[ComponentRef]) -> bool {
        let mut chat = self.chat_container.borrow_mut();
        let mut removed = false;
        for component in components {
            while chat.children().iter().any(|child| Rc::ptr_eq(child, component)) {
                chat.remove_child(component);
                removed = true;
            }
        }
        removed
    }

    fn add_custom_message_to_chat(&self, object: &JsObject) {
        let role = object
            .get("role")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default();
        match role {
            role if role == "bashExecution" => {
                let command = json_string(object, &JsString::from("command"));
                let output = json_string(object, &JsString::from("output"));
                let exit_code = object.get("exitCode").and_then(JsValue::as_f64);
                let cancelled = object.get("cancelled").and_then(JsValue::as_bool).unwrap_or(false);
                let truncated = object.get("truncated").and_then(JsValue::as_bool).unwrap_or(false);
                let full_output_path = object.get("fullOutputPath").and_then(JsValue::as_string).cloned();
                let exclude_from_context = object
                    .get("excludeFromContext")
                    .and_then(JsValue::as_bool)
                    .unwrap_or(false);
                let mut component_value = BashExecutionComponent::new(
                    command,
                    Rc::new({
                        let ui = Rc::clone(&self.ui);
                        move || ui.request_render()
                    }),
                    exclude_from_context,
                    BashExecutionOptions {
                        show_elapsed: Some(false),
                    },
                );
                if !output.is_empty() {
                    component_value.append_output(&output);
                }
                component_value.set_complete(
                    exit_code,
                    cancelled,
                    truncated.then(|| crate::core::tools::truncate::TruncationResult {
                        content: JsString::default(),
                        truncated: true,
                        truncated_by: None,
                        total_lines: 0,
                        total_bytes: 0,
                        output_lines: 0,
                        output_bytes: 0,
                        last_line_partial: false,
                        first_line_exceeds_limit: false,
                        max_lines: 0 as f64,
                        max_bytes: 0 as f64,
                    }),
                    full_output_path,
                );
                component_value.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(component_value));
            }
            role if role == "compactionSummary" => {
                let message = js_json::from_value::<crate::core::messages::CompactionSummaryMessage>(&JsValue::Object(
                    object.clone(),
                ))
                .unwrap_or_else(|error| throw_uncaught(ERROR, error.to_string()));
                self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                let mut summary = CompactionSummaryMessageComponent::new(message, Some(self.markdown_theme()));
                summary.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(summary));
            }
            role if role == "branchSummary" => {
                let message = crate::core::messages::BranchSummaryMessage {
                    role: pi_agent_core::harness::messages::BranchSummaryRole::BranchSummary,
                    summary: json_string(object, &JsString::from("summary")),
                    from_id: json_string(object, &JsString::from("fromId")),
                    timestamp: object.get("timestamp").and_then(JsValue::as_f64).unwrap_or_default(),
                };
                self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                let mut summary = BranchSummaryMessageComponent::new(message, Some(self.markdown_theme()));
                summary.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(summary));
            }
            role if role == "custom" => {
                if object.get("display").and_then(JsValue::as_bool) != Some(true) {
                    return;
                }
                let message: crate::core::extensions::types::CustomMessageValue =
                    js_json::from_value(&JsValue::Object(object.clone()))
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error.to_string()));
                let renderer = self
                    .session()
                    .extension_runner()
                    .get_message_renderer(&message.custom_type);
                let mut custom = CustomMessageComponent::new(message, renderer, Some(self.markdown_theme()));
                custom.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(custom));
            }
            _ => {}
        }
    }

    fn render_initial_messages(&self) {
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        let entries = self.session().session_manager().build_context_entries();
        self.render_session_entries_with_cwd(&entries, None, true);
        self.render_project_trust_warning_if_needed();
        let all_entries = self.session().session_manager().get_entries();
        let compaction_count = all_entries
            .iter()
            .filter(|entry| matches!(entry.known().as_deref(), Some(KnownSessionEntry::Compaction(_))))
            .count();
        if compaction_count > 0 {
            let times = if compaction_count == 1 {
                JsString::from("1 time")
            } else {
                js_format!("{} times", compaction_count)
            };
            self.show_status(&js_format!("Session compacted {}", times));
        }
    }

    /// `renderProjectTrustWarningIfNeeded`.
    fn render_project_trust_warning_if_needed(&self) {
        if self.settings(|settings| settings.is_project_trusted())
            || !crate::core::trust_manager::has_trust_requiring_project_resources(&self.cwd())
                .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()))
        {
            return;
        }
        if !self.chat_container.borrow().children().is_empty() {
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        }
        let message = js_format!(
            "This project is not trusted. Project {} resources and packages are ignored. Use /trust to save a trust decision, then restart pi.",
            crate::config::config_dir_name()
        );
        self.chat_container.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Warning, &message)),
            1,
            0,
        )));
    }

    /// `renderSessionEntries`: custom entries render through their registered
    /// renderer; every other entry yields its context messages.
    pub fn render_session_entries(&self, entries: &[SessionEntry]) {
        self.render_session_entries_with_cwd(entries, None, false);
    }

    /// `renderSessionEntries` with `sourceCwd` and `populateHistory` (user
    /// messages are added to the editor history; only the initial render sets it).
    fn render_session_entries_with_cwd(
        &self,
        entries: &[SessionEntry],
        source_cwd: Option<&JsString>,
        populate_history: bool,
    ) {
        let live_pending_tools = std::mem::take(&mut *self.pending_tools.borrow_mut());
        let session_id = self.session().session_manager().get_session_id().to_owned();
        let mut duplicate_turn_assistant_messages = self.interaction.duplicate_turn_assistant_messages.borrow().clone();
        let tool_cwd = source_cwd.cloned().unwrap_or_else(|| self.cwd());
        let mut rendered_pending_tools = PendingToolComponents::new();
        for entry in entries {
            if let Some(KnownSessionEntry::Custom(custom)) = entry.known().as_deref() {
                self.add_custom_entry_to_chat(custom);
                continue;
            }
            for message in crate::core::session_manager::session_entry_to_context_messages(entry) {
                if Self::take_marked_duplicate_turn_assistant(
                    &message,
                    &session_id,
                    &mut duplicate_turn_assistant_messages,
                ) {
                    continue;
                }
                self.render_session_message(
                    message,
                    &mut rendered_pending_tools,
                    &live_pending_tools,
                    &tool_cwd,
                    populate_history,
                );
            }
        }
        for (tool_call_id, tool) in rendered_pending_tools {
            if let Some(started_at) = self.get_pending_tool_started_at(&tool_call_id) {
                tool.borrow_mut().mark_execution_started(
                    started_at,
                    ToolExecutionStartOptions {
                        show_live_elapsed: true,
                    },
                );
            }
            self.pending_tools.borrow_mut().insert(tool_call_id, tool);
        }
        self.ui.request_render();
    }

    fn take_marked_duplicate_turn_assistant(
        message: &AgentMessage,
        session_id: &JsString,
        marked_messages: &mut Vec<(JsString, pi_ai::types::AssistantMessage)>,
    ) -> bool {
        let AgentMessage::Assistant(assistant) = message else {
            return false;
        };
        let Some(index) = marked_messages.iter().position(|(marked_session_id, duplicate)| {
            marked_session_id == session_id && duplicate == assistant.as_ref()
        }) else {
            return false;
        };
        marked_messages.remove(index);
        true
    }

    /// `renderSessionItems` message branch.
    fn render_session_message(
        &self,
        message: AgentMessage,
        rendered_pending_tools: &mut PendingToolComponents,
        live_pending_tools: &PendingToolComponents,
        tool_cwd: &JsString,
        populate_history: bool,
    ) {
        match &message {
            AgentMessage::Assistant(assistant) => {
                self.add_message_to_chat(&message, false);
                for content in &assistant.content {
                    let pi_ai::types::AssistantContent::ToolCall(call) = content else {
                        continue;
                    };
                    let tool_call_id: JsString = call.id.clone().into();
                    let tool = live_pending_tools.get(&tool_call_id).cloned().unwrap_or_else(|| {
                        self.create_tool_component(
                            &call.name,
                            &call.id,
                            JsValue::Object(call.arguments.clone()),
                            tool_cwd,
                        )
                    });
                    tool.borrow_mut().set_expanded(self.tool_output_expanded.get());
                    self.chat_container.borrow_mut().add_child(tool.clone());
                    if matches!(
                        assistant.stop_reason,
                        pi_ai::types::StopReason::Aborted | pi_ai::types::StopReason::Error
                    ) {
                        let error_message = if assistant.stop_reason == pi_ai::types::StopReason::Aborted {
                            format_aborted_message(self.session().retry_attempt())
                        } else {
                            assistant
                                .error_message
                                .clone()
                                .filter(|error| !error.is_empty())
                                .unwrap_or_else(|| JsString::from("Error"))
                        };
                        tool.borrow_mut().update_result(
                            ToolExecutionResult {
                                content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                                    error_message,
                                ))],
                                details: None,
                                is_error: true,
                            },
                            false,
                            Some(assistant.timestamp),
                        );
                    } else {
                        rendered_pending_tools.insert(tool_call_id, tool);
                    }
                }
            }
            AgentMessage::ToolResult(result) => {
                let Some(tool) = rendered_pending_tools.shift_remove(&result.tool_call_id) else {
                    return;
                };
                let timing = self
                    .interaction
                    .completed_tool_timings
                    .borrow()
                    .get(&result.tool_call_id)
                    .copied();
                let mut tool = tool.borrow_mut();
                if let Some((started_at, _)) = timing {
                    tool.mark_execution_started(started_at, ToolExecutionStartOptions::default());
                }
                tool.update_result(
                    ToolExecutionResult {
                        content: result.content.clone(),
                        details: result.details.clone(),
                        is_error: result.is_error,
                    },
                    false,
                    Some(timing.map_or(result.timestamp, |(_, finished_at)| finished_at)),
                );
            }
            _ => self.add_message_to_chat(&message, populate_history),
        }
    }

    /// `getPendingToolStartedAt`.
    fn get_pending_tool_started_at(&self, tool_call_id: impl Into<JsString>) -> Option<f64> {
        let tool_call_id = tool_call_id.into();
        let Some(store) = self.multi_agent_store.as_ref() else {
            return self
                .interaction
                .executing_tool_started_at
                .borrow()
                .get(&tool_call_id)
                .copied();
        };
        let Some(selected_agent_id) = store.get_selected_agent_id() else {
            return self
                .interaction
                .executing_tool_started_at
                .borrow()
                .get(&tool_call_id)
                .copied();
        };
        let activity = store.get_agent(&selected_agent_id)?.current_activity?;
        match activity {
            crate::core::multi_agent_store::AgentCurrentActivity::Tool {
                started_at,
                tool_call_id: activity_tool_call_id,
                ..
            } if activity_tool_call_id == tool_call_id => {
                let started_at = pi_js_compat::date::date_parse_utf16(started_at.units());
                (!started_at.is_nan()).then_some(started_at)
            }
            _ => None,
        }
    }

    /// `addCustomEntryToChat`.
    fn add_custom_entry_to_chat(&self, entry: &crate::core::session_manager::CustomEntry) -> bool {
        let Some(renderer) = self.session().extension_runner().get_entry_renderer(&entry.custom_type) else {
            return false;
        };
        let component_slot = Rc::new(RefCell::new(None::<std::rc::Weak<RefCell<dyn Component>>>));
        let request_slot = Rc::clone(&component_slot);
        let chat = Rc::downgrade(&self.chat_container);
        let mut component_value = CustomEntryComponent::new(
            entry.clone(),
            renderer,
            crate::modes::interactive::components::custom_entry::CustomEntryComponentOptions {
                session_id: self.session().session_manager().get_session_id().to_owned(),
                request_render: Rc::new(move || {
                    let Some(child) = request_slot.borrow().as_ref().and_then(std::rc::Weak::upgrade) else {
                        return Ok(false);
                    };
                    let Some(chat) = chat.upgrade() else {
                        return Ok(false);
                    };
                    chat.borrow_mut().request_child_render(&child)
                }),
            },
        );
        component_value.set_expanded(self.tool_output_expanded.get());
        if !component_value.has_content() {
            component_value.dispose();
            return false;
        }
        let component_ref = component(component_value);
        *component_slot.borrow_mut() = Some(Rc::downgrade(&component_ref));
        self.chat_container
            .borrow_mut()
            .track_scoped_child(Rc::clone(&component_ref));
        if let Some(streaming) = self.interaction.streaming_component.borrow().as_ref() {
            let mut chat = self.chat_container.borrow_mut();
            if let Some(index) = chat.children().iter().position(|child| Rc::ptr_eq(child, streaming)) {
                chat.insert_child(index, component_ref);
                return true;
            }
        }
        self.chat_container.borrow_mut().add_child(component_ref);
        true
    }

    fn show_loaded_resources(&self, force: bool, show_diagnostics_when_quiet: bool) -> ResourceDisplayResult<()> {
        self.loaded_resources_container.borrow_mut().clear();
        let quiet = self.settings(|settings| settings.get_quiet_startup());
        let show_listing = force || self.options.verbose || !quiet;
        let show_diagnostics = show_listing || show_diagnostics_when_quiet;
        if !show_listing && !show_diagnostics {
            return Ok(());
        }

        let session = self.session();
        let loader = session.resource_loader();
        let skills = loader.get_skills();
        let prompts = loader.get_prompts();
        let themes = loader.get_themes();
        let extensions = loader.get_extensions();
        let active_tools: Vec<JsString> = session
            .get_active_tool_names()
            .into_iter()
            .map(JsString::from)
            .collect();
        let extension_runner = session.extension_runner();
        drop(session);

        let mut source_infos: HashMap<JsString, SourceInfo> = HashMap::new();
        for extension in &extensions.extensions {
            let registration = extension.read();
            source_infos.insert(registration.path.clone(), registration.source_info.clone());
        }
        for skill in &skills.skills {
            source_infos.insert(skill.file_path.clone(), skill.source_info.clone());
        }
        for prompt in &prompts.prompts {
            source_infos.insert(prompt.file_path.clone(), prompt.source_info.clone());
        }
        for theme in &themes.themes {
            if let (Some(source_path), Some(source_info)) = (loaded_theme_source_path(theme), &theme.source_info) {
                source_infos.insert(source_path.clone(), source_info.clone());
            }
        }

        let expanded = self.startup_expansion_state();
        let cwd = self.cwd();

        if show_listing {
            let agents_files = loader.get_agents_files();
            let rules_files = loader.get_rules_files();
            self.show_context_and_rule_sections(&agents_files, &rules_files, &cwd, expanded)?;
            if !active_tools.is_empty() {
                let tool_list = format_compact_list(&active_tools, true);
                self.add_loaded_section("Tools", tool_list.clone(), tool_list, expanded);
            }
            self.show_skill_section(&skills, expanded)?;
            let prompt_templates = self.session().prompt_templates();
            self.show_prompt_section(&prompt_templates, expanded)?;
            self.show_extension_section(&extensions, expanded)?;
            self.show_theme_section(&themes, expanded)?;
        }

        if show_diagnostics {
            for (label, diagnostics) in [
                ("Skill conflicts", &skills.diagnostics),
                ("Prompt conflicts", &prompts.diagnostics),
            ] {
                self.append_resource_diagnostics(label, diagnostics, &source_infos)?;
            }

            let mut extension_diagnostics: Vec<ResourceDiagnostic> = extensions
                .errors
                .iter()
                .map(|error| ResourceDiagnostic {
                    diagnostic_type: ResourceDiagnosticType::Error,
                    message: error.error.clone(),
                    path: Some(error.path.clone()),
                    collision: None,
                })
                .collect();
            extension_diagnostics.extend(extension_runner.get_command_diagnostics());
            extension_diagnostics.extend(get_builtin_command_conflict_diagnostics(
                extension_runner.get_registered_commands(),
            ));
            extension_diagnostics.extend(extension_runner.get_shortcut_diagnostics());
            self.append_resource_diagnostics("Extension issues", &extension_diagnostics, &source_infos)?;
            self.append_resource_diagnostics("Theme conflicts", &themes.diagnostics, &source_infos)?;
        }
        self.ui.request_render();
        Ok(())
    }

    fn show_context_and_rule_sections(
        &self,
        agents_files: &crate::core::resource_loader::LoadedAgentsFiles,
        rules_files: &crate::core::resource_loader::LoadedRulesFiles,
        cwd: &JsString,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        let context_files = &agents_files.agents_files;

        if !context_files.is_empty() || !rules_files.rules_files.is_empty() {
            self.loaded_resources_container
                .borrow_mut()
                .add_child(component(Spacer::new(1)));
        }
        if !context_files.is_empty() {
            let expanded_items = context_files
                .iter()
                .map(|file| {
                    let display = format_display_path(&file.path)?;
                    Ok(with_theme(|theme| {
                        theme.fg(ThemeColor::Dim, &js_format!("  {}", display))
                    }))
                })
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            let expanded_body = JsString::join(expanded_items, "\n");
            let compact_items = context_files
                .iter()
                .map(|file| format_context_path(&file.path, cwd))
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            self.add_loaded_section(
                "Context",
                format_compact_list(&compact_items, false),
                expanded_body,
                expanded,
            );
        }
        if !rules_files.rules_files.is_empty() {
            let expanded_items = rules_files
                .rules_files
                .iter()
                .map(|file| {
                    let display = format_display_path(&file.path)?;
                    Ok(with_theme(|theme| {
                        theme.fg(ThemeColor::Dim, &js_format!("  {}", display))
                    }))
                })
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            let expanded_body = JsString::join(expanded_items, "\n");
            let compact_items = rules_files
                .rules_files
                .iter()
                .map(|file| format_display_path(&file.path))
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            self.add_loaded_section(
                "User Rules",
                format_compact_list(&compact_items, false),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    fn show_skill_section(
        &self,
        skills: &crate::core::resource_loader::LoadedSkills,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        if !skills.skills.is_empty() {
            let groups = build_scope_groups(skills.skills.iter().map(|skill| ScopeGroupItem {
                path: skill.file_path.clone(),
                source_info: Some(skill.source_info.clone()),
            }));
            let expanded_body = format_scope_groups(
                &groups,
                |item| format_display_path(&item.path),
                |item, _source| get_short_path(&item.path, item.source_info.as_ref()),
            )?;
            let compact_items = skills.skills.iter().map(|skill| skill.name.clone()).collect::<Vec<_>>();
            self.add_loaded_section(
                "Skills",
                format_compact_list(&compact_items, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    fn show_prompt_section(
        &self,
        prompt_templates: &[crate::core::prompt_templates::PromptTemplate],
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        if !prompt_templates.is_empty() {
            let groups = build_scope_groups(prompt_templates.iter().map(|template| ScopeGroupItem {
                path: template.file_path.clone(),
                source_info: Some(template.source_info.clone()),
            }));
            let by_path: HashMap<&JsString, &JsString> = prompt_templates
                .iter()
                .map(|template| (&template.file_path, &template.name))
                .collect();
            let expanded_body = format_scope_groups(
                &groups,
                |item| match by_path.get(&item.path) {
                    Some(name) => Ok(js_format!("/{}", name)),
                    None => format_display_path(&item.path),
                },
                |item, _source| match by_path.get(&item.path) {
                    Some(name) => Ok(js_format!("/{}", name)),
                    None => format_display_path(&item.path),
                },
            )?;
            let compact_items = prompt_templates
                .iter()
                .map(|template| js_format!("/{}", template.name))
                .collect::<Vec<_>>();
            self.add_loaded_section(
                "Prompts",
                format_compact_list(&compact_items, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    fn show_extension_section(
        &self,
        extensions: &crate::core::extensions::LoadExtensionsResult,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        let listed_extensions: Vec<(JsString, Option<SourceInfo>)> = extensions
            .extensions
            .iter()
            .filter(|extension| extension.read().hidden != Some(true))
            .map(|extension| {
                let registration = extension.read();
                (registration.path.clone(), Some(registration.source_info.clone()))
            })
            .collect();
        if !listed_extensions.is_empty() {
            let groups = build_scope_groups(listed_extensions.iter().map(|(path, source_info)| ScopeGroupItem {
                path: path.clone(),
                source_info: source_info.clone(),
            }));
            let expanded_body = format_scope_groups(
                &groups,
                |item| format_extension_display_path(&item.path),
                |item, _source| format_extension_display_path(&get_short_path(&item.path, item.source_info.as_ref())?),
            )?;
            let compact_labels = get_compact_extension_labels(&listed_extensions)?;
            self.add_loaded_section(
                "Extensions",
                format_compact_list(&compact_labels, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    fn show_theme_section(
        &self,
        themes: &crate::core::resource_loader::LoadedThemes,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        let custom_themes: Vec<_> = themes
            .themes
            .iter()
            .filter_map(|theme| loaded_theme_source_path(theme).map(|path| (path, theme)))
            .collect();
        if !custom_themes.is_empty() {
            let groups = build_scope_groups(custom_themes.iter().map(|&(path, theme)| ScopeGroupItem {
                path: path.clone(),
                source_info: theme.source_info.clone(),
            }));
            let expanded_body = format_scope_groups(
                &groups,
                |item| format_display_path(&item.path),
                |item, _source| get_short_path(&item.path, item.source_info.as_ref()),
            )?;
            let compact_items = custom_themes
                .into_iter()
                .map(|(path, theme)| match &theme.name {
                    Some(name) => Ok(name.clone()),
                    None => get_compact_path_label(path, theme.source_info.as_ref()),
                })
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            self.add_loaded_section(
                "Themes",
                format_compact_list(&compact_items, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    fn append_resource_diagnostics(
        &self,
        label: &str,
        diagnostics: &[ResourceDiagnostic],
        source_infos: &HashMap<JsString, SourceInfo>,
    ) -> ResourceDisplayResult<()> {
        if diagnostics.is_empty() {
            return Ok(());
        }
        let body = format_diagnostics(diagnostics, source_infos)?;
        let header = with_theme(|theme| theme.fg(ThemeColor::Warning, js_format!("[{}]", label)));
        let mut resources = self.loaded_resources_container.borrow_mut();
        resources.add_child(component(Text::new(js_format!("{}\n{}", header, body), 0, 0)));
        resources.add_child(component(Spacer::new(1)));
        Ok(())
    }

    fn add_loaded_section(
        &self,
        name: &'static str,
        collapsed_body: JsString,
        expanded_body: JsString,
        expanded: bool,
    ) {
        // Frozen getters rebuild the header from the live theme on every expansion toggle.
        let section_text = move |body: JsString| move || js_format!("{}\n{}", section_header(name), body);
        let section = ExpandableText::new(
            section_text(collapsed_body),
            section_text(expanded_body),
            expanded,
            0,
            0,
        );
        self.loaded_resources_container
            .borrow_mut()
            .add_child(component(section));
        self.loaded_resources_container
            .borrow_mut()
            .add_child(component(Spacer::new(1)));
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

    /// `getAutocompleteSourceTag`.
    fn get_autocomplete_source_tag(&self, source_info: Option<&SourceInfo>) -> Option<JsString> {
        let source_info = source_info?;
        let scope_prefix = match source_info.scope {
            SourceScope::User => "u",
            SourceScope::Project => "p",
            SourceScope::Temporary => "t",
        };
        let source = source_info.source.trim();
        if ["auto", "local", "cli"].iter().any(|tag| source == *tag) {
            return Some((scope_prefix.to_owned()).into());
        }
        if source.starts_with("npm:") {
            return Some(js_format!("{}:{}", scope_prefix, source));
        }
        if let Some(git_source) = parse_git_url(&source) {
            let reference = git_source
                .reference
                .map(|reference| js_format!("@{}", reference))
                .unwrap_or_default();
            return Some(js_format!(
                "{}:git:{}/{}{}",
                scope_prefix,
                git_source.host,
                git_source.path,
                reference
            ));
        }
        Some((scope_prefix.to_owned()).into())
    }

    /// `prefixAutocompleteDescription`.
    fn prefix_autocomplete_description(
        &self,
        description: Option<&JsString>,
        source_info: Option<&SourceInfo>,
    ) -> Option<JsString> {
        let Some(tag) = self.get_autocomplete_source_tag(source_info) else {
            return description.cloned();
        };
        Some(match description {
            Some(description) => js_format!("[{}] {}", tag, description),
            None => js_format!("[{}]", tag),
        })
    }

    /// `createBaseAutocompleteProvider`.
    fn create_base_autocomplete_provider(&self) -> Rc<dyn AutocompleteProvider> {
        let mut commands: Vec<CommandEntry> = Vec::new();
        let builtin_commands = crate::core::slash_commands::builtin_slash_commands();
        let builtin_names: HashSet<JsString> = builtin_commands
            .iter()
            .map(|command| JsString::from(command.name))
            .collect();
        for command in builtin_commands {
            let mut slash = SlashCommand::new(command.name);
            slash.description = Some(command.description);
            slash.argument_hint = command.argument_hint.map(JsString::from);
            if command.name == "cd" {
                slash.argument_hint = Some(JsString::from("<path>"));
                let cwd = self.cwd();
                slash.get_argument_completions = Some(Box::new(move |prefix: &JsString| {
                    Some(get_directory_completions(prefix, &cwd))
                }));
            }
            if command.name == "model" {
                let session = self.session();
                slash.get_argument_completions = Some(Box::new(move |prefix: &JsString| {
                    let scoped = session.scoped_models();
                    let models = list_selectable_models(session.model_registry(), &scoped)
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_native_uncaught(error));
                    model_argument_completions(&models, prefix)
                }));
            }
            commands.push(CommandEntry::Command(slash));
        }

        let extension_commands: Vec<_> = self
            .session()
            .extension_runner()
            .get_registered_commands()
            .into_iter()
            .filter(|command| !builtin_names.contains(&command.invocation_name))
            .collect();
        let mut taken_command_names = builtin_names;
        taken_command_names.extend(extension_commands.iter().map(|command| command.invocation_name.clone()));
        let templates = self.session().prompt_templates();
        for template in templates
            .into_iter()
            .filter(|template| !taken_command_names.contains(&template.name))
        {
            let mut slash = SlashCommand::new(&template.name);
            slash.description =
                self.prefix_autocomplete_description(Some(&template.description), Some(&template.source_info));
            slash.argument_hint = template.argument_hint.clone();
            commands.push(CommandEntry::Command(slash));
        }

        for command in extension_commands {
            let mut slash = SlashCommand::new(&command.invocation_name);
            slash.description =
                self.prefix_autocomplete_description(command.description.as_ref(), Some(&command.source_info));
            if let Some(completions) = command.get_argument_completions.clone() {
                slash.get_argument_completions = Some(Box::new(move |prefix: &JsString| {
                    completions(prefix)
                        .and_then(|items| {
                            items
                                .map(|items| {
                                    items
                                        .into_iter()
                                        .map(|item| {
                                            autocomplete_item_from_value(&item)
                                                .ok_or_else(|| JsString::from("Invalid extension argument completion"))
                                        })
                                        .collect::<Result<Vec<_>, _>>()
                                })
                                .transpose()
                        })
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error))
                }));
            }
            commands.push(CommandEntry::Command(slash));
        }

        if self.settings(|settings| settings.get_enable_skill_commands()) {
            let skills = self.session().resource_loader().get_skills();
            for skill in skills.skills {
                let mut slash = SlashCommand::new(js_format!("skill:{}", skill.name));
                slash.description =
                    self.prefix_autocomplete_description(Some(&skill.description), Some(&skill.source_info));
                commands.push(CommandEntry::Command(slash));
            }
        }

        Rc::new(CombinedAutocompleteProvider::new(
            commands,
            self.cwd(),
            self.fd_path.borrow().clone(),
        ))
    }

    /// `setupAutocompleteProvider`.
    fn setup_autocomplete_provider(&self) {
        let mut provider = self.create_base_autocomplete_provider();
        for factory in self.autocomplete_provider_wrappers.borrow().iter() {
            provider = factory(Rc::clone(&provider));
        }
        *self.autocomplete_provider.borrow_mut() = Some(Rc::clone(&provider));
        self.default_editor
            .borrow_mut()
            .set_autocomplete_provider(Rc::clone(&provider));
        let current = self.editor();
        let is_default = Rc::ptr_eq(
            &current,
            &(self.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>),
        );
        if !is_default {
            current.borrow_mut().set_autocomplete_provider(provider);
        }
    }

    /// `setCustomEditorComponent`.
    fn set_custom_editor_component(&self, factory: Option<ExtensionEditorFactory>) -> Result<(), CallbackError> {
        *self.editor_component_factory.borrow_mut() = factory.clone();

        let current_text = self.editor().borrow().get_expanded_text()?;
        let dialog_open = !self.extension_editor_dialogs.borrow().is_empty();
        crate::modes::interactive::working_editor::clear_working_editor(&mut *self.editor().borrow_mut());
        if !dialog_open {
            self.editor_container.borrow_mut().clear();
        }

        let next_editor: Rc<RefCell<dyn EditorComponent>> = match factory {
            Some(factory) => {
                let new_editor = factory(
                    self.new_extension_ui_tui(),
                    crate::modes::interactive::theme::get_editor_theme(),
                    self.keybindings.clone(),
                );
                {
                    let mut default_editor = self.default_editor.borrow_mut();
                    let on_submit = default_editor.editor_mut().on_submit.clone();
                    let on_change = default_editor.editor_mut().on_change.clone();
                    let border_color = default_editor.get_border_color();
                    let padding_x = default_editor.get_padding_x();
                    let autocomplete_max_visible = default_editor.get_autocomplete_max_visible();
                    let on_escape = default_editor.on_escape.clone();
                    let on_ctrl_d = default_editor.on_ctrl_d.clone();
                    let on_paste_image = default_editor.on_paste_image.clone();
                    let action_handlers = default_editor.action_handlers.clone();
                    drop(default_editor);

                    let mut editor = new_editor.borrow_mut();
                    editor.set_text(&current_text)?;
                    editor.set_border_color(border_color);
                    editor.set_padding_x(padding_x);
                    editor.set_autocomplete_max_visible(autocomplete_max_visible);
                    if let Some(provider) = self.autocomplete_provider.borrow().clone() {
                        editor.set_autocomplete_provider(provider);
                    }
                    if let Some(custom) = editor.as_any_mut().and_then(|any| any.downcast_mut::<CustomEditor>()) {
                        custom.editor_mut().on_submit = on_submit;
                        custom.editor_mut().on_change = on_change;
                        if custom.on_escape.is_none() {
                            custom.on_escape = on_escape;
                        }
                        if custom.on_ctrl_d.is_none() {
                            custom.on_ctrl_d = on_ctrl_d;
                        }
                        if custom.on_paste_image.is_none() {
                            custom.on_paste_image = on_paste_image;
                        }
                        if custom.on_extension_shortcut.is_none() {
                            let default_editor = Rc::clone(&self.default_editor);
                            custom.on_extension_shortcut = Some(Rc::new(move |data| {
                                let shortcut = default_editor.borrow().on_extension_shortcut.clone();
                                shortcut.is_some_and(|shortcut| shortcut(data))
                            }));
                        }
                        for (action, handler) in action_handlers {
                            custom.action_handlers.insert(action, handler);
                        }
                    }
                }
                new_editor
            }
            None => {
                self.default_editor.borrow_mut().set_text(&current_text);
                self.default_editor.clone()
            }
        };

        let handle: ComponentRef = component(AnyEditorHandle(Rc::clone(&next_editor)));
        *self.editor.borrow_mut() = next_editor;
        *self.editor_handle.borrow_mut() = Rc::clone(&handle);
        if dialog_open {
            let mode_id = self.ui_id.get();
            *self.interaction.restore_extension_editor_slot.borrow_mut() = Some(Rc::new(move || {
                with_mode(mode_id, |mode| mode.restore_editor());
            }));
        } else {
            self.editor_container.borrow_mut().add_child(Rc::clone(&handle));
            self.ui.set_focus(Some(handle));
        }
        self.update_editor_border_color();
        self.sync_working_editor_state();
        self.ui.request_render();
        Ok(())
    }

    fn update_editor_border_color(&self) {
        let editor = self.editor();
        let Ok(mut editor) = editor.try_borrow_mut() else {
            self.actions.borrow_mut().push_back(ModeAction::RefreshEditorBorder);
            return;
        };
        let color = if self.is_bash_mode.get() {
            ThemeColor::BashMode
        } else {
            crate::modes::interactive::theme::thinking_border_theme_color(self.session().thinking_level())
        };
        let style: pi_tui::components::text::StyleFn =
            Rc::new(move |text: &JsString| with_theme(|theme| theme.fg(color, text)));
        editor.set_border_color(style);
        self.ui.request_render();
    }

    fn render_widgets(&self) {
        self.render_widget_container(
            &self.widget_container_above,
            &self.interaction.extension_widgets_above.borrow(),
            true,
            true,
        );
        if let Some(store) = self.multi_agent_store.as_ref()
            && crate::modes::interactive::theme::current_theme_if_initialized().is_some()
        {
            self.widget_container_above
                .borrow_mut()
                .add_child(component(AgentSelectionBannerComponent::new(Some(Arc::clone(store)))));
        }
        self.render_widget_container(
            &self.widget_container_below,
            &self.interaction.extension_widgets_below.borrow(),
            false,
            false,
        );
    }

    fn render_widget_container(
        &self,
        container: &Rc<RefCell<Container>>,
        widgets: &IndexMap<JsString, ExtensionWidget>,
        spacer_when_empty: bool,
        leading_spacer: bool,
    ) {
        let mut container = container.borrow_mut();
        container.clear();
        if widgets.is_empty() {
            if spacer_when_empty {
                container.add_child(component(Spacer::new(1)));
            }
            return;
        }
        if leading_spacer {
            container.add_child(component(Spacer::new(1)));
        }
        for widget in widgets.values() {
            match widget {
                ExtensionWidget::Lines(lines) => {
                    let children = lines
                        .iter()
                        .map(|line| component(Text::new(line.clone(), 1, 0)))
                        .collect();
                    container.add_child(component(Container::with_children(children)));
                }
                ExtensionWidget::Component(widget) => container.add_child(Rc::clone(widget)),
            }
        }
    }

    fn request_extension_component_render(&self, identity: usize) -> Result<(), CallbackError> {
        let above = self.interaction.extension_widgets_above.borrow();
        let below = self.interaction.extension_widgets_below.borrow();
        let target = above.values().chain(below.values()).find_map(|widget| {
            let ExtensionWidget::Component(component) = widget else {
                return None;
            };
            let mut widget = component.borrow_mut();
            let adapter = widget.as_any_mut()?.downcast_mut::<ExtensionComponentAdapter>()?;
            (adapter.inner.render_identity() == identity).then(|| Rc::clone(component))
        });
        if let Some(target) = target {
            self.ui.request_component_render(&target)?;
        } else {
            self.ui.request_render();
        }
        Ok(())
    }

    fn remove_extension_widget(&self, key: &JsString) {
        for widgets in [
            &self.interaction.extension_widgets_above,
            &self.interaction.extension_widgets_below,
        ] {
            let component = match widgets.borrow().get(key) {
                Some(ExtensionWidget::Component(component)) => Some(Rc::clone(component)),
                _ => None,
            };
            if let Some(component) = component {
                component.borrow_mut().dispose();
            }
            widgets.borrow_mut().shift_remove(key);
        }
    }

    fn add_extension_widget(&self, key: &JsString, content: Option<ExtensionWidget>, placement: WidgetPlacement) {
        self.remove_extension_widget(key);
        let Some(content) = content else {
            self.render_widgets();
            self.ui.request_render();
            return;
        };
        let widgets = match placement {
            WidgetPlacement::AboveEditor => &self.interaction.extension_widgets_above,
            WidgetPlacement::BelowEditor => &self.interaction.extension_widgets_below,
        };
        widgets.borrow_mut().insert(key.to_owned(), content);
        self.render_widgets();
        self.ui.request_render();
    }

    fn string_widget_lines(content: &[JsString]) -> Vec<JsString> {
        let mut lines: Vec<JsString> = content.iter().take(MAX_WIDGET_LINES).cloned().collect();
        if content.len() > MAX_WIDGET_LINES {
            lines.push(with_theme(|theme| {
                theme.fg(ThemeColor::Muted, "... (widget truncated)")
            }));
        }
        lines
    }

    fn clear_extension_widgets(&self) {
        for widgets in [
            &self.interaction.extension_widgets_above,
            &self.interaction.extension_widgets_below,
        ] {
            let components: Vec<_> = widgets
                .borrow()
                .values()
                .filter_map(|widget| match widget {
                    ExtensionWidget::Component(component) => Some(Rc::clone(component)),
                    ExtensionWidget::Lines(_) => None,
                })
                .collect();
            for component in components {
                component.borrow_mut().dispose();
            }
        }
        self.interaction.extension_widgets_above.borrow_mut().clear();
        self.interaction.extension_widgets_below.borrow_mut().clear();
        self.render_widgets();
    }

    fn get_all_queued_messages(&self, visible_only: bool) -> (Vec<JsString>, Vec<JsString>) {
        use crate::modes::interactive::coordination_visibility::is_coordination_preview;
        let hide = visible_only && self.settings(|settings| settings.get_hide_coordination_messages());
        let session = self.session();
        let (mut steering, mut follow_up) = if hide {
            let queued = session.get_queued_message_previews();
            let visible = |messages: Vec<crate::core::agent_session::QueuedMessagePreview>| {
                messages
                    .into_iter()
                    .filter(|message| !is_coordination_preview(message))
                    .map(|message| message.text)
                    .collect::<Vec<_>>()
            };
            (visible(queued.steering), visible(queued.follow_up))
        } else {
            (session.get_steering_messages(), session.get_follow_up_messages())
        };
        for message in self.compaction_queued_messages.borrow().iter() {
            if message.mode == "steer" {
                steering.push(message.text.clone());
            } else if message.mode == "followUp" {
                follow_up.push(message.text.clone());
            }
        }
        (steering, follow_up)
    }

    fn update_pending_messages_display(&self) {
        use crate::modes::interactive::components::keybinding_hints::key_display_text;
        use pi_tui::TruncatedText;
        let (steering, follow_up) = self.get_all_queued_messages(true);
        let mut container = self.pending_messages_container.borrow_mut();
        container.clear();
        // User bash output shown while the agent works lives here until it moves to the chat.
        for bash in self.pending_bash_components.borrow().iter() {
            container.add_child(Rc::clone(bash));
        }
        if steering.is_empty() && follow_up.is_empty() {
            return;
        }
        container.add_child(component(Spacer::new(1)));
        for message in steering {
            let text = with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("Steering: {}", message)));
            container.add_child(component(TruncatedText::new(text, 1, 0)));
        }
        for message in follow_up {
            let text = with_theme(|theme| theme.fg(ThemeColor::Dim, format_follow_up_preview(&message)));
            container.add_child(component(TruncatedText::new(text, 1, 0)));
        }
        let hint = key_display_text("app.message.dequeue");
        let text = with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("↳ {} to edit all queued messages", hint)));
        container.add_child(component(TruncatedText::new(text, 1, 0)));
    }

    /// `addRenderedMessageToEditorHistory`: the default editor skips persistence
    /// (the prompt is already in the control DB); custom editors use `addToHistory`.
    fn add_rendered_message_to_editor_history(
        &self,
        text: &JsString,
    ) -> Result<(), pi_tui::editor_component::EditorHistoryError> {
        let editor = self.editor();
        let default_editor: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if Rc::ptr_eq(&editor, &default_editor) {
            self.default_editor
                .borrow_mut()
                .add_to_history_without_persistence(text);
            return Ok(());
        }
        editor.borrow_mut().add_to_history(text)
    }

    fn add_submitted_text_to_history(&self, text: &JsString) -> Result<(), CallbackError> {
        if is_skill_invocation(text, &self.session().prompt_templates()) {
            return Ok(());
        }
        self.editor()
            .borrow_mut()
            .add_to_history(text)
            .map_err(|error| CallbackError::new(error.message))
    }

    fn clear_editor(&self) -> Result<(), CallbackError> {
        self.editor().borrow_mut().set_text(&JsString::from(""))?;
        self.ui.request_render();
        Ok(())
    }

    fn set_tools_expanded(&self, expanded: bool) -> Result<(), CallbackError> {
        self.tool_output_expanded.set(expanded);
        self.expand_active_header()?;
        let resources = self.loaded_resources_container.borrow().children().to_vec();
        let chat = self.chat_container.borrow().children().to_vec();
        let pending = self.pending_messages_container.borrow().children().to_vec();
        for child in resources.iter().chain(&chat).chain(&pending) {
            expand_component(child, expanded);
        }
        self.ui.request_render();
        Ok(())
    }

    fn toggle_tool_output_expansion(&self) -> Result<(), CallbackError> {
        self.set_tools_expanded(!self.tool_output_expanded.get())
    }

    fn detach_running_tool(&self) -> Result<bool, CallbackError> {
        // Frozen interactive-mode.ts:3795-3804 has no local callback-error catch.
        let session = self.session();
        if !session.has_detachable_tool() {
            return Ok(false);
        }
        if !session.detach_running_tool()? {
            return Ok(false);
        }
        self.show_status("Detached tool to background job");
        Ok(true)
    }

    fn toggle_thinking_block_visibility(&self) {
        let hidden = !self.interaction.hide_thinking_block.get();
        self.set_thinking_block_hidden(hidden);
        self.show_status(&js_format!(
            "Thinking blocks: {}",
            if hidden { "hidden" } else { "visible" }
        ));
    }

    fn set_thinking_block_hidden(&self, hidden: bool) {
        self.interaction.hide_thinking_block.set(hidden);
        self.settings_mut(|settings| settings.set_hide_thinking_block(hidden));
        self.chat_container.borrow_mut().clear();
        self.rebuild_chat_from_messages();
        let streaming = self.interaction.streaming_component.borrow().clone();
        let message = self.interaction.streaming_message.borrow().clone();
        if let (Some(streaming), Some(message)) = (streaming, message) {
            self.clear_transcript_tail();
            if let Some(component) = streaming
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component.set_hide_thinking_block(hidden);
                component.update_content(message);
            }
            self.transcript_tail_container.borrow_mut().add_child(streaming);
        }
    }

    fn cycle_thinking_level(&self) {
        let target = match self.resolve_viewed_session_target() {
            Ok(target) => target,
            Err(error) => {
                self.show_error(error.message);
                return;
            }
        };
        let level = match target.cycle_thinking_level().map_err(CallbackError::from) {
            Ok(Some(level)) => level,
            Ok(None) => {
                self.show_status("Current model does not support thinking");
                return;
            }
            Err(error) => {
                self.show_error(error.message);
                return;
            }
        };
        if let Err(error) = self.refresh_selected_agent_footer_override() {
            self.show_error(error.message);
            return;
        }
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        self.show_status(&js_format!("Thinking level: {}", level.as_str()));
        self.ui.request_render();
    }

    fn handle_ctrl_c(&self) -> Result<(), CallbackError> {
        let now = js_now_millis();
        if now - self.interaction.last_sigint_time.get() < 500.0 {
            self.actions.borrow_mut().push_back(ModeAction::Shutdown);
        } else {
            self.clear_editor()?;
            self.interaction.last_sigint_time.set(now);
        }
        Ok(())
    }

    fn handle_ctrl_d(&self) -> Result<(), CallbackError> {
        if self.editor().borrow().get_text()?.is_empty() {
            self.actions.borrow_mut().push_back(ModeAction::Shutdown);
        }
        Ok(())
    }

    /// `handleCtrlZ`: restore the terminal and suspend the process group.
    fn handle_ctrl_z(self: &Rc<Self>) {
        self.handle_ctrl_z_for_platform(&std::env::consts::OS.into());
    }

    fn handle_ctrl_z_for_platform(self: &Rc<Self>, platform: &JsString) {
        if platform == "windows" {
            self.show_status("Suspend to background is not supported on Windows");
            return;
        }
        self.suspend_to_background();
    }

    fn suspend_to_background(self: &Rc<Self>) {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};

            let (Ok(sigint), Ok(mut sigcont)) = (signal(SignalKind::interrupt()), signal(SignalKind::from_raw(18)))
            else {
                self.show_error("Could not install suspend signal handlers");
                return;
            };
            let mode = Rc::clone(self);
            tokio::task::spawn_local(async move {
                let _ = sigcont.recv().await;
                drop(sigint);
                mode.ui
                    .start()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                mode.ui.request_render_force();
            });

            self.ui
                .stop()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            // `process.kill(0, "SIGTSTP")`: pid 0 is the caller's process group.
            if let Err(error) = rustix::process::kill_current_process_group(rustix::process::Signal::TSTP) {
                self.show_error(std::io::Error::from(error).to_string());
                self.ui
                    .start()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }
        }
        #[cfg(not(unix))]
        self.show_status("Suspend to background is not supported on Windows");
    }

    /// `handleClipboardImagePaste`: insert image paths only, never clipboard text.
    async fn handle_clipboard_paste(&self) {
        let environment = crate::utils::clipboard_image::ClipboardEnvironment::from_process();
        let native = crate::utils::clipboard_native::clipboard();
        let native = native.as_deref();
        if let Ok(Some(image)) = crate::utils::clipboard_image::read_clipboard_image(&environment, native).await {
            // Frozen interactive-mode.ts:3835-3854 catches clipboard UUID/write errors.
            let Ok(uuid) = pi_ai::utils::random_uuid::random_uuid() else {
                return;
            };
            let extension =
                crate::utils::clipboard_image::extension_for_image_mime_type(&image.mime_type).unwrap_or("png");
            let file_path = node_join(
                pi_js_compat::node_os::tmpdir(),
                js_format!("pi-clipboard-{}.{}", uuid, extension),
            );
            if std::fs::write(encode_node_utf8(&file_path), &image.bytes).is_ok() {
                self.clipboard_temp_files.borrow_mut().track(file_path.clone());
                self.editor().borrow_mut().insert_text_at_cursor(&file_path);
                self.ui.request_render();
            }
        }
    }

    fn handle_editor_escape(&self) -> Result<(), CallbackError> {
        if self.pending_compaction_summary_edit_id.borrow_mut().take().is_some() {
            self.editor().borrow_mut().set_text(&JsString::default())?;
            self.show_status("Compaction summary edit cancelled");
            self.ui.request_render();
            return Ok(());
        }
        if self.cancel_selected_agent_turn() {
            return Ok(());
        }
        let session = self.session();
        if session.cancel_supervisor_review() {
            self.stop_working_loader();
            self.status_container.borrow_mut().clear();
            self.ui.request_render();
            return Ok(());
        }
        if session.is_streaming() {
            if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
                tokio::task::spawn_local(async move {
                    if let Err(error) = mode.cancel_streaming_and_submit_queued_messages().await {
                        mode.show_error(&error.message);
                    }
                });
            }
            return Ok(());
        }
        if session.is_bash_running() {
            session.abort_bash();
            return Ok(());
        }
        if self.is_bash_mode.get() {
            self.editor().borrow_mut().set_text(&JsString::default())?;
            self.is_bash_mode.set(false);
            self.update_editor_border_color();
            return Ok(());
        }
        if self.editor().borrow().get_text()?.trim().is_empty() {
            self.handle_empty_editor_escape();
        }
        Ok(())
    }

    fn handle_empty_editor_escape(&self) {
        use crate::core::settings_manager::DoubleEscapeAction;
        let action = self.settings(|settings| settings.get_double_escape_action());
        if action == DoubleEscapeAction::None {
            return;
        }
        let now = js_now_millis();
        if now - self.interaction.last_escape_time.get() >= 500.0 {
            self.interaction.last_escape_time.set(now);
            return;
        }
        if action == DoubleEscapeAction::Tree {
            self.show_tree_selector(None, Some(TreeFilterMode::UserOnly));
        } else {
            self.show_user_message_selector();
        }
        self.interaction.last_escape_time.set(0.0);
    }

    /// `InteractiveMode.stop`: releases the session subscription and stops the TUI.
    pub fn stop(&self) -> Result<(), CallbackError> {
        if self.settings(|settings| settings.get_show_terminal_progress()) {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
        if let Some(loader) = self.loading_animation.borrow_mut().take() {
            stop_loader(&loader);
            *self.interaction.working_loader_view.borrow_mut() = None;
        }
        self.stop_child_activity_timer();
        self.clear_child_agent_view();
        self.theme_controller.borrow_mut().disable_auto_sync();
        if let Some(id) = self.interrupt_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
        if let Some(id) = self.agent_slot_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
        self.clear_extension_terminal_input_listeners();
        if let Some(component) = self.custom_footer.borrow_mut().take() {
            dispose_extension_component(&component);
        }
        if let Some(component) = self.default_extension_footer.borrow_mut().take() {
            dispose_extension_component(&component);
        }
        self.footer.borrow_mut().dispose();
        self.branch_change_subscription.borrow_mut().take();
        self.footer_data_provider.dispose();
        if let Some((session, id)) = self.unsubscribe.borrow_mut().take() {
            session.unsubscribe(id);
        }
        if let Some(subscription) = self.multi_agent_subscription.borrow_mut().take() {
            subscription.unsubscribe();
        }
        *self.multi_agent_updates.borrow_mut() = None;
        self.cancel_partial_update_render();
        self.dispose_active_bash_components();
        self.clear_pending_tool_components();
        self.close_response_complete_notification();
        self.unsubscribe_pending_clipboard_temp_file_cleanups();
        self.clipboard_temp_files.borrow_mut().cleanup_all();
        if self.is_initialized.get() {
            self.ui.stop()?;
            self.is_initialized.set(false);
        }
        self.unregister_signal_handlers();
        Ok(())
    }

    /// `handleFatalRuntimeError`: report, stop the TUI on the transcript, and
    /// exit 1. The TypeScript signature returns `Promise<never>`.
    fn handle_fatal_runtime_error(&self, prefix: &JsString, error: impl Into<CallbackError>) -> ! {
        let error = error
            .into()
            .error_or_string_message()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        self.show_error(&js_format!("{}: {}", prefix, error));
        crate::modes::interactive::theme::stop_theme_watcher();
        self.stop()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        std::process::exit(1);
    }

    /// `clearExtensionTerminalInputListeners`: unsubscribes every listener the
    /// extension API registered on the terminal.
    fn clear_extension_terminal_input_listeners(&self) {
        for (id, _) in self.terminal_input_listeners.borrow().iter() {
            self.ui.remove_input_listener(*id);
        }
        self.terminal_input_listeners.borrow_mut().clear();
    }

    /// `cancelPartialUpdateRender`: the Rust render loop keeps the throttle in
    /// `tokio::select!` instead of a stored timeout, so nothing to cancel.
    fn cancel_partial_update_render(&self) {}

    /// `disposeActiveBashComponents`: drops the active bash execution views.
    fn dispose_active_bash_components(&self) {
        let active = std::mem::take(&mut *self.active_bash_components.borrow_mut());
        let pending = std::mem::take(&mut *self.pending_bash_components.borrow_mut());
        for component in active.into_iter().chain(pending) {
            if let Some(bash) = component
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
            {
                bash.dispose();
            }
        }
    }

    fn flush_pending_bash_components(&self) {
        for component in std::mem::take(&mut *self.pending_bash_components.borrow_mut()) {
            self.pending_messages_container.borrow_mut().remove_child(&component);
            self.chat_container.borrow_mut().add_child(component);
        }
    }

    fn append_bash_output(&self, chunk: &JsString) {
        let active = self.active_bash_components.borrow().last().cloned();
        if let Some(active) = active {
            if let Some(bash) = active
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
            {
                bash.append_output(chunk);
            }
            self.ui.request_render();
        }
    }

    /// `clearPendingToolComponents`: drops components awaiting a tool result.
    fn clear_pending_tool_components(&self) {
        self.pending_tools.borrow_mut().clear();
    }

    fn close_response_complete_notification(&self) {
        let notification = self.interaction.response_complete_notification.borrow_mut().take();
        // Frozen interactive-mode.ts:3824-3831 logs close errors without changing completion.
        if let Some(notification) = notification
            && let Err(error) = notification.close()
        {
            crate::core::desktop_notification::report_callback_error(
                "Failed to close response-complete desktop notification:",
                &error,
            );
        }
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
    /// Installs synchronous TUI callbacks that enqueue async work.
    fn bind_callbacks(self: &Rc<Self>) {
        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().editor_mut().on_submit = Some(Rc::new(move |text: &JsString| {
            mode.actions.borrow_mut().push_back(ModeAction::Submit(text.to_owned()));
        }));

        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().editor_mut().on_change = Some(Rc::new(move |text: &JsString| {
            let bash = text.trim_start().starts_with('!');
            if mode.is_bash_mode.replace(bash) != bash {
                mode.actions.borrow_mut().push_back(ModeAction::RefreshEditorBorder);
            }
        }));

        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            mode.handle_editor_escape()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }));
        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().on_ctrl_d = Some(Rc::new(move || {
            mode.handle_ctrl_d()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }));

        self.bind_editor_actions();
        self.bind_session_actions();
        self.register_agent_slot_key_handlers();
        self.register_global_agent_slot_input_handler();
        self.register_global_interrupt_input_handler();

        let mode = Rc::clone(self);
        let debug_handler: Rc<dyn Fn()> = Rc::new(move || {
            let mode = Rc::clone(&mode);
            tokio::task::spawn_local(async move {
                if let Err(error) = mode.session().prompt("/debug", PromptOptions::default()).await {
                    mode.show_error(error.message());
                }
            });
        });
        *self.debug_handler.borrow_mut() = Some(Rc::clone(&debug_handler));
        self.ui.set_on_debug(debug_handler);
        self.update_editor_border_color();
    }

    fn editor_action<Outcome: EditorActionOutcome>(
        mode: &Rc<Self>,
        handler: impl Fn(&Self) -> Outcome + 'static,
    ) -> AppActionHandler {
        let mode = Rc::clone(mode);
        Rc::new(move || handler(&mode).handled())
    }

    fn bind_editor_actions(self: &Rc<Self>) {
        self.default_editor.borrow_mut().on_action(
            "app.clear",
            Self::editor_action(self, |mode| {
                mode.handle_ctrl_c()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
            }),
        );
        self.default_editor.borrow_mut().on_action("app.suspend", {
            let mode = Rc::clone(self);
            Rc::new(move || {
                mode.handle_ctrl_z();
                true
            })
        });
        let paste_mode = Rc::clone(self);
        self.default_editor.borrow_mut().on_paste_image = Some(Rc::new(move || {
            let mode = Rc::clone(&paste_mode);
            tokio::task::spawn_local(async move {
                mode.handle_clipboard_paste().await;
            });
        }));
        self.default_editor.borrow_mut().on_action(
            "app.thinking.cycle",
            Self::editor_action(self, InteractiveMode::cycle_thinking_level),
        );
        self.default_editor.borrow_mut().on_action(
            "app.model.cycleForward",
            Self::editor_action(self, |mode| {
                mode.actions
                    .borrow_mut()
                    .push_back(ModeAction::CycleModel(CycleDirection::Forward));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.model.cycleBackward",
            Self::editor_action(self, |mode| {
                mode.actions
                    .borrow_mut()
                    .push_back(ModeAction::CycleModel(CycleDirection::Backward));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.model.select",
            Self::editor_action(self, |mode| {
                mode.show_model_selector(None)
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.tools.expand",
            Self::editor_action(self, |mode| {
                mode.toggle_tool_output_expansion()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.tool.background",
            Self::editor_action(self, |mode| {
                mode.detach_running_tool()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.thinking.toggle",
            Self::editor_action(self, InteractiveMode::toggle_thinking_block_visibility),
        );
        self.default_editor.borrow_mut().on_action(
            "app.editor.external",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.message.followUp",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::FollowUp);
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.message.dequeue",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::Dequeue);
            }),
        );
    }

    fn bind_session_actions(self: &Rc<Self>) {
        self.default_editor.borrow_mut().on_action(
            "app.session.new",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::NewSession);
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.session.tree",
            Self::editor_action(self, |mode| mode.show_tree_selector(None, None)),
        );
        self.default_editor.borrow_mut().on_action(
            "app.session.fork",
            Self::editor_action(self, |mode| mode.show_user_message_selector()),
        );
        self.default_editor.borrow_mut().on_action(
            "app.session.resume",
            Self::editor_action(self, |mode| mode.show_session_selector()),
        );
        self.default_editor.borrow_mut().on_action(
            "app.agent.select",
            Self::editor_action(self, InteractiveMode::show_agent_switcher),
        );
    }

    /// Initializes the TUI, resources, extensions, and initial messages.
    pub async fn init(self: &Rc<Self>) -> Result<(), CallbackError> {
        if self.is_initialized.get() {
            return Ok(());
        }
        ACTIVE_INTERACTIVE_MODE.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(self)));

        self.register_signal_handlers();

        self.bind_callbacks();

        let http_idle_timeout_ms = self
            .settings(|settings| settings.get_http_idle_timeout_ms())
            .map_err(CallbackError::from)?;
        let fetch = crate::core::http_dispatcher::configure_http_dispatcher(http_idle_timeout_ms as f64)?;
        *self.http_fetch.borrow_mut() = Some(fetch);

        // Load changelog (only show new entries, skip for resumed sessions).
        *self.changelog_markdown.borrow_mut() = self.get_changelog_for_display().map_err(CallbackError::from)?;
        let (fd_path, _rg_path) = tokio::join!(
            crate::utils::tools_manager::ensure_tool(crate::utils::tools_manager::Tool::Fd, false),
            crate::utils::tools_manager::ensure_tool(crate::utils::tools_manager::Tool::Rg, false),
        );
        *self.fd_path.borrow_mut() = fd_path;
        self.print_model_scope()?;
        self.render_widgets();
        self.mount_interactive_tui();
        let editor_ref = Rc::clone(&self.editor_handle.borrow());
        self.ui.set_focus(Some(editor_ref));
        self.ui
            .start()
            .map_err(|error| CallbackError::from_error(error.to_string().into(), error))?;
        self.is_initialized.set(true);
        self.subscribe_to_multi_agent_store();
        self.update_terminal_current_directory();
        self.theme_controller.borrow_mut().apply_from_settings();
        self.render_widgets();
        self.build_header();
        self.rebind_current_session(false).await?;
        self.render_initial_messages();
        self.subscribe_to_ui_changes();
        self.update_available_provider_count()?;
        self.update_ui_shared();
        self.ui.request_render();
        Ok(())
    }

    fn subscribe_to_ui_changes(self: &Rc<Self>) {
        let mode = Rc::downgrade(self);
        crate::modes::interactive::theme::on_theme_change(Rc::new(move || {
            if let Some(mode) = mode.upgrade() {
                mode.ui.invalidate();
                mode.update_editor_border_color();
                mode.ui.request_render();
            }
        }));
        let sender = self.ui_sender.clone();
        *self.branch_change_subscription.borrow_mut() = Some(self.footer_data_provider.on_branch_change(move || {
            sender
                .send(UiRequest::RequestRender)
                .map_err(|_| CallbackError::new("Interactive UI is not available"))
        }));
    }

    fn print_model_scope(&self) -> Result<(), CallbackError> {
        use std::io::Write;

        let models = self.session().scoped_models();
        let quiet = self.settings(|settings| settings.get_quiet_startup());
        if models.is_empty() || (quiet && !self.options.verbose) {
            return Ok(());
        }
        let names = models.iter().map(|entry| match entry.thinking_level {
            Some(level) => js_format!("{}:{}", entry.model.id, level.as_str()),
            None => entry.model.id.as_str().into(),
        });
        let hint = self.model_cycle_hint();
        let line = with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                &js_format!("Model scope: {}{}", JsString::join(names, ", "), hint),
            )
        });
        std::io::stdout()
            .write_all(encode_node_utf8(&js_format!("{}\n", line)).as_bytes())
            .map_err(|error| {
                CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(
                    pi_js_compat::node_fs::node_file_write_error_record(&error),
                ))
            })
    }

    fn model_cycle_hint(&self) -> JsString {
        use crate::modes::interactive::components::keybinding_hints::{KeyTextFormatOptions, format_key_text};
        let keys = self.keybindings.get_keys("app.model.cycleForward");
        if keys.is_empty() {
            return JsString::default();
        }
        let keys = format_key_text(JsString::join(keys, "/"), KeyTextFormatOptions { capitalize: true });
        with_theme(|theme| theme.fg(ThemeColor::Muted, &js_format!(" ({} to cycle)", keys)))
    }

    fn update_ui_shared(&self) {
        let terminal = self.ui.terminal();
        let terminal = terminal.borrow();
        self.ui_shared
            .rows
            .store(terminal.rows(), std::sync::atomic::Ordering::Relaxed);
        self.ui_shared
            .columns
            .store(terminal.columns(), std::sync::atomic::Ordering::Relaxed);
    }

    fn build_header(&self) {
        let mut header = self.header_container.borrow_mut();
        header.clear();
        let quiet = self.settings(|settings| settings.get_quiet_startup());
        if !self.options.verbose && quiet {
            let view = component(Text::new("", 0, 0));
            *self.built_in_header.borrow_mut() = Some(MountedHeader {
                component: view.clone(),
                set_expanded: None,
            });
            header.add_child(view);
            return;
        }
        let logo = with_theme(|theme| {
            theme.bold(theme.fg(ThemeColor::Accent, &crate::config::package_config().app_name))
                + theme.fg(ThemeColor::Dim, &js_format!(" v{}", self.version))
        });
        let separator = with_theme(|theme| theme.fg(ThemeColor::Muted, " · "));
        let compact_instructions = key_hint("app.interrupt", "interrupt")
            + &separator
            + raw_key_hint(
                js_format!("{}/{}", key_text("app.clear"), key_text("app.exit")),
                "clear/exit",
            )
            + &separator
            + raw_key_hint("/", "commands")
            + &separator
            + raw_key_hint("!", "bash")
            + &separator
            + key_hint("app.tools.expand", "more");
        let compact_onboarding = with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                &js_format!(
                    "Press {} to show full startup help and loaded resources.",
                    key_text("app.tools.expand")
                ),
            )
        });
        let expanded_instructions = self.expanded_startup_instructions();
        let onboarding = with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                "Pi can explain its own features and look up its docs. Ask it how to use or extend Pi.",
            )
        });
        let collapsed = js_format!(
            "{}\n{}\n{}\n\n{}",
            logo,
            compact_instructions,
            compact_onboarding,
            onboarding
        );
        let expanded = js_format!("{}\n{}\n\n{}", logo, expanded_instructions, onboarding);
        let view = component(ExpandableText::new(
            move || collapsed.clone(),
            move || expanded.clone(),
            self.startup_expansion_state(),
            1,
            0,
        ));
        let set_expanded = Rc::new({
            let view = view.clone();
            move |expanded| {
                let mut view = view.borrow_mut();
                let text = view
                    .as_any_mut()
                    .and_then(|view| view.downcast_mut::<ExpandableText>())
                    .expect("built-in expandable header retains its type");
                text.set_expanded(expanded);
                Ok(())
            }
        });
        *self.built_in_header.borrow_mut() = Some(MountedHeader {
            component: view.clone(),
            set_expanded: Some(set_expanded),
        });
        header.add_child(component(Spacer::new(1)));
        header.add_child(view);
        header.add_child(component(Spacer::new(1)));
    }

    fn expanded_startup_instructions(&self) -> JsString {
        JsString::join(
            [
                key_hint("app.interrupt", "to interrupt"),
                key_hint("app.clear", "to clear"),
                raw_key_hint(js_format!("{} twice", key_text("app.clear")), "to exit"),
                key_hint("app.exit", "to exit (empty)"),
                key_hint("app.suspend", "to suspend"),
                key_hint("tui.editor.deleteToLineEnd", "to delete to end"),
                key_hint("app.thinking.cycle", "to cycle thinking level"),
                raw_key_hint(
                    js_format!(
                        "{}/{}",
                        key_text("app.model.cycleForward"),
                        key_text("app.model.cycleBackward")
                    ),
                    "to cycle models",
                ),
                key_hint("app.model.select", "to select model"),
                key_hint("app.tools.expand", "to expand tools"),
                key_hint("app.tool.background", "to background tools"),
                key_hint("app.thinking.toggle", "to expand thinking"),
                key_hint("app.editor.external", "for external editor"),
                raw_key_hint("/", "for commands"),
                raw_key_hint("!", "to run bash"),
                raw_key_hint("!!", "to run bash (no context)"),
                key_hint("app.message.followUp", "to queue follow-up"),
                key_hint("app.message.dequeue", "to edit all queued messages"),
                key_hint("app.clipboard.pasteImage", "to paste image"),
                raw_key_hint("drop files", "to attach"),
            ],
            "\n",
        )
    }

    async fn bind_extensions(self: &Rc<Self>) -> Result<(), CallbackError> {
        let session = self.session();
        let ui_context = self.ui_context();
        let footer_data = Arc::clone(&self.footer_data_provider);
        let sender = self.ui_sender.clone();
        let abort_sender = sender.clone();
        let shutdown_sender = sender.clone();
        let actions = Self::extension_command_actions(&session, &sender);

        session
            .bind_extensions(crate::core::agent_session::ExtensionBindings {
                ui_context: Some(ui_context),
                footer_data: Some(footer_data),
                mode: Some(crate::core::extensions::types::ExtensionMode::Tui),
                control_db_path: self.options.control_db_path.clone(),
                command_context_actions: Some(actions),
                abort_handler: Some(Arc::new(move || {
                    let _ = abort_sender.send(UiRequest::AbortAndRestoreQueued);
                })),
                shutdown_handler: Some(Arc::new(move || {
                    let _ = shutdown_sender.send(UiRequest::ShutdownRequested);
                })),
                on_error: Some(Arc::new({
                    let sender = sender.clone();
                    move |error| {
                        let _ = sender.send(UiRequest::ShowExtensionError {
                            extension_path: error.extension_path.clone(),
                            error: error.error.clone(),
                            stack: error.stack.clone(),
                        });
                    }
                })),
            })
            .await
            .map_err(CallbackError::from)?;
        let registered = session
            .resource_loader()
            .get_themes()
            .themes
            .into_iter()
            .map(Arc::new)
            .collect();
        crate::modes::interactive::theme::set_registered_themes(registered)
            .map_err(|error| CallbackError::from_error(error.message(), error))?;
        self.setup_autocomplete_provider();
        self.setup_extension_shortcuts();
        self.show_loaded_resources(false, true)?;
        self.show_startup_notices_if_needed();
        self.footer.borrow_mut().invalidate();
        self.ui.request_render();
        Ok(())
    }

    fn extension_command_actions(
        session: &AgentSession,
        sender: &std::sync::mpsc::Sender<UiRequest>,
    ) -> crate::core::extensions::types::ExtensionCommandContextActions {
        crate::core::extensions::types::ExtensionCommandContextActions {
            show_approval_selector: {
                let sender = sender.clone();
                Arc::new(move || {
                    let _ = sender.send(UiRequest::ShowApprovalSelector);
                    Ok(())
                })
            },
            show_sandbox_selector: {
                let sender = sender.clone();
                Arc::new(move || {
                    let _ = sender.send(UiRequest::ShowSandboxSelector);
                    Ok(())
                })
            },
            wait_for_idle: {
                let session = session.clone();
                Arc::new(move || {
                    let session = session.clone();
                    Box::pin(async move {
                        session.wait_for_idle().await;
                    })
                })
            },
            new_session: {
                let sender = sender.clone();
                Arc::new(move |options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeNewSession { options, respond });
                    Box::pin(await_ui_response(receiver))
                })
            },
            fork: {
                let sender = sender.clone();
                Arc::new(move |entry_id, options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeFork {
                        entry_id,
                        options,
                        respond,
                    });
                    Box::pin(await_ui_response(receiver))
                })
            },
            navigate_tree: {
                let sender = sender.clone();
                Arc::new(move |entry_id, options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeNavigateTree {
                        entry_id,
                        options,
                        respond,
                    });
                    Box::pin(await_ui_response(receiver))
                })
            },
            switch_session: {
                let sender = sender.clone();
                Arc::new(move |path, options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeSwitchSession { path, options, respond });
                    Box::pin(await_ui_response(receiver))
                })
            },
            reload: {
                let sender = sender.clone();
                Arc::new(move || {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeReload { respond });
                    Box::pin(async move {
                        let _ = receiver.await;
                        Ok(())
                    })
                })
            },
            restart: {
                let sender = sender.clone();
                Arc::new(move |options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeRestart { options, respond });
                    Box::pin(async move {
                        receiver.await.unwrap_or_else(|_| {
                            Err(crate::core::extensions::types::HandlerError::new(
                                "Agent session runtime is not available",
                            ))
                        })
                    })
                })
            },
        }
    }

    fn setup_extension_shortcuts(&self) {
        let runner = self.session().extension_runner();
        let shortcuts = runner.get_shortcuts(&self.keybindings.get_effective_config());
        if shortcuts.is_empty() {
            return;
        }
        let mode_id = self.ui_id.get();
        self.default_editor.borrow_mut().on_extension_shortcut = Some(Rc::new(move |data| {
            let Some((_, shortcut)) = shortcuts.iter().find(|(key, _)| pi_tui::keys::matches_key(data, *key)) else {
                return false;
            };
            let handler = shortcut.handler.clone();
            let context = runner.create_context();
            tokio::task::spawn_local(async move {
                if let Err(error) = handler(context).await {
                    with_mode(mode_id, |mode| {
                        mode.show_error(&js_format!("Shortcut handler error: {}", error.message))
                    });
                }
            });
            true
        }));
    }

    fn subscribe_to_agent(self: &Rc<Self>) {
        if let Some((session, id)) = self.unsubscribe.borrow_mut().take() {
            session.unsubscribe(id);
        }
        let Some(sender) = self.events.borrow().clone() else {
            return;
        };
        let session = self.session();
        let id = session.subscribe_with_session(move |session, event| {
            let snapshot = snapshot_session_event_for_display(event, session.retry_attempt());
            let _ = sender.send(snapshot);
        });
        *self.unsubscribe.borrow_mut() = Some((session, id));
    }

    async fn drive_editor_autocomplete(&self) {
        let editor = self.editor();
        let default: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if Rc::ptr_eq(&editor, &default) {
            drive_autocomplete(editor).await;
            return;
        }
        tokio::select! {
            _ = drive_autocomplete(editor) => {}
            _ = drive_autocomplete(default) => {}
        }
    }

    /// Runs the interactive loop until shutdown.
    pub async fn run(self: Rc<Self>) -> Result<(), CallbackError> {
        self.bind_callbacks();
        let (event_sender, mut event_receiver) = tokio::sync::mpsc::unbounded_channel();
        *self.events.borrow_mut() = Some(event_sender);
        self.init().await?;
        self.start_resumed_run_at_startup().await;

        let tmux_mode = Rc::clone(&self);
        tokio::task::spawn_local(async move {
            if let Some(warning) = check_tmux_keyboard_setup().await {
                tmux_mode.show_warning(&warning);
            }
        });

        if !self.options.migrated_providers.is_empty() {
            self.show_warning(
                JsString::from("Migrated credentials to auth.json: ")
                    + JsString::join(self.options.migrated_providers.iter().cloned(), ", "),
            );
        }
        self.show_config_file_errors();
        if let Some(message) = self
            .options
            .model_fallback_message
            .as_ref()
            .filter(|message| !message.is_empty())
        {
            self.show_warning(message);
        }
        self.schedule_anthropic_subscription_auth_warning(None);
        self.process_control_message().await?;

        // The terminal can accept input while the single consumer awaits startup and later turns.
        let mode = Rc::clone(&self);
        let input_consumer = tokio::task::spawn_local(async move { mode.consume_user_inputs().await });

        loop {
            tokio::select! {
                Some(event) = event_receiver.recv() => {
                    self.handle_event(event).await;
                }
                _ = self.drive_editor_autocomplete() => {}
                () = poll_fn(|cx| self.poll_editor_submit_callbacks(cx)) => {}
                _ = tokio::time::sleep(self.next_timer_poll_delay()) => {}
            }
            self.ui
                .process_events_with_async(async || {
                    self.drain_actions().await;
                    self.handle_ui_requests().await;
                    !self.shutdown_requested.get()
                })
                .await;
            self.handle_terminal_errors();
            self.poll_timers();
            self.ui
                .flush_pending_renders()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            self.poll_child_view_events();
            self.poll_multi_agent_updates();
            self.update_editor_border_color();
            self.handle_ui_requests().await;
            self.drain_actions().await;
            if self.shutdown_requested.get() {
                break;
            }
        }

        self.editor_submit_callbacks.borrow_mut().clear();
        self.shutdown().await;
        input_consumer.abort();
        Ok(())
    }

    async fn consume_user_inputs(&self) {
        self.submit_startup_prompts().await;
        loop {
            let text = self.get_user_input().await;
            if self.shutdown_requested.get() || self.is_shutting_down.load(Ordering::SeqCst) {
                return;
            }
            self.submit_main_loop_input(&text).await;
        }
    }

    /// Frozen `getUserInput`: take the oldest input or wait for the editor to submit one.
    async fn get_user_input(&self) -> JsString {
        loop {
            if let Some(text) = self.pending_user_inputs.borrow_mut().pop_front() {
                return text;
            }
            self.user_input_available.notified().await;
        }
    }

    async fn submit_startup_prompts(&self) {
        let initial = self
            .options
            .initial_message
            .as_ref()
            .filter(|message| !message.is_empty())
            .map(|message| (message, self.options.initial_images.clone()));
        let remaining = self.options.initial_messages.iter().map(|message| (message, None));
        for (message, images) in initial.into_iter().chain(remaining) {
            if let Err(error) = self.prompt_startup_message(message, images).await {
                let message = match CallbackError::from(error).thrown_value() {
                    AbortReason::Error(error) | AbortReason::DomException(error) => error.message,
                    AbortReason::Value(_) => "Unknown error occurred".into(),
                };
                self.show_error(message);
            }
        }
    }

    async fn prompt_startup_message(
        &self,
        message: &JsString,
        images: Option<Vec<ImageContent>>,
    ) -> Result<(), crate::core::agent_session::AgentSessionError> {
        self.session()
            .prompt(
                message,
                PromptOptions {
                    images,
                    streaming_behavior: Some(StreamingBehavior::Steer),
                    ..PromptOptions::default()
                },
            )
            .await
    }

    /// `processControlMessage`: submits a claimed control-DB message and records
    /// its completion or failure.
    async fn process_control_message(&self) -> Result<(), JsString> {
        let Some(message) = self.options.control_message.clone() else {
            return Ok(());
        };
        let Some(control_db_path) = self.options.control_db_path.as_ref() else {
            self.show_error("Cannot submit control message without a control DB path");
            return Ok(());
        };
        let result = match self.prompt_startup_message(&message.content, None).await {
            Ok(()) => crate::core::session_control_db::complete_incoming_message(control_db_path, message.id)
                .map_err(|error| JsString::from(error.to_string())),
            Err(error) => Err(error.message().to_owned()),
        };
        if let Err(error_message) = result {
            crate::core::session_control_db::fail_incoming_message(control_db_path, message.id, &error_message)
                .map_err(|error| JsString::from(error.to_string()))?;
            self.show_error(&error_message);
        }
        Ok(())
    }

    fn report_async_action_failure(&self, result: Result<(), CallbackError>) {
        if let Err(error) = result {
            self.show_error(error.message);
        }
    }

    async fn drain_actions(self: &Rc<Self>) {
        loop {
            let action = self.actions.borrow_mut().pop_front();
            let Some(action) = action else {
                return;
            };
            self.dispatch_action(action).await;
        }
    }

    async fn start_editor_submit_callback(self: &Rc<Self>, text: JsString) {
        let mode = Rc::clone(self);
        let mut callback: EditorSubmitCallback = Box::pin(async move {
            let result = Box::pin(mode.submit(text)).await;
            mode.report_async_action_failure(result);
        });
        // Run the synchronous part before the next key. Only immediate routes can suspend here;
        // ordinary idle input has already been queued when its callback returns.
        let first_poll = poll_fn(|cx| Poll::Ready(callback.as_mut().poll(cx))).await;
        if first_poll.is_pending() {
            self.editor_submit_callbacks.borrow_mut().push(callback);
        }
    }

    fn poll_editor_submit_callbacks(&self, cx: &mut std::task::Context<'_>) -> Poll<()> {
        let mut callbacks = self.editor_submit_callbacks.borrow_mut();
        let before = callbacks.len();
        callbacks.retain_mut(|callback| callback.as_mut().poll(cx).is_pending());
        if callbacks.len() < before {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    async fn dispatch_action(self: &Rc<Self>, action: ModeAction) {
        let mode = Rc::clone(self);
        let started = match action {
            ModeAction::Submit(text) => {
                self.start_editor_submit_callback(text).await;
                None
            }
            ModeAction::ExternalEditor => Some(spawn_mode_action(async move {
                mode.report_async_action_failure(mode.handle_open_external_editor().await);
            })),
            ModeAction::FollowUp => Some(spawn_mode_action(async move {
                mode.report_async_action_failure(mode.handle_follow_up().await);
            })),
            ModeAction::NewSession => Some(spawn_mode_action(async move { mode.handle_clear_command().await })),
            ModeAction::CycleModel(direction) => {
                Some(spawn_mode_action(async move { mode.cycle_model(direction).await }))
            }
            ModeAction::StartProviderLogin(provider) => {
                Some(spawn_mode_action(
                    async move { mode.start_provider_login(provider).await },
                ))
            }
            ModeAction::Shutdown => {
                self.shutdown_requested.set(true);
                None
            }
            ModeAction::RefreshEditorBorder => {
                self.update_editor_border_color();
                None
            }
            ModeAction::Dequeue => {
                self.handle_dequeue()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                None
            }
        };
        if let Some(started) = started {
            started.await.unwrap_or_else(|_| {
                crate::utils::uncaught::throw_callback_uncaught(CallbackError::new(
                    "Queued mode action stopped before startup",
                ))
            });
        }
    }

    async fn submit(&self, text: JsString) -> Result<(), CallbackError> {
        let submitted_text = text.clone();
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Ok(());
        }
        self.close_response_complete_notification();
        if text.starts_with('/') {
            self.add_submitted_text_to_history(&text)?;
        }

        let text = crate::core::slash_commands::normalize_builtin_slash_command_separator(&text);
        if let Some(command) = text.strip_prefix('/') {
            let (name, args) = match command.find(' ') {
                Some(index) => (command.slice(0, index), command.slice(index + 1, command.len()).trim()),
                None => (command, JsString::default()),
            };
            if self.handle_slash_command(&name, &args).await? {
                return Ok(());
            }
        }

        if let Some(command) = text.strip_prefix('!') {
            let exclude_from_context = command.starts_with('!');
            let command = if exclude_from_context {
                command.slice(1, command.len()).trim()
            } else {
                command.trim()
            };
            if !command.is_empty() {
                if self.session().is_bash_running() {
                    self.show_warning(&js_format!(
                        "A bash command is running. Press {} to cancel it first.",
                        key_text("app.interrupt")
                    ));
                    self.editor().borrow_mut().set_text(&text)?;
                    return Ok(());
                }
                self.add_submitted_text_to_history(&text)?;
                self.handle_bash_command(command.to_owned(), exclude_from_context).await;
                self.is_bash_mode.set(false);
                self.update_editor_border_color();
                return Ok(());
            }
        }

        // Frozen `routePlainTextSubmission`: only plain text edits a summary or steers a child.
        let is_plain_text = !text.starts_with('/') && !text.starts_with('!');
        if is_plain_text && self.submit_pending_compaction_summary_edit(&text)? {
            return Ok(());
        }
        if is_plain_text && self.submit_selected_agent_steering(&text, &submitted_text).await? {
            return Ok(());
        }

        let session = self.session();
        if session.is_compacting() {
            if self.is_extension_command(&text) {
                self.add_submitted_text_to_history(&text)?;
                self.editor().borrow_mut().set_text(&JsString::default())?;
                session
                    .prompt(&text, PromptOptions::default())
                    .await
                    .map_err(CallbackError::from)?;
            } else {
                self.queue_compaction_message(text, "steer")?;
            }
            return Ok(());
        }

        self.add_submitted_text_to_history(&text)?;
        self.clear_editor()?;
        if session.is_streaming() {
            let result = session
                .prompt(
                    &text,
                    PromptOptions {
                        streaming_behavior: Some(StreamingBehavior::Steer),
                        on_user_message_prepared: Some(prepared_user_message_callback()),
                        ..PromptOptions::default()
                    },
                )
                .await;
            self.cleanup_or_show_error(&session, &text, result);
            if self.remove_provisional_user_messages() {
                self.ui.request_render();
            }
            self.update_pending_messages_display();
            self.ui.request_render();
            return Ok(());
        }

        self.flush_pending_bash_components();
        self.pending_user_inputs.borrow_mut().push_back(text);
        self.user_input_available.notify_one();
        Ok(())
    }

    fn cleanup_or_show_error(&self, session: &AgentSession, text: &JsString, result: Result<(), AgentSessionError>) {
        // Frozen `cleanupReferencedIn(text, session)` after a successful submission.
        match result {
            Ok(()) if session.is_streaming() => self.defer_clipboard_temp_file_cleanup(session, text),
            Ok(()) => self.clipboard_temp_files.borrow_mut().cleanup_referenced_in(text),
            Err(error) => self.show_error(error.message()),
        }
    }

    fn defer_clipboard_temp_file_cleanup(&self, session: &AgentSession, text: &JsString) {
        let cleanup_id = self.next_clipboard_temp_file_cleanup_id.get();
        self.next_clipboard_temp_file_cleanup_id.set(cleanup_id.wrapping_add(1));
        let sender = self.ui_sender.clone();
        let is_shutting_down = Arc::clone(&self.is_shutting_down);
        let notification_sent = Arc::new(AtomicBool::new(false));
        let notification_sent_in_callback = Arc::clone(&notification_sent);
        let subscription_id = session.subscribe(Arc::new(move |event| {
            if !matches!(event, AgentSessionEvent::AgentSettled(_))
                || notification_sent_in_callback.swap(true, Ordering::SeqCst)
            {
                return;
            }
            if let Err(error) = sender.send(UiRequest::ClipboardTempFilesSettled(cleanup_id))
                && !is_shutting_down.load(Ordering::SeqCst)
            {
                eprintln!("could not queue clipboard temp-file cleanup after agent settlement: {error}");
            }
        }));
        self.pending_clipboard_temp_file_cleanups.borrow_mut().insert(
            cleanup_id,
            PendingClipboardTempFileCleanup {
                session: session.clone(),
                subscription_id,
                text: text.clone(),
            },
        );
    }

    fn cleanup_clipboard_temp_files_after_settled(&self, cleanup_id: u64) {
        let pending = self
            .pending_clipboard_temp_file_cleanups
            .borrow_mut()
            .shift_remove(&cleanup_id);
        let Some(pending) = pending else {
            return;
        };
        pending.session.unsubscribe(pending.subscription_id);
        self.clipboard_temp_files
            .borrow_mut()
            .cleanup_referenced_in(&pending.text);
    }

    fn unsubscribe_pending_clipboard_temp_file_cleanups(&self) {
        let pending = std::mem::take(&mut *self.pending_clipboard_temp_file_cleanups.borrow_mut());
        for (_, cleanup) in pending {
            cleanup.session.unsubscribe(cleanup.subscription_id);
        }
    }

    async fn submit_main_loop_input(&self, text: &JsString) {
        let session = self.session();
        let direct_command = text
            .strip_prefix('/')
            .and_then(|command| command.split(' ').next())
            .is_some_and(|command| session.extension_runner().get_prompt_command(&command).is_some());
        let submitted = (!direct_command).then(|| {
            AgentMessage::User(pi_ai::types::UserMessage {
                role: Default::default(),
                content: pi_ai::types::UserContent::Blocks(vec![pi_ai::types::TextOrImageContent::Text(
                    pi_ai::types::TextContent::new(text.clone()),
                )]),
                input_source: None,
                provider_native: None,
                timestamp: js_now_millis(),
            })
        });
        if let Some(message) = &submitted {
            self.render_prepared_user_message(message);
        }
        let pending = Arc::new(std::sync::Mutex::new(submitted));
        let mode_id = self.ui_id.get();
        let prepared: crate::core::agent_session::UserMessagePreparedCallback = Arc::new(move |message| {
            if let Some(mode) = with_mode(mode_id, |mode| mode) {
                let previous = pending
                    .lock()
                    .unwrap_or_else(|_| throw_uncaught(ERROR, "Provisional prompt lock poisoned"))
                    .take();
                if let Some(previous) = previous {
                    mode.discard_prepared_user_message(&previous);
                }
                mode.render_prepared_user_message(message);
            }
        });
        let result = session
            .prompt(
                text,
                PromptOptions {
                    streaming_behavior: Some(StreamingBehavior::Steer),
                    on_user_message_prepared: Some(prepared),
                    ..PromptOptions::default()
                },
            )
            .await;
        self.cleanup_or_show_error(&session, text, result);
        if self.remove_provisional_user_messages() {
            self.ui.request_render();
        }
    }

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

    fn show_settings_selector(&self) {
        let session = self.session();
        let Ok(http_idle_timeout_ms) = self.settings(|settings| settings.get_http_idle_timeout_ms()) else {
            self.show_error("Invalid httpIdleTimeoutMs setting");
            return;
        };
        let config = SettingsConfig {
            auto_compact: session.auto_compaction_enabled(),
            show_images: self.settings(|settings| settings.get_show_images()),
            image_width_cells: self.settings(|settings| settings.get_image_width_cells()),
            auto_resize_images: self.settings(|settings| settings.get_image_auto_resize()),
            block_images: self.settings(|settings| settings.get_block_images()),
            enable_skill_commands: self.settings(|settings| settings.get_enable_skill_commands()),
            steering_mode: Self::to_settings_queue_mode(session.steering_mode()),
            follow_up_mode: Self::to_settings_queue_mode(session.follow_up_mode()),
            transport: self.settings(|settings| settings.get_transport()),
            http_idle_timeout_ms: http_idle_timeout_ms as f64,
            thinking_level: session.thinking_level(),
            available_thinking_levels: session.get_available_thinking_levels(),
            current_theme: self
                .settings(|settings| settings.get_theme_setting().cloned())
                .unwrap_or_else(|| "dark".into()),
            terminal_theme: self.theme_controller.borrow().get_terminal_theme(),
            available_themes: match crate::modes::interactive::theme::get_available_themes() {
                Ok(themes) => themes,
                Err(error) => {
                    self.show_error(error.message());
                    return;
                }
            },
            hide_thinking_block: self.interaction.hide_thinking_block.get(),
            mermaid_rendering_mode: self.settings(|settings| settings.get_mermaid_rendering_mode()),
            hide_tool_output: self.settings(|settings| settings.get_hide_tool_output()),
            hide_coordination_messages: self.settings(|settings| settings.get_hide_coordination_messages()),
            collapse_changelog: self.settings(|settings| settings.get_collapse_changelog()),
            enable_install_telemetry: self.settings(|settings| settings.get_enable_install_telemetry()),
            double_escape_action: self.settings(|settings| settings.get_double_escape_action()),
            tree_filter_mode: self.settings(|settings| settings.get_tree_filter_mode()),
            show_hardware_cursor: self.settings(|settings| settings.get_show_hardware_cursor()),
            editor_padding_x: self.settings(|settings| settings.get_editor_padding_x()),
            output_pad: self.settings(|settings| settings.get_output_pad()),
            autocomplete_max_visible: self.settings(|settings| settings.get_autocomplete_max_visible()),
            quiet_startup: self.settings(|settings| settings.get_quiet_startup()),
            default_project_trust: self.settings(|settings| settings.get_default_project_trust()),
            clear_on_shrink: self.settings(|settings| settings.get_clear_on_shrink()),
            show_terminal_progress: self.settings(|settings| settings.get_show_terminal_progress()),
            warnings: self.settings(|settings| settings.get_warnings()),
        };

        let callbacks = self.settings_callbacks();
        self.show_selector(component(SettingsSelectorComponent::new(config, Rc::new(callbacks))));
    }

    fn settings_callbacks(&self) -> SettingsCallbacks {
        let mode_id = self.ui_id.get();

        macro_rules! callback {
            ($body:expr) => {
                Rc::new(move |value| {
                    with_mode(mode_id, |mode| $body(mode, value));
                })
            };
        }

        macro_rules! setting {
            ($setter:ident) => {
                callback!(|mode: Rc<InteractiveMode>, value| {
                    mode.settings_mut(|settings| settings.$setter(value));
                })
            };
        }
        macro_rules! method {
            ($handler:ident) => {
                callback!(|mode: Rc<InteractiveMode>, value| mode.$handler(value))
            };
        }

        SettingsCallbacks {
            on_auto_compact_change: method!(apply_auto_compact_setting),
            on_show_images_change: method!(apply_show_images_setting),
            on_image_width_cells_change: method!(apply_image_width_setting),
            on_auto_resize_images_change: setting!(set_image_auto_resize),
            on_block_images_change: setting!(set_block_images),
            on_enable_skill_commands_change: method!(apply_skill_commands_setting),
            on_steering_mode_change: callback!(|mode: Rc<InteractiveMode>, value| {
                mode.session().set_steering_mode(Self::to_harness_queue_mode(value));
            }),
            on_follow_up_mode_change: callback!(|mode: Rc<InteractiveMode>, value| {
                mode.session().set_follow_up_mode(Self::to_harness_queue_mode(value));
            }),
            on_transport_change: method!(apply_transport_setting),
            on_http_idle_timeout_ms_change: method!(apply_http_idle_timeout_setting),
            on_thinking_level_change: method!(apply_thinking_level_setting),
            on_theme_change: callback!(
                |mode: Rc<InteractiveMode>, theme_setting: &JsString| mode.apply_theme_setting(theme_setting)
            ),
            on_theme_preview: Some(Rc::new({
                move |theme_name: &JsString| {
                    with_mode(mode_id, |mode| {
                        mode.theme_controller.borrow_mut().preview(theme_name);
                    });
                }
            })),
            on_mermaid_rendering_mode_change: method!(apply_mermaid_rendering_setting),
            on_hide_thinking_block_change: method!(set_thinking_block_hidden),
            on_hide_tool_output_change: method!(apply_hide_tool_output_setting),
            on_hide_coordination_messages_change: method!(apply_hide_coordination_setting),
            on_collapse_changelog_change: setting!(set_collapse_changelog),
            on_enable_install_telemetry_change: setting!(set_enable_install_telemetry),
            on_quiet_startup_change: setting!(set_quiet_startup),
            on_default_project_trust_change: setting!(set_default_project_trust),
            on_double_escape_action_change: setting!(set_double_escape_action),
            on_tree_filter_mode_change: setting!(set_tree_filter_mode),
            on_show_hardware_cursor_change: method!(apply_hardware_cursor_setting),
            on_editor_padding_x_change: method!(apply_editor_padding_setting),
            on_output_pad_change: method!(update_output_padding),
            on_autocomplete_max_visible_change: method!(apply_autocomplete_limit_setting),
            on_clear_on_shrink_change: method!(apply_clear_on_shrink_setting),
            on_show_terminal_progress_change: method!(apply_terminal_progress_setting),
            on_warnings_change: callback!(
                |mode: Rc<InteractiveMode>, warnings: crate::core::settings_manager::Settings| {
                    mode.settings_mut(|settings| settings.set_warnings(&warnings));
                }
            ),
            on_cancel: {
                Rc::new(move || {
                    with_mode(mode_id, |mode| {
                        mode.restore_editor();
                        mode.ui.request_render();
                    });
                })
            },
        }
    }

    fn update_tool_components(&self, update: impl Fn(&mut ToolExecutionComponent)) {
        for child in self.chat_container.borrow().children().to_vec() {
            if let Some(component) = child
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<ToolExecutionComponent>())
            {
                update(component);
            }
        }
    }

    fn apply_auto_compact_setting(&self, enabled: bool) {
        self.session().set_auto_compaction_enabled(enabled);
        self.footer.borrow_mut().set_auto_compact_enabled(enabled);
    }

    fn apply_show_images_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_show_images(enabled));
        self.update_tool_components(|component| component.set_show_images(enabled));
    }

    fn apply_image_width_setting(&self, width: f64) {
        self.settings_mut(|settings| settings.set_image_width_cells(width));
        self.update_tool_components(|component| component.set_image_width_cells(width));
    }

    fn apply_skill_commands_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_enable_skill_commands(enabled));
        self.setup_autocomplete_provider();
    }

    fn apply_transport_setting(&self, transport: pi_ai::types::Transport) {
        self.settings_mut(|settings| settings.set_transport(transport));
        self.session().agent().set_transport(transport);
    }

    fn apply_http_idle_timeout_setting(&self, timeout_ms: f64) {
        if let Err(error) = self.settings_mut(|settings| settings.set_http_idle_timeout_ms(timeout_ms)) {
            self.show_error(error.message());
            return;
        }
        let _ = crate::core::http_dispatcher::configure_http_dispatcher(timeout_ms);
        self.show_status(&js_format!(
            "HTTP idle timeout: {}",
            crate::core::http_dispatcher::format_http_idle_timeout_ms(timeout_ms)
        ));
    }

    fn apply_thinking_level_setting(&self, level: pi_agent_core::harness::ThinkingLevel) {
        match self.session().set_thinking_level(level) {
            Ok(()) => {
                self.footer.borrow_mut().invalidate();
                self.update_editor_border_color();
            }
            Err(error) => self.show_error(error.message()),
        }
    }

    fn apply_theme_setting(&self, theme_setting: &JsString) {
        self.settings_mut(|settings| settings.set_theme(theme_setting));
        self.theme_controller.borrow_mut().apply_from_settings();
    }

    fn apply_mermaid_rendering_setting(&self, value: crate::core::settings_manager::MermaidRenderingMode) {
        self.settings_mut(|settings| settings.set_mermaid_rendering_mode(value));
        self.ui.request_render();
    }

    fn apply_hide_tool_output_setting(&self, hidden: bool) {
        self.settings_mut(|settings| settings.set_hide_tool_output(hidden));
        self.update_tool_components(|component| component.set_hide_output(hidden));
    }

    fn apply_hide_coordination_setting(&self, hidden: bool) {
        self.settings_mut(|settings| settings.set_hide_coordination_messages(hidden));
        self.update_pending_messages_display();
        self.ui.request_render();
    }

    fn apply_hardware_cursor_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_show_hardware_cursor(enabled));
        self.ui.set_show_hardware_cursor(enabled);
    }

    fn apply_editor_padding_setting(&self, padding: f64) {
        self.settings_mut(|settings| settings.set_editor_padding_x(padding));
        self.default_editor
            .borrow_mut()
            .set_padding_x(padding.max(0.0) as usize);
        let current = self.editor();
        let default: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if !Rc::ptr_eq(&current, &default) {
            current.borrow_mut().set_padding_x(padding.max(0.0) as usize);
        }
    }

    fn apply_autocomplete_limit_setting(&self, max_visible: f64) {
        self.settings_mut(|settings| settings.set_autocomplete_max_visible(max_visible));
        self.default_editor
            .borrow_mut()
            .set_autocomplete_max_visible(max_visible.max(0.0) as usize);
        let current = self.editor();
        let default: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if !Rc::ptr_eq(&current, &default) {
            current
                .borrow_mut()
                .set_autocomplete_max_visible(max_visible.max(0.0) as usize);
        }
    }

    fn apply_clear_on_shrink_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_clear_on_shrink(enabled));
        self.ui.set_clear_on_shrink(enabled);
    }

    fn apply_terminal_progress_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_show_terminal_progress(enabled));
        if !enabled {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
    }

    fn show_agent_switcher(&self) {
        let Some(store) = self.multi_agent_store.as_ref() else {
            self.show_status("No agents to select");
            return;
        };
        let agents = store.list_agents();
        let selected = store.get_selected_agent_id();
        let mode = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |agent_id| {
            with_mode(mode, |mode| {
                mode.restore_editor();
                let selected = mode
                    .select_agent_view(&agent_id)
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                if selected {
                    mode.show_status(if agent_id == "main" {
                        JsString::from("Main thread selected")
                    } else {
                        js_format!("Agent selected: {}", agent_id)
                    });
                }
            });
        });
        let mode = self.ui_id.get();
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode, |mode| mode.restore_editor());
        });
        let mode = self.ui_id.get();
        let on_inactive: Rc<dyn Fn(AgentSnapshot)> = Rc::new(move |agent| {
            with_mode(mode, |mode| {
                mode.show_status(crate::core::multi_agent_store::format_inactive_agent_selection_message(
                    &agent,
                ));
            });
        });
        let switcher = AgentSwitcherComponent::new(agents, selected, on_select, on_cancel, on_inactive);
        self.show_selector(component(switcher));
    }

    fn show_selector(&self, selector: ComponentRef) {
        let focus = Rc::clone(&selector);
        self.show_selector_with_focus(selector, focus);
    }

    fn show_selector_with_focus(&self, selector: ComponentRef, focus: ComponentRef) {
        self.editor_container.borrow_mut().clear();
        self.editor_container.borrow_mut().add_child(Rc::clone(&selector));
        self.ui.set_focus(Some(focus));
        self.ui.request_render();
    }

    fn restore_editor(&self) {
        self.editor_container.borrow_mut().clear();
        self.editor_container
            .borrow_mut()
            .add_child(Rc::clone(&self.editor_handle.borrow()));
        let editor_ref = Rc::clone(&self.editor_handle.borrow());
        self.ui.set_focus(Some(editor_ref));
        self.ui.request_render();
    }

    fn update_available_provider_count(&self) -> Result<(), CallbackError> {
        let models = self.get_model_candidates()?;
        let unique_providers: HashSet<&str> = models.iter().map(|model| model.provider.as_str()).collect();
        self.footer_data_provider
            .set_available_provider_count(unique_providers.len() as f64);
        Ok(())
    }

    fn persist_enabled_models_for_selector(&self, enabled_ids: EnabledIds, available_model_count: usize) {
        let enabled_patterns = match enabled_ids {
            None => None,
            Some(ids) if ids.len() == available_model_count => None,
            Some(ids) => Some(ids),
        };
        let project_enabled_models =
            self.settings(|settings| settings.get_project_settings().get("enabledModels").cloned());
        let (patterns, scope) =
            resolve_enabled_models_persist_target(project_enabled_models.as_ref(), enabled_patterns);
        if let Err(error) = self.settings_mut(|settings| settings.set_enabled_models(patterns.as_deref(), scope)) {
            self.show_error(error.message());
            return;
        }
        self.show_status("Model selection saved to settings");
    }

    async fn show_models_selector(&self) -> Result<(), CallbackError> {
        let session = self.session();
        let runtime = session.model_registry().clone();
        // Frozen interactive-mode.ts:6154–6156 propagates refresh before discovery.
        runtime.refresh()?;
        let available_models = runtime.get_available()?;
        if available_models.is_empty() {
            self.show_status("No models available");
            return Ok(());
        }

        let session_scoped_models = session.scoped_models();
        let current_scope = if !session_scoped_models.is_empty() {
            Some(session_scoped_models)
        } else {
            self.settings(|settings| settings.get_enabled_models())
                .filter(|patterns| !patterns.is_empty())
                .map(|patterns| resolve_model_scope_from_models(&patterns, &available_models).scoped_models)
        };
        let current_enabled_ids = current_scope
            .as_ref()
            .map(|scope| scope.iter().map(scoped_model_id).collect());
        let pattern_mapper = Rc::new(create_scoped_model_pattern_mapper(current_scope.as_deref()));
        let mode_id = self.ui_id.get();
        let available_model_count = available_models.len();
        let change_pattern_mapper = Rc::clone(&pattern_mapper);
        let persist_pattern_mapper = Rc::clone(&pattern_mapper);
        let callbacks = ModelsCallbacks {
            on_change: Rc::new(move |enabled_ids: EnabledIds| {
                let enabled_patterns = change_pattern_mapper(enabled_ids);
                let scoped_models = match enabled_patterns {
                    Some(patterns) if !patterns.is_empty() && patterns.len() < available_model_count => {
                        let models = session
                            .model_registry()
                            .get_available()
                            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error.into()));
                        resolve_model_scope_from_models(&patterns, &models).scoped_models
                    }
                    _ => Vec::new(),
                };
                session.set_scoped_models(scoped_models);
                with_mode(mode_id, |mode| {
                    mode.update_available_provider_count()
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                    mode.ui.request_render();
                });
            }),
            on_persist: Rc::new(move |enabled_ids| {
                let enabled_patterns = persist_pattern_mapper(enabled_ids);
                with_mode(mode_id, |mode| {
                    mode.persist_enabled_models_for_selector(enabled_patterns, available_model_count);
                });
            }),
            on_cancel: Rc::new(move || {
                with_mode(mode_id, |mode| {
                    mode.restore_editor();
                    mode.ui.request_render();
                });
            }),
        };
        let selector = ScopedModelsSelectorComponent::new(
            ModelsConfig {
                all_models: available_models,
                enabled_model_ids: current_enabled_ids,
            },
            callbacks,
        );
        self.show_selector(component(selector));
        Ok(())
    }

    fn resolve_viewed_session_target(
        &self,
    ) -> Result<Arc<dyn crate::core::extensions::types::ViewedSessionMutationTarget>, CallbackError> {
        let Some(agent_id) = self.child_view.borrow().as_ref().map(|view| view.agent_id.clone()) else {
            return Ok(Arc::new(
                crate::bundled_extensions::agents_core::session_factories::AgentSessionMutationTarget::new(
                    self.session(),
                ),
            ));
        };
        let resolver = self.session_mutation_target_resolver.borrow().clone();
        let target = match resolver {
            Some(resolve) => resolve().map_err(CallbackError::from)?,
            None => None,
        };
        match target {
            Some(ResolvedMutationTarget::Interactive(target)) => Ok(target),
            Some(ResolvedMutationTarget::Core(_)) => Err(CallbackError::new(js_format!(
                "Agent {} does not support interactive session mutation",
                agent_id
            ))),
            None => Err(CallbackError::new(js_format!(
                "Agent {} is not a live session mutation target",
                agent_id
            ))),
        }
    }

    fn get_model_candidates(&self) -> Result<Vec<Model>, CallbackError> {
        let session = self.resolve_viewed_session_target()?;
        let scoped = session.scoped_models();
        // Frozen5965 is outside the getter-only catch at5966–5969.
        let model_registry = session.model_registry();
        model_registry.refresh()?;
        Ok(list_selectable_models(&model_registry, &scoped).unwrap_or_default()) // Frozen registry-only catch.
    }

    fn show_model_selector(&self, initial_search: Option<&JsString>) -> Result<(), CallbackError> {
        let session = self.resolve_viewed_session_target()?;
        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(&Model)> = Rc::new(move |model| {
            let model = model.clone();
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    let result = match mode.resolve_viewed_session_target() {
                        Ok(target) => target.set_model(model.clone()).await.map_err(CallbackError::from),
                        Err(error) => Err(error),
                    };
                    mode.restore_editor();
                    match result {
                        Ok(_) => {
                            if let Err(error) = mode.finish_model_selection(&model) {
                                mode.show_error(error.message);
                            }
                        }
                        Err(error) => mode.show_error(error.message),
                    }
                });
            });
        });
        let on_cancel = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        let selector = ModelSelectorComponent::new(
            self.ui.clone(),
            session.model(),
            (*session.model_registry()).clone(),
            session.scoped_models(),
            on_select,
            on_cancel,
            initial_search,
        );
        self.show_selector(selector);
        Ok(())
    }

    fn finish_model_selection(&self, model: &Model) -> Result<(), CallbackError> {
        self.refresh_selected_agent_footer_override()?;
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        self.show_status(js_format!("Model: {}", model.id));
        let mode_id = self.ui_id.get();
        let warning_model = model.clone();
        tokio::task::spawn_local(async move {
            if let Some(mode) = with_mode(mode_id, |mode| mode) {
                mode.maybe_warn_about_anthropic_subscription_auth(Some(warning_model))
                    .await;
            }
        });
        self.check_daxnuts_easter_egg(model);
        Ok(())
    }

    async fn handle_model_command(&self, search_term: Option<JsString>) -> Result<(), CallbackError> {
        let Some(search) = search_term.filter(|term| !term.is_empty()) else {
            return self.show_model_selector(None);
        };
        let model = find_exact_model_reference_match(&search, &self.get_model_candidates()?);
        let Some(model) = model else {
            return self.show_model_selector(Some(&search));
        };
        let result = match self.resolve_viewed_session_target() {
            Ok(target) => target.set_model(model.clone()).await.map_err(CallbackError::from),
            Err(error) => Err(error),
        };
        match result {
            Ok(_) => {
                if let Err(error) = self.finish_model_selection(&model) {
                    self.show_error(error.message);
                }
            }
            Err(error) => self.show_error(error.message),
        }
        Ok(())
    }

    async fn cycle_model(&self, direction: CycleDirection) {
        let target = match self.resolve_viewed_session_target() {
            Ok(target) => target,
            Err(error) => {
                self.show_error(error.message);
                return;
            }
        };
        match target.cycle_model(direction).await {
            Ok(Some(result)) => {
                if let Err(error) = self.refresh_selected_agent_footer_override() {
                    self.show_error(error.message);
                    return;
                }
                self.footer.borrow_mut().invalidate();
                self.update_editor_border_color();
                let thinking = if result.model.reasoning
                    && result.thinking_level != pi_agent_core::harness::types::ThinkingLevel::Off
                {
                    js_format!(" (thinking: {})", result.thinking_level.as_str())
                } else {
                    JsString::default()
                };
                let name = if result.model.name.is_empty() {
                    JsString::from(&result.model.id)
                } else {
                    result.model.name.clone()
                };
                self.show_status(&js_format!("Switched to {}{}", name, thinking));
                self.maybe_warn_about_anthropic_subscription_auth(Some(result.model))
                    .await;
            }
            Ok(None) => {
                self.show_status("No other model in scope; use /scoped-models to choose models to cycle");
            }
            Err(error) => self.show_error(error.message),
        }
    }

    async fn handle_open_external_editor(&self) -> Result<(), CallbackError> {
        let command = self.settings(|settings| settings.get_external_editor_command());
        if command.is_empty() {
            self.show_warning("No editor configured. Set externalEditor in settings.json or $VISUAL/$EDITOR.");
            return Ok(());
        }
        let text = self.editor().borrow().get_expanded_text()?;
        let directory = pi_js_compat::node_os::tmpdir();
        let timestamp = pi_js_compat::number::js_number_to_string(js_now_millis());
        let path = node_join(directory, js_format!("pi-editor-{}.pi.md", timestamp));
        let operation = self.edit_external_editor_file(&command, &text, &path).await;
        let _ = std::fs::remove_file(encode_node_utf8(&path));
        self.ui.start()?;
        self.ui.request_render_force();
        operation
    }

    async fn edit_external_editor_file(
        &self,
        command: &JsString,
        text: &JsString,
        path: &JsString,
    ) -> Result<(), CallbackError> {
        use pi_js_compat::node_error::NativeNodeError;
        use pi_js_compat::node_fs::{
            NodeReadApi, node_file_write_error_record, node_fs_error_record, node_path_argument_error,
            node_read_error_record,
        };
        use std::io::Write as _;
        if let Some(error) = node_path_argument_error(path) {
            return Err(CallbackError::from(NativeNodeError::from(error)));
        }
        std::fs::write(encode_node_utf8(path), encode_node_utf8(text))
            .map_err(|error| CallbackError::from(NativeNodeError::from(node_fs_error_record(&error, "open", path))))?;
        self.ui.stop()?;
        let banner = js_format!(
            "Launching external editor: {}\nPi will resume when the editor exits.\n",
            command
        );
        std::io::stdout()
            .write_all(encode_node_utf8(&banner).as_bytes())
            .map_err(|error| CallbackError::from(NativeNodeError::from(node_file_write_error_record(&error))))?;
        if spawn_external_editor(command, path).await? {
            let bytes = std::fs::read(encode_node_utf8(path)).map_err(|error| {
                CallbackError::from(NativeNodeError::from(node_read_error_record(
                    &error,
                    path,
                    NodeReadApi::ReadFileSync,
                )))
            })?;
            let content = JsString::from(String::from_utf8_lossy(&bytes).as_ref());
            let content = content.strip_suffix('\n').unwrap_or(content);
            self.editor().borrow_mut().set_text(&content)?;
        }
        Ok(())
    }

    async fn handle_follow_up(&self) -> Result<(), CallbackError> {
        let text = self.editor().borrow().get_expanded_text()?.trim().to_owned();
        if text.is_empty() {
            return Ok(());
        }
        let session = self.session();
        if session.is_compacting() {
            if self.is_extension_command(&text) {
                self.add_submitted_text_to_history(&text)?;
                self.editor().borrow_mut().set_text(&JsString::default())?;
                session
                    .prompt(&text, PromptOptions::default())
                    .await
                    .map_err(CallbackError::from)?;
            } else {
                self.queue_compaction_message(text, "followUp")?;
            }
            return Ok(());
        }
        if session.is_streaming() {
            self.submit_streaming_prompt(&text, StreamingBehavior::FollowUp).await?;
        } else {
            // Frozen setEditorComponent assigns this same callback to custom editors (:3045).
            let on_submit = self.default_editor.borrow_mut().editor_mut().on_submit.clone();
            if let Some(on_submit) = on_submit {
                self.editor().borrow_mut().set_text(&JsString::default())?;
                on_submit(&text);
            }
        }
        Ok(())
    }

    fn queue_compaction_message(&self, text: JsString, mode: &'static str) -> Result<(), CallbackError> {
        self.compaction_queued_messages
            .borrow_mut()
            .push(CompactionQueuedMessage {
                text: text.clone(),
                mode,
            });
        self.add_submitted_text_to_history(&text)?;
        self.editor().borrow_mut().set_text(&JsString::default())?;
        self.update_pending_messages_display();
        self.show_status("Queued message for after compaction");
        Ok(())
    }

    async fn submit_streaming_prompt(&self, text: &JsString, behavior: StreamingBehavior) -> Result<(), CallbackError> {
        self.add_submitted_text_to_history(text)?;
        self.editor().borrow_mut().set_text(&JsString::default())?;
        let session = self.session();
        let options = PromptOptions {
            streaming_behavior: Some(behavior),
            ..PromptOptions::default()
        };
        let result = session.prompt(text, options).await;
        self.cleanup_or_show_error(&session, text, result);
        self.update_pending_messages_display();
        self.ui.request_render();
        Ok(())
    }

    fn handle_dequeue(&self) -> Result<(), CallbackError> {
        let restored = self.restore_queued_messages_to_editor(false)?;
        if restored == 0 {
            self.show_status("No queued messages to restore");
        } else {
            self.show_status(&js_format!(
                "Restored {} queued message{} to editor",
                restored,
                if restored > 1 { "s" } else { "" }
            ));
        }
        Ok(())
    }

    fn clear_all_queues(&self) -> (Vec<JsString>, Vec<JsString>) {
        let (mut steering, mut follow_up) = self.session().clear_queue();
        let compaction = std::mem::take(&mut *self.compaction_queued_messages.borrow_mut());
        steering.extend(
            compaction
                .iter()
                .filter(|message| message.mode == "steer")
                .map(|message| message.text.clone()),
        );
        follow_up.extend(
            compaction
                .into_iter()
                .filter(|message| message.mode == "followUp")
                .map(|message| message.text),
        );
        (steering, follow_up)
    }

    fn restore_queued_messages_to_editor(&self, abort: bool) -> Result<usize, CallbackError> {
        let (steering, follow_up) = self.clear_all_queues();
        let queued: Vec<_> = steering.into_iter().chain(follow_up).collect();
        if queued.is_empty() {
            self.update_pending_messages_display();
            if abort {
                self.session().agent().abort();
            }
            return Ok(0);
        }
        let queued_text = JsString::join(queued.iter(), "\n\n");
        let current_text = self.editor().borrow().get_expanded_text()?;
        let text = JsString::join(
            [queued_text, current_text]
                .into_iter()
                .filter(|text| !text.trim().is_empty()),
            "\n\n",
        );
        self.editor().borrow_mut().set_text(&text)?;
        self.update_pending_messages_display();
        if abort {
            self.session().agent().abort();
        }
        Ok(queued.len())
    }

    async fn cancel_streaming_and_submit_queued_messages(&self) -> Result<(), CallbackError> {
        let session = self.session();
        let compaction_queue_empty = self.compaction_queued_messages.borrow().is_empty();
        if session.pending_message_count() == 0 && compaction_queue_empty {
            self.update_pending_messages_display();
            return session.abort().await.map_err(CallbackError::from);
        }
        let queued_text = {
            let mut queued = self.compaction_queued_messages.borrow_mut();
            let text = JsString::join(queued.iter().map(|message| message.text.clone()), "\n\n");
            queued.clear();
            text
        };
        let current = self.editor().borrow().get_expanded_text()?;
        let combined = JsString::join(
            [queued_text, current]
                .into_iter()
                .filter(|text| !text.trim().is_empty()),
            "\n\n",
        );
        self.editor().borrow_mut().set_text(&JsString::default())?;
        self.update_pending_messages_display();
        session
            .interrupt(&combined, pi_ai::types::InputSource::Interactive)
            .await
            .map_err(CallbackError::from)
    }

    async fn handle_bash_command(&self, command: JsString, exclude_from_context: bool) {
        use crate::core::extensions::types::UserBashEvent;
        let session = self.session();
        let cwd = session.session_manager().get_cwd().clone();
        let interception = match session
            .extension_runner()
            .emit_user_bash(&UserBashEvent {
                command: command.clone(),
                exclude_from_context,
                cwd,
            })
            .await
        {
            Ok(interception) => interception,
            Err(_) => return,
        };
        let complete = interception
            .as_ref()
            .and_then(|event| event.result.as_ref())
            .map(|value| {
                pi_js_compat::js_json::from_value::<crate::core::bash_executor::BashResult>(value)
                    .unwrap_or_else(|error| throw_uncaught(ERROR, format!("Invalid user_bash result: {error}")))
            });
        let render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let mut bash_component = BashExecutionComponent::new(
            command.clone(),
            render,
            exclude_from_context,
            BashExecutionOptions {
                show_elapsed: complete.as_ref().map(|_| false),
            },
        );
        bash_component.set_expanded(self.tool_output_expanded.get());
        let bash = component(bash_component);
        if session.is_streaming() {
            self.pending_messages_container.borrow_mut().add_child(Rc::clone(&bash));
            self.pending_bash_components.borrow_mut().push(Rc::clone(&bash));
        } else {
            self.chat_container.borrow_mut().add_child(Rc::clone(&bash));
        }
        self.active_bash_components.borrow_mut().push(Rc::clone(&bash));
        if let Some(result) = complete {
            self.append_bash_output(&result.output);
            Self::complete_bash_view(&bash, &result);
            session.record_bash_result(&command, &result, Some(exclude_from_context));
            self.invalidate_footer_after_bash_result(exclude_from_context);
            self.active_bash_components
                .borrow_mut()
                .retain(|active| !Rc::ptr_eq(active, &bash));
            self.ui.request_render();
            return;
        }
        self.set_prompt_activity(PromptActivitySource::Bash, true);
        self.ui.request_render();
        let sender = self.ui_sender.clone();
        let on_chunk: crate::core::bash_executor::BashChunkCallback = Arc::new(move |chunk| {
            sender
                .send(UiRequest::BashOutput(chunk.clone()))
                .map_err(|_| CallbackError::new("Interactive UI is not available"))
        });
        let result = session
            .execute_bash(
                &command,
                Some(on_chunk),
                crate::core::agent_session::ExecuteBashOptions {
                    exclude_from_context: Some(exclude_from_context),
                    operations: interception.and_then(|event| event.operations),
                },
            )
            .await;
        // Flush the final queued chunk before dropping the active output target.
        if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
            mode.handle_ui_requests().await;
        }
        match result {
            Ok(result) => {
                self.invalidate_footer_after_bash_result(exclude_from_context);
                Self::complete_bash_view(&bash, &result);
            }
            Err(error) => {
                if let Some(view) = bash
                    .borrow_mut()
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
                {
                    view.set_complete(None, false, None, None);
                }
                self.show_error(&js_format!("Bash command failed: {}", error.message()));
            }
        }
        self.active_bash_components
            .borrow_mut()
            .retain(|active| !Rc::ptr_eq(active, &bash));
        self.set_prompt_activity(PromptActivitySource::Bash, false);
        self.ui.request_render();
    }

    fn invalidate_footer_after_bash_result(&self, excluded: bool) {
        if !self.session().is_streaming() && !excluded {
            self.footer.borrow_mut().invalidate();
        }
    }

    fn complete_bash_view(component: &ComponentRef, result: &crate::core::bash_executor::BashResult) {
        if let Some(view) = component
            .borrow_mut()
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
        {
            view.set_complete(
                result.exit_code,
                result.cancelled,
                result
                    .truncated
                    .then(|| crate::core::tools::truncate::TruncationResult {
                        content: result.output.clone(),
                        truncated: true,
                        truncated_by: None,
                        total_lines: 0,
                        total_bytes: 0,
                        output_lines: 0,
                        output_bytes: 0,
                        last_line_partial: false,
                        first_line_exceeds_limit: false,
                        max_lines: 0.0,
                        max_bytes: 0.0,
                    }),
                result.full_output_path.clone(),
            );
        }
    }

    async fn handle_compact_command(&self, custom_instructions: Option<JsString>) {
        self.stop_working_loader();
        self.status_container.borrow_mut().clear();
        let session = self.session();
        let saved = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = Arc::clone(&saved);
        let subscription = session.subscribe(Arc::new(move |event| {
            if matches!(event,AgentSessionEvent::CompactionEnd(event) if event.result.is_some()) {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }));
        let result = session.compact(custom_instructions.as_ref()).await;
        session.unsubscribe(subscription);
        if let Err(error) = result
            && saved.load(std::sync::atomic::Ordering::SeqCst)
        {
            self.show_error(error.message());
        }
    }

    fn rebuild_chat_after_compaction(&self, result: &crate::core::compaction::CompactionResult) {
        let timestamp = pi_js_compat::date::to_iso_string(self.now_millis() as i64).into();
        self.rebuild_chat_after_compaction_at(result, timestamp);
    }

    fn rebuild_chat_after_compaction_at(
        &self,
        result: &crate::core::compaction::CompactionResult,
        timestamp: JsString,
    ) {
        let entries = self.session().session_manager().build_context_entries();
        *self.live_compaction_display.borrow_mut() =
            crate::core::session_manager::get_latest_compaction_entry(&entries).map(|entry| LiveCompactionDisplay {
                entry_id: entry.id().expect("compaction entries have IDs").clone(),
                result: result.clone(),
                timestamp: timestamp.clone(),
            });
        self.chat_container.borrow_mut().clear();
        let message = crate::core::messages::create_compaction_summary_message(
            result.summary.clone(),
            result.tokens_before,
            timestamp,
            &crate::core::messages::CompactionSummaryOptions {
                duration_ms: result.duration_ms,
                tokens_after: result.estimated_tokens_after,
                kept_from_previous_context_tokens: result.kept_from_previous_context_tokens,
                compacted_result_tokens: result.compacted_result_tokens,
                ..Default::default()
            },
        );
        self.add_message_to_chat(&message, false);
        let non_compaction_entries: Vec<_> = entries
            .into_iter()
            .filter(|entry| entry.entry_type() != "compaction")
            .collect();
        self.render_session_entries(&non_compaction_entries);
    }

    fn render_edited_compaction_summary(&self, entry_id: &JsString, summary: &JsString) {
        let live_display = self.live_compaction_display.borrow().clone();
        if let Some(mut live_display) = live_display.filter(|display| &display.entry_id == entry_id) {
            live_display.result.summary = summary.clone();
            self.rebuild_chat_after_compaction_at(&live_display.result, live_display.timestamp);
            return;
        }
        self.chat_container.borrow_mut().clear();
        self.render_initial_messages();
    }

    async fn deliver_compaction_message(
        &self,
        message: &CompactionQueuedMessage,
    ) -> Result<(), crate::core::agent_session::AgentSessionError> {
        let session = self.session();
        if self.is_extension_command(&message.text) {
            session.prompt(&message.text, PromptOptions::default()).await
        } else if message.mode == "followUp" {
            session.follow_up(&message.text, None).await
        } else {
            session.steer(&message.text, None).await
        }
    }

    fn show_compaction_queue_delivery_error(&self, error: &crate::core::agent_session::AgentSessionError) {
        self.show_error(&js_format!("Failed to send queued message: {}", error.message()));
    }

    fn restore_compaction_queue(&self, queued: Vec<CompactionQueuedMessage>, error: &JsString) {
        self.session().clear_queue();
        let count = queued.len();
        *self.compaction_queued_messages.borrow_mut() = queued;
        self.update_pending_messages_display();
        self.show_error(&js_format!(
            "Failed to send queued message{}: {}",
            if count > 1 { "s" } else { "" },
            error
        ));
    }

    /// Remove the queued batch and its preview before returning the asynchronous delivery.
    fn flush_compaction_queue(self: &Rc<Self>, will_retry: bool) -> impl std::future::Future<Output = ()> + 'static {
        let queued = std::mem::take(&mut *self.compaction_queued_messages.borrow_mut());
        if !queued.is_empty() {
            self.update_pending_messages_display();
        }
        let mode = Rc::clone(self);
        async move { mode.deliver_compaction_queue(queued, will_retry).await }
    }

    async fn deliver_compaction_queue(&self, queued: Vec<CompactionQueuedMessage>, will_retry: bool) {
        if queued.is_empty() {
            return;
        }
        if will_retry {
            self.deliver_compaction_queue_on_retry(&queued).await;
            self.update_pending_messages_display();
            return;
        }

        let first_prompt = queued
            .iter()
            .position(|message| !self.is_extension_command(&message.text));
        let Some(first_prompt) = first_prompt else {
            self.prompt_compaction_queue_messages(&queued).await;
            return;
        };
        self.prompt_compaction_queue_messages(&queued[..first_prompt]).await;

        let result = self
            .deliver_compaction_prompt_suffix(&queued[first_prompt..], queued.clone())
            .await;
        if result.is_err() {
            self.restore_compaction_queue(
                queued,
                &JsString::from("Queued prompt ended before reporting its preflight result"),
            );
            return;
        }
        self.update_pending_messages_display();
    }

    async fn deliver_compaction_queue_on_retry(&self, queued: &[CompactionQueuedMessage]) {
        for message in queued {
            if let Err(error) = self.deliver_compaction_message(message).await {
                self.show_compaction_queue_delivery_error(&error);
            }
        }
    }

    async fn prompt_compaction_queue_messages(&self, messages: &[CompactionQueuedMessage]) {
        let session = self.session();
        for message in messages {
            if let Err(error) = session.prompt(&message.text, PromptOptions::default()).await {
                self.show_compaction_queue_delivery_error(&error);
            }
        }
    }

    async fn deliver_compaction_prompt_suffix(
        &self,
        messages: &[CompactionQueuedMessage],
        restore_queue: Vec<CompactionQueuedMessage>,
    ) -> Result<(), crate::modes::interactive::compaction_queue_delivery::CompactionQueueDeliveryError> {
        let on_delivery_error = create_compaction_queue_delivery_error_handler(self.ui_id.get());
        let on_prompt_error = create_compaction_queue_prompt_error_handler(self.ui_id.get(), restore_queue);
        let prompt_session = self.session();
        let prompt = move |message, preflight_result| {
            prompt_compaction_queue_message(prompt_session.clone(), message, preflight_result)
        };

        deliver_compaction_queue_prompts(
            messages,
            |message| self.is_extension_command(&message.text),
            |message| Box::pin(async move { self.deliver_compaction_message(&message).await }),
            prompt,
            on_prompt_error,
            on_delivery_error,
        )
        .await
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

    fn reset_extension_ui(&self) -> Result<(), CallbackError> {
        self.clear_extension_editor_dialogs();
        self.restore_editor();
        self.clear_extension_overlays();
        self.clear_extension_terminal_input_listeners();
        self.set_extension_footer(None);
        self.set_default_extension_footer(None);
        self.set_extension_header(None)?;
        self.clear_extension_widgets();
        self.footer_data_provider.clear_extension_statuses();
        self.footer.borrow_mut().invalidate();
        self.autocomplete_provider_wrappers.borrow_mut().clear();
        self.set_custom_editor_component(None)?;
        self.setup_autocomplete_provider();
        self.default_editor.borrow_mut().on_extension_shortcut = None;
        self.update_terminal_title();
        *self.interaction.working_message.borrow_mut() = None;
        self.interaction.working_visible.set(true);
        self.set_working_indicator(None);
        *self.interaction.hidden_thinking_label.borrow_mut() = "Thinking...".into();
        Ok(())
    }

    fn open_extension_editor_dialog(&self, dialog: ExtensionEditorDialog) {
        if self.extension_editor_dialogs.borrow().is_empty() {
            let restore = crate::modes::interactive::editor_dialog_restore::capture_editor_dialog_restore(
                Rc::clone(&self.editor_container),
                Rc::clone(&self.ui),
            );
            *self.interaction.restore_extension_editor_slot.borrow_mut() = Some(restore);
        }
        self.extension_editor_dialogs.borrow_mut().push(dialog);
        self.show_top_extension_editor_dialog();
    }

    fn close_extension_editor_dialog(&self, token: &Arc<()>) {
        let dialog = {
            let mut dialogs = self.extension_editor_dialogs.borrow_mut();
            let Some(index) = dialogs.iter().position(|dialog| Arc::ptr_eq(&dialog.token, token)) else {
                return;
            };
            dialogs.remove(index)
        };
        drop(dialog.abort);
        (dialog.dispose)();
        if self.extension_editor_dialogs.borrow().is_empty() {
            if let Some(restore) = self.interaction.restore_extension_editor_slot.borrow_mut().take() {
                restore();
            }
        } else {
            self.show_top_extension_editor_dialog();
        }
    }

    fn abort_extension_editor_dialog(&self, token: &Arc<()>) {
        let on_cancel = self
            .extension_editor_dialogs
            .borrow()
            .iter()
            .find(|dialog| Arc::ptr_eq(&dialog.token, token))
            .and_then(|dialog| dialog.abort.as_ref())
            .map(|abort| Rc::clone(&abort.on_cancel));
        if let Some(on_cancel) = on_cancel {
            on_cancel();
        }
    }

    fn clear_extension_editor_dialogs(&self) {
        let dialogs = std::mem::take(&mut *self.extension_editor_dialogs.borrow_mut());
        for dialog in dialogs.into_iter().rev() {
            drop(dialog.abort);
            (dialog.dispose)();
        }
        if let Some(restore) = self.interaction.restore_extension_editor_slot.borrow_mut().take() {
            restore();
        }
    }

    fn show_top_extension_editor_dialog(&self) {
        let top = self
            .extension_editor_dialogs
            .borrow()
            .last()
            .map(|dialog| Rc::clone(&dialog.component));
        if let Some(top) = top {
            self.editor_container.borrow_mut().clear();
            self.editor_container.borrow_mut().add_child(Rc::clone(&top));
            self.ui.set_focus(Some(top));
            self.ui.request_render();
        }
    }

    fn extension_editor_dialog_disposer(component: ComponentRef) -> Rc<dyn Fn()> {
        Rc::new(move || Self::dispose_extension_editor_component(Rc::clone(&component)))
    }

    fn dispose_extension_editor_component(component: ComponentRef) {
        // A dialog can close from its own input callback while that component is borrowed.
        let Ok(mut component) = component.try_borrow_mut() else {
            tokio::task::spawn_local(async move {
                component.borrow_mut().dispose();
            });
            return;
        };
        component.dispose();
    }

    fn close_extension_overlay(&self, overlay: &Rc<RefCell<Option<OverlayHandle>>>) {
        let registration = {
            let mut registrations = self.interaction.extension_overlays.borrow_mut();
            let Some(index) = registrations
                .iter()
                .position(|registration| Rc::ptr_eq(&registration.overlay, overlay))
            else {
                return;
            };
            registrations.remove(index)
        };
        Self::dispose_extension_overlay(registration);
    }

    fn clear_extension_overlays(&self) {
        let registrations = std::mem::take(&mut *self.interaction.extension_overlays.borrow_mut());
        for registration in registrations.into_iter().rev() {
            Self::dispose_extension_overlay(registration);
        }
    }

    fn dispose_extension_overlay(registration: ExtensionOverlayRegistration) {
        let overlay = registration.overlay.borrow_mut().take();
        if let Some(overlay) = overlay {
            overlay.hide();
        }
        registration.component.dispose();
    }

    async fn rebind_current_session(self: &Rc<Self>, render_before_bind: bool) -> Result<(), CallbackError> {
        self.clear_child_agent_view();
        if let Some(store) = &self.multi_agent_store {
            store.clear_selected_agent_view();
        }
        if let Some((session, id)) = self.unsubscribe.borrow_mut().take() {
            session.unsubscribe(id);
        }
        self.cancel_partial_update_render();
        self.apply_runtime_settings()?;
        if render_before_bind {
            self.render_current_session_state();
            self.subscribe_to_agent();
            self.bind_extensions().await?;
        } else {
            self.bind_extensions().await?;
            self.subscribe_to_agent();
        }
        self.update_available_provider_count()?;
        self.update_editor_border_color();
        self.update_terminal_title();
        self.update_terminal_current_directory();
        Ok(())
    }

    fn apply_runtime_settings(&self) -> Result<(), CallbackError> {
        let timeout = self
            .settings(|settings| settings.get_http_idle_timeout_ms())
            .map_err(CallbackError::from)?;
        *self.http_fetch.borrow_mut() = Some(crate::core::http_dispatcher::configure_http_dispatcher(timeout as f64)?);
        self.footer.borrow_mut().set_session(Arc::new(self.session()));
        self.footer
            .borrow_mut()
            .set_auto_compact_enabled(self.session().auto_compaction_enabled());
        self.footer_data_provider.set_cwd(self.cwd())?;
        self.interaction
            .hide_thinking_block
            .set(self.settings(|settings| settings.get_hide_thinking_block()));
        self.interaction
            .output_pad
            .set(self.settings(|settings| settings.get_output_pad()) as usize);
        self.ui
            .set_show_hardware_cursor(self.settings(|settings| settings.get_show_hardware_cursor()));
        self.ui
            .set_clear_on_shrink(self.settings(|settings| settings.get_clear_on_shrink()));
        self.apply_editor_runtime_settings();
        Ok(())
    }

    fn apply_editor_runtime_settings(&self) {
        let padding = self.settings(|settings| settings.get_editor_padding_x()).max(0.0) as usize;
        let visible = self
            .settings(|settings| settings.get_autocomplete_max_visible())
            .max(0.0) as usize;
        self.default_editor.borrow_mut().set_padding_x(padding);
        self.default_editor.borrow_mut().set_autocomplete_max_visible(visible);
        let editor = self.editor();
        if !Rc::ptr_eq(
            &editor,
            &(self.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>),
        ) {
            editor.borrow_mut().set_padding_x(padding);
            editor.borrow_mut().set_autocomplete_max_visible(visible);
        }
    }

    fn render_current_session_state(&self) {
        self.pending_compaction_summary_edit_id.borrow_mut().take();
        self.live_compaction_display.borrow_mut().take();
        self.dispose_active_bash_components();
        self.loaded_resources_container.borrow_mut().clear();
        self.chat_container.borrow_mut().clear();
        if let Some(region) = self.transcript_tail_region.borrow().as_ref() {
            region.clear();
        }
        self.transcript_tail_container.borrow_mut().clear();
        self.pending_messages_container.borrow_mut().clear();
        self.compaction_queued_messages.borrow_mut().clear();
        self.interaction.streaming_component.borrow_mut().take();
        self.interaction.streaming_message.borrow_mut().take();
        self.clear_pending_tool_components();
        self.render_initial_messages();
    }

    async fn handle_reload_command(&self) {
        if self.session().is_streaming() {
            self.show_warning("Wait for the current response to finish before reloading.");
            return;
        }
        if self.session().is_compacting() {
            self.show_warning("Wait for compaction to finish before reloading.");
            return;
        }
        self.reset_extension_ui()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        let reload_box = self.build_reload_box();
        let previous_editor = self.editor_handle.borrow().clone();
        self.mount_reload_editor(reload_box);
        self.ui.request_render_force();
        tokio::task::yield_now().await;

        let restored = Arc::new(AtomicBool::new(false));
        let mode_id = self.ui_id.get();
        let before_session_start = Arc::new({
            let restored = restored.clone();
            move || {
                with_mode(mode_id, |mode| mode.restore_chat_before_reload_start(&restored))
                    .expect("reload requires its live UI owner");
                Box::pin(async {}) as pi_ai::request::BoxFuture<'static, ()>
            }
        });
        let result = async {
            self.runtime.reload(Some(before_session_start)).await?;
            self.restore_chat_before_reload_start(&restored);
            let timeout = self
                .settings(|settings| settings.get_http_idle_timeout_ms())
                .map_err(CallbackError::from)?;
            *self.http_fetch.borrow_mut() =
                Some(crate::core::http_dispatcher::configure_http_dispatcher(timeout as f64)?);
            self.keybindings.clone().reload();
            self.expand_active_header()?;
            let registered = self
                .session()
                .resource_loader()
                .get_themes()
                .themes
                .into_iter()
                .map(Arc::new)
                .collect();
            crate::modes::interactive::theme::set_registered_themes(registered)
                .map_err(|error| CallbackError::from_error(error.message(), error))?;
            self.theme_controller.borrow_mut().apply_from_settings();
            self.apply_editor_runtime_settings();
            self.ui
                .set_show_hardware_cursor(self.settings(|settings| settings.get_show_hardware_cursor()));
            self.ui
                .set_clear_on_shrink(self.settings(|settings| settings.get_clear_on_shrink()));
            self.setup_autocomplete_provider();
            self.setup_extension_shortcuts();
            self.show_loaded_resources(false, true)?;
            let saved_project_trust = self.maybe_save_implicit_project_trust_after_reload()?;
            self.show_config_file_errors();
            self.show_status(if saved_project_trust {
                "Reloaded keybindings, extensions, skills, prompts, themes; saved project trust"
            } else {
                "Reloaded keybindings, extensions, skills, prompts, themes"
            });
            Ok::<(), CallbackError>(())
        }
        .await;
        match result {
            Ok(()) => self.mount_reload_editor(self.editor_handle.borrow().clone()),
            Err(error) => {
                self.mount_reload_editor(previous_editor);
                self.show_error(&js_format!("Reload failed: {}", error.message));
            }
        }
    }

    fn maybe_save_implicit_project_trust_after_reload(&self) -> Result<bool, CallbackError> {
        use crate::core::trust_manager::{ProjectTrustDecision, has_trust_requiring_project_resources};
        let cwd = self.cwd();
        if self.auto_trust_on_reload_cwd.borrow().as_ref() != Some(&cwd) {
            return Ok(false);
        }
        if !self.settings(|settings| settings.is_project_trusted())
            || !has_trust_requiring_project_resources(&cwd).map_err(CallbackError::from)?
        {
            return Ok(false);
        }
        let store = ProjectTrustStore::new(&self.runtime.services().agent_dir).map_err(CallbackError::from)?;
        let save = || -> Result<bool, crate::core::trust_manager::TrustError> {
            if store.get(&cwd)? != ProjectTrustDecision::Unknown {
                self.auto_trust_on_reload_cwd.borrow_mut().take();
                return Ok(false);
            }
            store.set(&cwd, ProjectTrustDecision::Trusted)?;
            self.auto_trust_on_reload_cwd.borrow_mut().take();
            Ok(true)
        };
        match save() {
            Ok(saved) => Ok(saved),
            Err(error) => {
                self.show_warning(&js_format!(
                    "Could not save project trust after reload: {}",
                    error.message()
                ));
                Ok(false)
            }
        }
    }

    fn restore_chat_before_reload_start(&self, restored: &AtomicBool) {
        if restored.load(Ordering::SeqCst) {
            return;
        }
        self.interaction
            .hide_thinking_block
            .set(self.settings(|settings| settings.get_hide_thinking_block()));
        self.interaction
            .output_pad
            .set(self.settings(|settings| settings.get_output_pad() as usize));
        self.rebuild_chat_from_messages();
        restored.store(true, Ordering::SeqCst);
    }

    fn mount_reload_editor(&self, editor: ComponentRef) {
        self.editor_container.borrow_mut().clear();
        self.editor_container.borrow_mut().add_child(editor.clone());
        self.ui.set_focus(Some(editor));
        self.ui.request_render();
    }

    fn build_reload_box(&self) -> ComponentRef {
        let border_color = Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Border, text)));
        let mut reload_box = Container::new();
        reload_box.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color.clone(),
        )));
        reload_box.add_child(component(Spacer::new(1)));
        reload_box.add_child(component(Text::new(
            with_theme(|theme| {
                theme.fg(
                    ThemeColor::Muted,
                    "Reloading keybindings, extensions, skills, prompts, themes...",
                )
            }),
            1,
            0,
        )));
        reload_box.add_child(component(Spacer::new(1)));
        reload_box.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color,
        )));
        component(reload_box)
    }

    async fn handle_export_command(&self, text: JsString) {
        let path = Self::path_command_argument(&text, &JsString::from("/export"));
        let result = if path.as_ref().is_some_and(|path| path.ends_with(".jsonl")) {
            self.session().export_to_jsonl(path.as_ref())
        } else {
            self.session().export_to_html(path.as_ref()).await
        };
        match result {
            Ok(path) => self.show_status(&js_format!("Session exported to: {}", path)),
            Err(error) => {
                let message = match CallbackError::from(error).thrown_value() {
                    AbortReason::Error(error) | AbortReason::DomException(error) => error.message.clone(),
                    AbortReason::Value(_) => "Unknown error".into(),
                };
                self.show_error(&js_format!("Failed to export session: {}", message));
            }
        }
    }

    async fn handle_import_command(&self, text: JsString) -> Result<(), CallbackError> {
        let path = Self::path_command_argument(&text, &JsString::from("/import"));
        let Some(path) = path.filter(|path| !path.is_empty()) else {
            self.show_error("Usage: /import <path.jsonl>");
            return Ok(());
        };
        let confirmed = self
            .show_extension_confirm(
                &"Import session".into(),
                &js_format!("Replace current session with {}?", path),
            )
            .await;
        if !confirmed {
            self.show_status("Import cancelled");
            return Ok(());
        }
        self.clear_session_transition_status();
        match self.runtime.import_from_jsonl(&path, None).await {
            Ok(result) => self.show_import_result(&path, result.cancelled),
            Err(error) => self.handle_import_rejection(&path, error).await?,
        }
        Ok(())
    }

    fn clear_session_transition_status(&self) {
        if let Some(loader) = self.loading_animation.borrow_mut().take() {
            stop_loader(&loader);
        }
        self.status_container.borrow_mut().clear();
    }

    fn show_import_result(&self, path: &JsString, cancelled: bool) {
        if cancelled {
            self.show_status("Import cancelled");
        } else {
            self.show_status(&js_format!("Session imported from: {}", path));
        }
    }

    async fn handle_import_rejection(&self, path: &JsString, error: CallbackError) -> Result<(), CallbackError> {
        let issue = error
            .original
            .as_ref()
            .and_then(|source| source.downcast_ref::<crate::core::session_cwd::MissingSessionCwdError>())
            .map(|error| error.issue.clone());
        if let Some(issue) = issue {
            self.retry_import_in_current_cwd(path, &issue).await?;
        } else if error
            .original
            .as_ref()
            .is_some_and(|source| source.is::<crate::core::agent_session_runtime::SessionImportFileNotFoundError>())
        {
            self.show_error(&js_format!("Failed to import session: {}", error.message));
        } else {
            self.handle_fatal_runtime_error(&"Failed to import session".into(), error);
        }
        Ok(())
    }

    async fn retry_import_in_current_cwd(
        &self,
        path: &JsString,
        issue: &crate::core::session_cwd::SessionCwdIssue,
    ) -> Result<(), CallbackError> {
        let confirmed = self
            .show_extension_confirm(
                &"Session cwd not found".into(),
                &crate::core::session_cwd::format_missing_session_cwd_prompt(issue),
            )
            .await;
        if !confirmed || issue.fallback_cwd.is_empty() {
            self.show_status("Import cancelled");
            return Ok(());
        }
        let result = self.runtime.import_from_jsonl(path, Some(&issue.fallback_cwd)).await?;
        self.show_import_result(path, result.cancelled);
        Ok(())
    }

    fn path_command_argument(text: &JsString, command: &JsString) -> Option<JsString> {
        let rest = text.strip_prefix(js_format!("{} ", command))?.trim_start();
        let first = *rest.units().first()?;
        if first == u16::from(b'\"') || first == u16::from(b'\'') {
            let closing = rest.units()[1..].iter().position(|unit| *unit == first)? + 1;
            return Some(rest.slice(1, closing));
        }
        let end = rest
            .units()
            .iter()
            .position(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
            .unwrap_or(rest.len());
        Some(rest.slice(0, end))
    }

    async fn handle_share_command(&self) {
        self.handle_share_command_with_program(&JsString::from("gh")).await;
    }

    fn share_failure_message(error: &JsString) -> JsString {
        JsString::from("Failed to create gist: ") + error
    }

    /// Share flow with an explicit `gh` program; production passes `"gh"`.
    async fn handle_share_command_with_program(&self, gh_program: &JsString) {
        use crate::core::share_gist::{check_gh_status, upload_session_gist};

        if let Err(message) = check_gh_status(gh_program) {
            self.show_error(message);
            return;
        }
        let (loader, restore_editor) = self.mount_share_loader();
        let signal = loader.borrow().signal();
        let result = upload_session_gist(&self.session(), gh_program, Some(&signal)).await;
        if signal.aborted() {
            return;
        }
        restore_editor();
        match result {
            Ok(gist) => self.show_status(&js_format!("Share URL: {}\nGist: {}", gist.url, gist.gist_url)),
            Err(error) => self.show_error(Self::share_failure_message(&error.message)),
        }
    }

    fn mount_share_loader(&self) -> (Rc<RefCell<BorderedLoader>>, Rc<dyn Fn()>) {
        let request_render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let loader = Rc::new(RefCell::new(BorderedLoader::new(
            request_render,
            crate::modes::interactive::theme::current_theme(),
            "Creating gist...",
            BorderedLoaderOptions::default(),
        )));
        let restore_editor = self.share_editor_restore_callback(&loader);
        let abort_restore = Rc::clone(&restore_editor);
        let mode_id = self.ui_id.get();
        loader.borrow_mut().set_on_abort(Some(Rc::new(move || {
            abort_restore();
            with_mode(mode_id, |mode| mode.show_status("Share cancelled"));
        })));
        self.show_selector(component(SharedBorderedLoader(Rc::clone(&loader))));
        (loader, restore_editor)
    }

    fn share_editor_restore_callback(&self, loader: &Rc<RefCell<BorderedLoader>>) -> Rc<dyn Fn()> {
        let restored = Cell::new(false);
        let loader = Rc::downgrade(loader);
        let mode_id = self.ui_id.get();
        Rc::new(move || {
            if restored.replace(true) {
                return;
            }
            if let Some(loader) = loader.upgrade() {
                loader.borrow_mut().dispose();
            }
            with_mode(mode_id, |mode| mode.restore_editor());
        })
    }

    async fn handle_copy_command(&self) {
        let Some(text) = self.session().get_last_assistant_text() else {
            self.show_error("No agent messages to copy yet.");
            return;
        };
        match crate::utils::clipboard::copy_to_clipboard(
            &text,
            &crate::utils::clipboard_image::ClipboardEnvironment::from_process(),
            None,
        )
        .await
        {
            Ok(()) => {
                self.show_status("Copied last agent message to clipboard");
            }
            Err(error) => self.show_error(error.message()),
        }
    }

    fn handle_name_command(&self, args: &JsString) -> Result<(), CallbackError> {
        let name = args.trim();
        let session = self.session();
        if name.is_empty() {
            if let Some(current) = session
                .session_manager()
                .get_session_name()
                .filter(|name| !name.is_empty())
            {
                self.append_command_output(with_theme(|theme| {
                    theme.fg(ThemeColor::Dim, &js_format!("Session name: {}", current))
                }));
            } else {
                self.show_warning("Usage: /name <name>");
            }
            self.ui.request_render();
            return Ok(());
        }
        session
            .set_session_name(Some(&name), None)
            .map_err(CallbackError::from)?;
        let stored = session.session_manager().get_session_name();
        self.warn_if_name_normalized(&name, stored.as_ref());
        self.append_command_output(with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                &js_format!("Session name set: {}", stored.as_ref().unwrap_or(&name)),
            )
        }));
        self.ui.request_render();
        Ok(())
    }

    fn warn_if_name_normalized(&self, requested: &JsString, stored: Option<&JsString>) {
        if stored == Some(requested) {
            return;
        }
        let requested_json = pi_js_compat::js_json::stringify_lossless(&JsValue::String(requested.clone()));
        let stored_json = stored
            .map(|name| pi_js_compat::js_json::stringify_lossless(&JsValue::String(name.clone())))
            .unwrap_or_else(|| "undefined".into());
        self.show_warning(&js_format!(
            "Session name was normalized from {} to {}",
            requested_json,
            stored_json
        ));
    }

    fn handle_unname_command(&self) -> Result<(), CallbackError> {
        self.session().clear_session_name().map_err(CallbackError::from)?;
        self.append_command_output(with_theme(|theme| theme.fg(ThemeColor::Dim, "Session name removed")));
        self.ui.request_render();
        Ok(())
    }

    fn append_command_output(&self, text: JsString) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.chat_container
            .borrow_mut()
            .add_child(component(Text::new(text, 1, 0)));
    }

    fn handle_session_command(&self) {
        let stats = self.session().get_session_stats();
        let name = self.session().session_manager().get_session_name();
        let info = format_session_info(&stats, name.as_ref());
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.chat_container
            .borrow_mut()
            .add_child(component(Text::new(info, 1, 0)));
        self.ui.request_render();
    }

    fn handle_tools_command(&self) {
        let session = self.session();
        let tools = session
            .get_all_tools()
            .into_iter()
            .map(|tool| crate::core::extensions::types::ToolInfo {
                name: tool.name,
                description: tool.description,
                parameters: tool.parameters,
                prompt_guidelines: Some(tool.prompt_guidelines),
                source_info: tool.source_info,
            })
            .collect::<Vec<_>>();
        let info = crate::cli::list_tools::format_tool_inventory(&tools, &session.get_active_tool_names());
        self.append_command_output(info);
        self.ui.request_render();
    }

    fn handle_extensions_command(&self) {
        let info = crate::cli::list_extensions::format_extension_inventory(
            &self.session().resource_loader().get_extensions().extensions,
        );
        self.append_command_output(info);
        self.ui.request_render();
    }

    fn get_changelog_for_display(&self) -> Result<Option<JsString>, crate::config::ConfigError> {
        if self.session().agent().message_count() != 0 {
            return Ok(None);
        }
        let last_version = self.settings(|settings| settings.get_last_changelog_version().cloned());
        let changelog_path = crate::config::get_changelog_path()?;
        let version = self.version.clone();
        let display = changelog_display_for(last_version.as_ref(), Path::new(&encode_node_utf8(&changelog_path)));
        if display.update_version {
            self.settings_mut(|settings| settings.set_last_changelog_version(&version));
            self.report_install_telemetry(&version);
        }
        Ok(display.markdown)
    }

    fn report_install_telemetry(&self, version: &JsString) {
        if pi_js_compat::process_env::get("PI_OFFLINE").is_some_and(|value| !value.is_empty()) {
            return;
        }
        if !crate::core::telemetry::is_install_telemetry_enabled(&self.session().settings_manager(), None) {
            return;
        }
        let Some(fetch) = self.http_fetch.borrow().clone() else {
            return;
        };
        let url = js_format!(
            "https://pi.dev/api/report-install?version={}",
            pi_js_compat::string::encode_uri_component(version)
                .unwrap_or_else(|error| throw_uncaught("URIError", error.to_string()))
        );
        let user_agent = crate::utils::pi_user_agent::get_pi_user_agent(&version.into());
        tokio::task::spawn_local(async move {
            let signal = pi_js_compat::abort::AbortSignal::timeout(5000.0).expect("valid constant timeout");
            let request = HttpRequest {
                method: "GET".into(),
                url: encode_node_utf8(&url),
                headers: vec![("User-Agent".into(), encode_node_utf8(&user_agent))],
                body: None,
            };
            let _ = fetch.fetch(request, Some(signal)).await;
        });
    }

    fn show_startup_notices_if_needed(&self) {
        if self.startup_notices_shown.get() {
            return;
        }
        self.startup_notices_shown.set(true);

        let Some(markdown) = self
            .changelog_markdown
            .borrow()
            .clone()
            .filter(|markdown| !markdown.is_empty())
        else {
            return;
        };
        if !self.chat_container.borrow().children().is_empty() {
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        }
        let border_color = Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Border, text)));
        self.chat_container
            .borrow_mut()
            .add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
                border_color.clone(),
            )));
        if self.settings(|settings| settings.get_collapse_changelog()) {
            let version_match = Regex::new(r"##\s+\[?(\d+\.\d+\.\d+)\]?")
                .expect("changelog version regex")
                .captures(&markdown)
                .and_then(|captures| captures.get(1).map(|value| value.text()));
            let latest_version = version_match.unwrap_or_else(|| self.version.clone());
            let condensed = js_format!(
                "Updated to v{}. Use {} to view full changelog.",
                latest_version,
                with_theme(|theme| theme.bold("/changelog"))
            );
            self.chat_container
                .borrow_mut()
                .add_child(component(Text::new(condensed, 1, 0)));
        } else {
            self.chat_container.borrow_mut().add_child(component(Text::new(
                with_theme(|theme| theme.bold(theme.fg(ThemeColor::Accent, "What's New"))),
                1,
                0,
            )));
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
            self.chat_container.borrow_mut().add_child(component(
                pi_tui::components::markdown::Markdown::with_shared_theme(
                    markdown.trim().to_owned(),
                    1,
                    0,
                    self.markdown_theme(),
                    None,
                    pi_tui::components::markdown::MarkdownOptions::default(),
                ),
            ));
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        }
        self.chat_container
            .borrow_mut()
            .add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
                border_color,
            )));
    }

    fn read_hotkeys_markdown(&self) -> JsString {
        use crate::modes::interactive::components::keybinding_hints::{KeyTextFormatOptions, format_key_text};
        let mut hotkeys = JsString::join(
            [read_navigation_hotkeys(), read_editing_hotkeys(), read_other_hotkeys()],
            "\n",
        );
        let shortcuts = self
            .session()
            .extension_runner()
            .get_shortcuts(&self.keybindings.get_effective_config());
        if !shortcuts.is_empty() {
            hotkeys.push_str("\n**Extensions**\n| Key | Action |\n|-----|--------|\n");
            for (key, shortcut) in shortcuts {
                let description = shortcut.description.as_ref().unwrap_or(&shortcut.extension_path);
                let key = format_key_text(key, KeyTextFormatOptions { capitalize: true });
                hotkeys.push_str(js_format!("| `{}` | {} |\n", key, description));
            }
        }
        hotkeys
    }

    fn handle_hotkeys_command(&self) {
        self.append_markdown_command("Keyboard Shortcuts", self.read_hotkeys_markdown().trim());
    }

    fn append_markdown_command(&self, title: &str, markdown: JsString) {
        let border_color = Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Border, text)));
        let mut chat = self.chat_container.borrow_mut();
        chat.add_child(component(Spacer::new(1)));
        chat.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color.clone(),
        )));
        chat.add_child(component(Text::new(
            with_theme(|theme| theme.bold(theme.fg(ThemeColor::Accent, title))),
            1,
            0,
        )));
        chat.add_child(component(Spacer::new(1)));
        chat.add_child(component(pi_tui::components::markdown::Markdown::with_shared_theme(
            markdown,
            1,
            1,
            self.markdown_theme(),
            None,
            pi_tui::components::markdown::MarkdownOptions::default(),
        )));
        chat.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color,
        )));
        drop(chat);
        self.ui.request_render();
    }

    fn handle_changelog_command(&self) -> Result<(), CallbackError> {
        let path = crate::config::get_changelog_path().map_err(CallbackError::from)?;
        let mut entries = crate::utils::changelog::parse_changelog(&encode_node_utf8(&path));
        entries.reverse();
        let markdown = if entries.is_empty() {
            "No changelog entries found.".into()
        } else {
            JsString::join(
                entries.iter().map(|entry| {
                    let version = format!("{}.{}.{}", entry.major, entry.minor, entry.patch);
                    JsString::from(crate::utils::changelog::normalize_changelog_links_for_entry(
                        &entry.content,
                        &version,
                    ))
                }),
                "\n\n",
            )
        };
        self.append_markdown_command("What's New", markdown);
        Ok(())
    }

    async fn handle_cd_command(&self, text: JsString) {
        let args = crate::core::prompt_templates::parse_command_args(text.slice(3.min(text.len()), text.len()).trim());
        let path = match args.as_slice() {
            [path] if !path.is_empty() => path,
            _ => {
                self.show_error("Usage: /cd <path>");
                return;
            }
        };
        let path = match resolve_path(path, self.cwd(), &PathInputOptions::default()) {
            Ok(path) => path,
            Err(error) => {
                self.show_error(error.message());
                return;
            }
        };
        let runtime = self.runtime.clone();
        match runtime
            .relocate(&path, Some(self.create_project_trust_context(&path)))
            .await
        {
            Ok(()) => {
                self.show_status(&js_format!("Changed working directory to {}", self.cwd()));
            }
            Err(error) => self.show_error(&error.message),
        }
    }

    async fn handle_clone_command(&self) -> Result<(), CallbackError> {
        let leaf_id = self.session().session_manager().get_leaf_id().cloned();
        let Some(leaf_id) = leaf_id else {
            self.show_status("Nothing to clone yet");
            return Ok(());
        };
        let runtime = self.runtime.clone();
        match runtime
            .fork(&leaf_id, crate::core::agent_session_runtime::ForkPosition::At, None)
            .await
        {
            Ok(result) if !result.cancelled => {
                self.editor().borrow_mut().set_text(&JsString::from(""))?;
                self.show_status("Cloned to new session");
            }
            Ok(_) => {
                drop(runtime);
                self.ui.request_render();
            }
            Err(error) => self.show_error(&error.message),
        }
        Ok(())
    }

    fn show_user_message_selector(&self) {
        let session = self.session();
        let user_messages = session.get_user_messages_for_forking();
        if user_messages.is_empty() {
            self.show_status("No messages to fork from");
            return;
        }
        let initial_selected_id = user_messages.last().map(|message| message.entry_id.clone());
        let messages: Vec<UserMessageItem> = user_messages
            .into_iter()
            .map(|message| UserMessageItem {
                id: message.entry_id,
                text: message.text,
            })
            .collect();
        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |entry_id: JsString| {
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    mode.fork_from_entry(&entry_id).await;
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        let selector = UserMessageSelectorComponent::new(messages, on_select, on_cancel, initial_selected_id.as_ref());
        let focus = selector.get_message_list();
        self.show_selector_with_focus(component(selector), focus);
    }

    async fn fork_from_entry(&self, entry_id: &JsString) {
        let status = self
            .runtime
            .fork(entry_id, crate::core::agent_session_runtime::ForkPosition::Before, None)
            .await
            .and_then(|result| {
                if result.cancelled {
                    return Ok(None);
                }
                self.pending_compaction_summary_edit_id.borrow_mut().take();
                self.live_compaction_display.borrow_mut().take();
                self.editor()
                    .borrow_mut()
                    .set_text(&result.selected_text.unwrap_or_default())?;
                Ok(Some("Forked to new session"))
            });
        self.restore_editor();
        match status {
            Ok(Some(message)) => self.show_status(message),
            Ok(None) => {}
            Err(error) => self.show_error(&error.message),
        }
    }

    fn show_tree_selector(&self, initial_selected_id: Option<JsString>, filter_mode: Option<TreeFilterMode>) {
        let session = self.session();
        let (tree, real_leaf_id) = {
            let manager = session.session_manager();
            (manager.get_tree(), manager.get_leaf_id().cloned())
        };
        let initial_filter_mode =
            filter_mode.unwrap_or_else(|| self.settings(|settings| settings.get_tree_filter_mode()));
        if tree.is_empty() {
            self.show_status("No entries in session");
            return;
        }

        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString, FilterMode)> = Rc::new(move |entry_id: JsString, selected_filter_mode| {
            let selected_filter_mode = match selected_filter_mode {
                FilterMode::Default => TreeFilterMode::Default,
                FilterMode::NoTools => TreeFilterMode::NoTools,
                FilterMode::UserOnly => TreeFilterMode::UserOnly,
                FilterMode::LabeledOnly => TreeFilterMode::LabeledOnly,
                FilterMode::All => TreeFilterMode::All,
            };
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    mode.handle_tree_selection(entry_id, selected_filter_mode)
                        .await
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        let on_label_change: crate::modes::interactive::components::tree_selector::LabelEditHandler =
            Rc::new(move |entry_id: &JsString, label: Option<&JsString>| {
                with_mode(mode_id, |mode| {
                    if let Err(error) = mode.session().session_manager().append_label_change(entry_id, label) {
                        mode.show_error(error.message());
                    }
                    mode.ui.request_render();
                });
            });
        let selector = TreeSelectorComponent::new(
            tree,
            real_leaf_id,
            self.ui.terminal().borrow().rows() as f64,
            on_select,
            on_cancel,
            Some(on_label_change),
            crate::modes::interactive::components::tree_selector::TreeSelectorOptions {
                initial_selected_id,
                initial_filter_mode: Some(tree_filter_mode(initial_filter_mode)),
            },
        );
        self.show_selector(component(selector));
    }

    async fn handle_tree_selection(
        &self,
        entry_id: JsString,
        initial_filter_mode: TreeFilterMode,
    ) -> Result<(), CallbackError> {
        let selected_entry = self.session().session_manager().get_entry(&entry_id).cloned();
        if let Some(entry) = selected_entry
            .as_ref()
            .and_then(SessionEntry::as_compaction)
            .map(|entry| entry.into_owned())
        {
            self.restore_editor();
            if entry.provider_native.is_some() {
                self.materialize_compaction_summary_for_edit(entry, initial_filter_mode)
                    .await;
            } else {
                self.start_compaction_summary_edit(&entry, entry.summary.clone())?;
            }
            return Ok(());
        }
        if self.session().session_manager().get_leaf_id() == Some(&entry_id) {
            self.restore_editor();
            self.show_status("Already at this point");
            return Ok(());
        }

        self.restore_editor();
        let Some((wants_summary, custom_instructions)) = self.ask_branch_summary().await else {
            self.show_tree_selector(Some(entry_id), Some(initial_filter_mode));
            return Ok(());
        };

        if self.session().is_streaming() {
            self.restore_queued_messages_to_editor(true)?;
            if let Err(error) = self.session().abort().await {
                self.show_error(error.message());
            }
        }

        let mode_id = self.ui_id.get();
        let original_on_escape = self.default_editor.borrow().on_escape.clone();
        let summary_loader = wants_summary.then(|| self.start_branch_summary_loader(mode_id));

        let result = self
            .session()
            .navigate_tree(
                &entry_id,
                crate::core::agent_session::NavigateTreeOptions {
                    summarize: Some(wants_summary),
                    custom_instructions,
                    replace_instructions: None,
                    label: None,
                },
            )
            .await;

        match result {
            Ok(result) if result.aborted == Some(true) => {
                self.show_status("Branch summarization cancelled");
                self.show_tree_selector(Some(entry_id), Some(initial_filter_mode));
            }
            Ok(result) if result.cancelled => {
                self.show_status("Navigation cancelled");
            }
            Ok(result) => self.show_tree_navigation_result(result.editor_text)?,
            Err(error) => self.show_error(error.message()),
        }

        if let Some(loader) = summary_loader {
            stop_loader(&loader);
            self.status_container.borrow_mut().remove_child(&loader);
            self.set_prompt_activity(PromptActivitySource::BranchSummary, false);
        }
        self.default_editor.borrow_mut().on_escape = original_on_escape;
        Ok(())
    }

    async fn ask_branch_summary(&self) -> Option<(bool, Option<JsString>)> {
        let mut wants_summary = false;
        let mut custom_instructions: Option<JsString> = None;
        if !self.settings(|settings| settings.get_branch_summary_skip_prompt()) {
            loop {
                let choice = self
                    .show_extension_selector(
                        &JsString::from("Summarize branch?"),
                        &[
                            JsString::from("No summary"),
                            JsString::from("Summarize"),
                            JsString::from("Summarize with custom prompt"),
                        ],
                    )
                    .await;
                let choice = choice?;
                wants_summary = choice != "No summary";
                if choice == "Summarize with custom prompt" {
                    match self
                        .show_extension_editor(&JsString::from("Custom summarization instructions"), None)
                        .await
                    {
                        Some(text) => custom_instructions = Some(text),
                        None => continue,
                    }
                }
                break;
            }
        }
        Some((wants_summary, custom_instructions))
    }

    fn start_branch_summary_loader(&self, mode_id: usize) -> ComponentRef {
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            with_mode(mode_id, |mode| mode.session().abort_branch_summary());
        }));
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.start_summary_loader(mode_id, "Summarizing branch...", PromptActivitySource::BranchSummary)
    }

    fn start_summary_loader(&self, mode_id: usize, message: &str, source: PromptActivitySource) -> ComponentRef {
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| mode.ui.request_render());
        });
        let interrupt_key = crate::modes::interactive::components::keybinding_hints::key_text("app.interrupt");
        let mut loader = Loader::new(
            request_render,
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            js_format!("{} ({} to cancel)", message, interrupt_key),
            Some(hidden_loader_indicator()),
        );
        loader.start();
        let loader = component(loader);
        self.status_container.borrow_mut().add_child(Rc::clone(&loader));
        self.set_prompt_activity(source, true);
        self.ui.request_render();
        loader
    }

    fn start_compaction_summary_edit(&self, entry: &CompactionEntry, summary: JsString) -> Result<(), CallbackError> {
        if !self.editor().borrow().get_text()?.trim().is_empty() {
            self.show_warning("Clear the editor before editing a compaction summary");
            return Ok(());
        }
        *self.pending_compaction_summary_edit_id.borrow_mut() = Some(entry.id.clone());
        self.editor().borrow_mut().set_text(&summary)?;
        self.show_status("Editing compaction summary");
        self.ui.request_render();
        Ok(())
    }

    fn submit_pending_compaction_summary_edit(&self, summary: &JsString) -> Result<bool, CallbackError> {
        let Some(entry_id) = self.pending_compaction_summary_edit_id.borrow().clone() else {
            return Ok(false);
        };
        if let Err(error) = self.session().update_compaction_summary(&entry_id, &summary.into()) {
            self.show_error(error.message());
            return Ok(true);
        }
        *self.pending_compaction_summary_edit_id.borrow_mut() = None;
        self.add_submitted_text_to_history(summary)?;
        self.editor().borrow_mut().set_text(&JsString::from(""))?;
        self.render_edited_compaction_summary(&entry_id, summary);
        self.show_status("Compaction summary updated");
        self.ui.request_render();
        Ok(true)
    }

    async fn materialize_compaction_summary_for_edit(
        &self,
        entry: CompactionEntry,
        initial_filter_mode: TreeFilterMode,
    ) {
        let mode_id = self.ui_id.get();
        let original_on_escape = self.default_editor.borrow().on_escape.clone();
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.session().abort_compaction_summary_materialization()
            });
        }));
        self.status_container.borrow_mut().clear();
        let loader = self.start_summary_loader(
            mode_id,
            "Loading compaction summary...",
            PromptActivitySource::SummaryMaterialization,
        );

        let outcome = match self.session().materialize_compaction_summary(&entry.id).await {
            Ok(crate::core::compaction::MaterializeCompactionSummaryResult::Summary(summary)) => Ok(summary),
            Ok(crate::core::compaction::MaterializeCompactionSummaryResult::Aborted) => {
                Err(Some(JsString::from("Compaction summary loading cancelled")))
            }
            Err(error) => Err(Some(error.message().to_owned())),
        };
        stop_loader(&loader);
        self.status_container.borrow_mut().clear();
        self.set_prompt_activity(PromptActivitySource::SummaryMaterialization, false);
        self.default_editor.borrow_mut().on_escape = original_on_escape;

        match outcome {
            Ok(summary) => self
                .start_compaction_summary_edit(&entry, summary)
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error)),
            Err(message) => {
                if let Some(message) = message {
                    if message == "Compaction summary loading cancelled" {
                        self.show_status(&message);
                    } else {
                        self.show_error(&message);
                    }
                }
                self.show_tree_selector(Some(entry.id), Some(initial_filter_mode));
            }
        }
    }

    async fn show_extension_selector(&self, title: &JsString, options: &[JsString]) -> Option<JsString> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        let _ = self.ui_sender.send(UiRequest::Select {
            title: title.to_owned(),
            options: options.to_vec(),
            timeout: None,
            signal: None,
            respond,
        });
        receiver.await.ok().flatten()
    }

    async fn show_extension_editor(&self, title: &JsString, prefill: Option<&JsString>) -> Option<JsString> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        let _ = self.ui_sender.send(UiRequest::Editor {
            title: title.to_owned(),
            prefill: prefill.cloned(),
            respond,
        });
        receiver.await.ok().flatten()
    }

    /// Frozen renameSessionFromSelector: the active session renames through the live session,
    /// other sessions through the control DB.
    fn rename_session_from_selector(&self, path: &JsString, next_name: Option<&JsString>) -> Result<(), JsString> {
        let Some(control_db_path) = self.options.control_db_path.as_ref() else {
            return Ok(());
        };
        let session = self.session();
        let is_active = session.session_manager().get_session_file() == Some(path);
        if !is_active {
            return crate::core::session_control_db::write_session_name(control_db_path, path, next_name, None)
                .map(|_| ())
                .map_err(|error| error.message().clone());
        }
        session
            .set_session_name(next_name.filter(|name| !name.is_empty()), None)
            .map(|_| ())
            .map_err(|error| error.message().clone())
    }

    fn show_session_selector(&self) {
        let session = self.session();
        let (cwd, session_dir, current_file) = {
            let manager = session.session_manager();
            (
                manager.get_cwd().to_owned(),
                manager.get_session_dir().to_owned(),
                manager.get_session_file().cloned(),
            )
        };
        let control_db_path = self.options.control_db_path.clone();
        let mode_id = self.ui_id.get();
        let (current_loader, all_loader, archived_loader) =
            Self::session_list_loaders(&session, &cwd, &session_dir, &control_db_path);

        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |path: JsString| {
            with_mode(mode_id, |mode| {
                mode.close_session_selector();
                tokio::task::spawn_local(async move {
                    if let Err(error) = mode.handle_resume_session(&path, None).await {
                        mode.show_error(&error.message);
                    }
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.close_session_selector();
                mode.ui.request_render();
            });
        });
        let on_exit: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    mode.shutdown().await;
                });
            });
        });
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| mode.ui.request_render());
        });
        let rename_session: RenameSessionFn = Rc::new(move |path: JsString, next_name: Option<JsString>| {
            let result = with_mode(mode_id, |mode| {
                mode.rename_session_from_selector(&path, next_name.as_ref())
            });
            Box::pin(async move { result.unwrap_or(Ok(())) })
        });

        let selector = Rc::new(tokio::sync::Mutex::new(SessionSelectorComponent::new(
            current_loader,
            all_loader,
            on_select,
            on_cancel,
            on_exit,
            request_render,
            crate::modes::interactive::components::session_selector::SessionSelectorOptions {
                rename_session: Some(rename_session),
                show_rename_hint: Some(true),
                keybindings: Some(self.keybindings.clone()),
                control_db_path,
                archived_sessions_loader: Some(archived_loader),
                current_session_file_path: current_file.as_ref(),
            },
        )));
        *self.active_session_selector.borrow_mut() = Some(Rc::clone(&selector));
        self.show_selector(component(SharedSessionSelector(selector)));
    }

    fn close_session_selector(&self) {
        let selector = self.active_session_selector.borrow_mut().take();
        self.restore_editor();
        // Frozen promises, including a confirmed deletion, continue after the selector closes.
        if let Some(selector) = selector {
            tokio::task::spawn_local(async move {
                selector.lock().await.run_pending_action().await;
            });
        }
    }

    fn session_list_loaders(
        session: &AgentSession,
        cwd: &JsString,
        session_dir: &JsString,
        control_db_path: &Option<JsString>,
    ) -> (SessionListLoader, SessionListLoader, SessionListLoader) {
        let apply = Rc::new(sort_named_sessions_first);

        let current_loader: SessionListLoader = {
            let apply = Rc::clone(&apply);
            let cwd = cwd.clone();
            let session_dir = session_dir.clone();
            let control_db_path = control_db_path.clone();
            Rc::new(move |progress: Option<ProgressCallback>| {
                let mut progress_fn =
                    progress.map(|callback| move |loaded: usize, total: usize| callback(loaded as f64, total as f64));
                let result = crate::core::session_manager::SessionManager::list(
                    &cwd,
                    Some(&session_dir),
                    progress_fn
                        .as_mut()
                        .map(|callback| callback as &mut dyn FnMut(usize, usize)),
                    control_db_path.as_ref(),
                )
                .map_err(|error| error.message().clone());
                let applied = result.map(|sessions| apply(sessions));
                Box::pin(async move { applied })
            })
        };
        let all_loader: SessionListLoader = {
            let session = session.clone();
            let apply = Rc::clone(&apply);
            let session_dir = session_dir.clone();
            let control_db_path = control_db_path.clone();
            Rc::new(move |progress: Option<ProgressCallback>| {
                let mut progress_fn =
                    progress.map(|callback| move |loaded: usize, total: usize| callback(loaded as f64, total as f64));
                let result = session
                    .session_manager()
                    .uses_default_session_dir()
                    .and_then(|uses_default_dir| {
                        let dir = (!uses_default_dir).then(|| session_dir.clone());
                        crate::core::session_manager::SessionManager::list_all(
                            dir.as_ref(),
                            progress_fn
                                .as_mut()
                                .map(|callback| callback as &mut dyn FnMut(usize, usize)),
                            control_db_path.as_ref(),
                        )
                    })
                    .map_err(|error| error.message().clone());
                let applied = result.map(|sessions| apply(sessions));
                Box::pin(async move { applied })
            })
        };
        // Archived keeps recent ordering; named sessions are not promoted there (frozen interactive-mode.ts:5881).
        let archived_loader: SessionListLoader = {
            let session = session.clone();
            let session_dir = session_dir.clone();
            let control_db_path = control_db_path.clone();
            Rc::new(move |_progress: Option<ProgressCallback>| {
                let result = session
                    .session_manager()
                    .uses_default_session_dir()
                    .and_then(|uses_default_dir| {
                        let dir = (!uses_default_dir).then(|| session_dir.clone());
                        crate::core::session_manager::SessionManager::list_archived(
                            dir.as_ref(),
                            control_db_path.as_ref(),
                        )
                    })
                    .map_err(|error| error.message().clone());
                Box::pin(async move { result })
            })
        };
        (current_loader, all_loader, archived_loader)
    }

    async fn poll_active_session_selector(&self) {
        let Some(selector) = self.active_session_selector.borrow().clone() else {
            return;
        };
        if selector.lock().await.poll(Instant::now()) {
            self.ui.request_render();
        }
    }

    async fn start_resumed_run_at_startup(self: &Rc<Self>) {
        let session = self.session();
        let agent_start_signal = Arc::new(tokio::sync::Notify::new());
        let signal_agent_start = Arc::clone(&agent_start_signal);
        let subscription = session.subscribe(Arc::new(move |event| {
            if matches!(event, AgentSessionEvent::Agent(AgentEvent::AgentStart)) {
                signal_agent_start.notify_one();
            }
        }));
        let mode = Rc::clone(self);
        let continuation = tokio::task::spawn_local(async move {
            if let Err(error) = mode.continue_interrupted_resumed_session().await {
                let message = match error.thrown_value() {
                    AbortReason::Error(error) | AbortReason::DomException(error) => error.message,
                    AbortReason::Value(_) => "Unknown error occurred".into(),
                };
                mode.show_error(message);
            }
        });
        // The source returns on AgentStart while the continuation promise keeps running.
        tokio::select! {
            _ = agent_start_signal.notified() => {}
            _ = continuation => {}
        }
        session.unsubscribe(subscription);
    }

    async fn continue_interrupted_resumed_session(&self) -> Result<(), CallbackError> {
        let session = self.session();
        let extension_requested_continuation = session.consume_resume_continuation_request();
        if !extension_requested_continuation
            && !crate::core::agent_session::should_continue_interrupted_session(&session.messages())
        {
            return Ok(());
        }
        session.continue_run().await.map_err(CallbackError::from)
    }

    async fn handle_resume_session(
        &self,
        session_path: &JsString,
        options: Option<crate::core::extensions::types::SwitchSessionOptions>,
    ) -> Result<SessionTransitionResult, CallbackError> {
        self.clear_session_transition_status();
        let with_session = options
            .and_then(|options| options.with_session)
            .map(crate::modes::extension_actions::adapt_with_session);
        match self
            .switch_and_continue_resumed_session(session_path, with_session.clone(), None)
            .await
        {
            Ok(result) => Ok(result),
            Err(error) => self.handle_resume_rejection(session_path, with_session, error).await,
        }
    }

    async fn switch_and_continue_resumed_session(
        &self,
        session_path: &JsString,
        with_session: Option<crate::core::agent_session_runtime::ReplacedSessionCallback>,
        cwd_override: Option<JsString>,
    ) -> Result<SessionTransitionResult, CallbackError> {
        let status = if cwd_override.is_some() {
            "Resumed session in current cwd"
        } else {
            "Resumed session"
        };
        let result = self
            .runtime
            .switch_session(
                session_path,
                crate::core::agent_session_runtime::SwitchSessionOptions {
                    cwd_override,
                    with_session,
                    project_trust_context_factory: Some(self.project_trust_context_factory()),
                },
            )
            .await?;
        if !result.cancelled {
            self.continue_interrupted_resumed_session().await?;
            self.show_status(status);
        }
        Ok(SessionTransitionResult {
            cancelled: result.cancelled,
        })
    }

    // A continuation can wrap a runtime rejection in AgentSessionError. Retain the original error class.
    fn resume_error_source<E: std::error::Error + 'static>(error: &CallbackError) -> Option<&E> {
        let mut source = std::error::Error::source(error);
        while let Some(current) = source {
            if let Some(original) = current.downcast_ref::<E>() {
                return Some(original);
            }
            source = current.source();
        }
        None
    }

    async fn handle_resume_rejection(
        &self,
        session_path: &JsString,
        with_session: Option<crate::core::agent_session_runtime::ReplacedSessionCallback>,
        error: CallbackError,
    ) -> Result<SessionTransitionResult, CallbackError> {
        if Self::resume_error_source::<ControlDbError>(&error)
            .is_some_and(|source| source.kind() == ControlDbErrorKind::SessionOpenElsewhere)
        {
            return Err(error);
        }
        let issue = Self::resume_error_source::<crate::core::session_cwd::MissingSessionCwdError>(&error)
            .map(|error| &error.issue);
        let Some(issue) = issue else {
            self.handle_fatal_runtime_error(&JsString::from("Failed to resume session"), error);
        };
        let confirmed = self
            .show_extension_confirm(
                &JsString::from("Session cwd not found"),
                &crate::core::session_cwd::format_missing_session_cwd_prompt(issue),
            )
            .await;
        if !confirmed || issue.fallback_cwd.is_empty() {
            self.show_status("Resume cancelled");
            return Ok(SessionTransitionResult { cancelled: true });
        }
        // The frozen retry is inside the catch, so neither switch nor continuation errors are caught again.
        self.switch_and_continue_resumed_session(session_path, with_session, Some(issue.fallback_cwd.clone()))
            .await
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

    fn poll_auth_ui(&self) {
        loop {
            let (event, dialog, manual_code, uses_callback_server) = {
                let auth = self.auth_ui.borrow();
                let Some(state) = auth.as_ref() else {
                    return;
                };
                (
                    state.receiver.try_recv().ok(),
                    Rc::clone(&state.dialog),
                    state.manual_code.clone(),
                    state.uses_callback_server,
                )
            };
            let Some(event) = event else {
                return;
            };
            match event {
                AuthUiEvent::Notify(event) => {
                    self.notify_auth_dialog(&dialog, event, manual_code, uses_callback_server)
                }
                AuthUiEvent::Prompt(prompt, respond) => self.show_auth_prompt(&dialog, prompt, respond),
            }
        }
    }

    fn mount_auth_dialog(&self, dialog: &Rc<RefCell<LoginDialogComponent>>) {
        self.editor_container.borrow_mut().clear();
        let component: ComponentRef = component(SharedLoginDialog(Rc::clone(dialog)));
        self.editor_container.borrow_mut().add_child(Rc::clone(&component));
        self.ui.set_focus(Some(component));
        self.ui.request_render();
    }

    fn restore_auth_dialog(&self, dialog: &Rc<RefCell<LoginDialogComponent>>) {
        self.mount_auth_dialog(dialog);
    }

    fn notify_auth_dialog(
        &self,
        dialog: &Rc<RefCell<LoginDialogComponent>>,
        event: AuthEvent,
        manual_code: ManualCodePromise,
        uses_callback_server: bool,
    ) {
        let dialog = dialog.borrow();
        match event {
            AuthEvent::AuthUrl { url, instructions } => {
                dialog.show_auth(&url, instructions.as_ref());
                if uses_callback_server {
                    let input = dialog.show_manual_input(&JsString::from(
                        "Paste redirect URL below, or complete login in browser:",
                    ));
                    tokio::task::spawn_local(async move {
                        let result = match input.await {
                            Ok(value) if value.is_empty() => return,
                            Ok(value) => Ok(value),
                            Err(_) => Err(CallbackError::new("Login cancelled")),
                        };
                        manual_code.send_if_modified(|settled| {
                            if settled.is_some() {
                                return false;
                            }
                            *settled = Some(result.clone());
                            true
                        });
                    });
                }
            }
            AuthEvent::DeviceCode {
                user_code,
                verification_uri,
                interval_seconds,
                expires_in_seconds,
            } => {
                dialog.show_device_code(&pi_ai::OAuthDeviceCodeInfo {
                    user_code,
                    verification_uri,
                    interval_seconds,
                    expires_in_seconds,
                });
                dialog.show_waiting(&"Waiting for authentication...".into());
            }
            AuthEvent::Progress { message } => dialog.show_progress(&message),
        }
    }

    fn show_auth_prompt(
        &self,
        dialog: &Rc<RefCell<LoginDialogComponent>>,
        prompt: AuthPrompt,
        respond: tokio::sync::oneshot::Sender<Result<Option<JsString>, JsString>>,
    ) {
        match prompt.kind {
            AuthPromptKind::Select { message, options } => {
                let mode_id = self.ui_id.get();
                let dialog = Rc::clone(dialog);
                let respond = Rc::new(RefCell::new(Some(respond)));
                let labels: Vec<JsString> = options.iter().map(|option| option.label.clone()).collect();
                let select_respond = Rc::clone(&respond);
                let select_dialog = Rc::clone(&dialog);
                let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |label: JsString| {
                    if let Some(respond) = select_respond.borrow_mut().take() {
                        let id = options
                            .iter()
                            .find(|option| option.label == label)
                            .map(|option| option.id.clone());
                        let _ = respond.send(Ok(id));
                    }
                    with_mode(mode_id, |mode| mode.restore_auth_dialog(&select_dialog));
                });
                let cancel_respond = Rc::clone(&respond);
                let cancel_dialog = Rc::clone(&dialog);
                let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
                    respond_once(&cancel_respond, Ok(None));
                    with_mode(mode_id, |mode| mode.restore_auth_dialog(&cancel_dialog));
                });
                let selector = ExtensionSelectorComponent::new(
                    &JsString::from(&message),
                    labels,
                    on_select,
                    on_cancel,
                    ExtensionSelectorOptions::default(),
                );
                self.editor_container.borrow_mut().clear();
                let component: ComponentRef = component(selector);
                self.editor_container.borrow_mut().add_child(Rc::clone(&component));
                self.ui.set_focus(Some(component));
                self.ui.request_render();
            }
            kind => {
                self.mount_auth_dialog(dialog);
                let receiver = match kind {
                    AuthPromptKind::Text { message, placeholder } => {
                        dialog.borrow().show_prompt(&message, placeholder.as_ref())
                    }
                    AuthPromptKind::Secret { message, placeholder } => {
                        dialog.borrow().show_prompt(&message, placeholder.as_ref())
                    }
                    AuthPromptKind::ManualCode { message, .. } => dialog.borrow().show_manual_input(&message),
                    AuthPromptKind::Select { .. } => unreachable!(),
                };
                tokio::task::spawn_local(async move {
                    let result = receiver.await.map(Some).map_err(|error| error.0);
                    let _ = respond.send(result);
                });
            }
        }
    }

    async fn handle_login_command(&self, provider_id: &JsString) {
        let provider_info = self
            .session()
            .auth_storage()
            .get_oauth_providers()
            .into_iter()
            .find(|provider| provider_id == provider.id());
        let Some(provider_info) = provider_info else {
            self.show_status(js_format!("Unknown OAuth provider: {}", provider_id));
            return;
        };
        self.show_login_dialog(provider_info.id(), &JsString::from(provider_info.name()))
            .await;
    }

    fn show_login_auth_type_selector(&self) {
        let subscription_label = JsString::from("Use a subscription");
        let options = vec![subscription_label.clone(), JsString::from("Use an API key")];
        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |option| {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                let auth_type = if option == subscription_label {
                    LoginAuthType::Oauth
                } else {
                    LoginAuthType::ApiKey
                };
                mode.show_login_provider_selector(auth_type);
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        self.show_selector(component(ExtensionSelectorComponent::new(
            &JsString::from("Select authentication method:"),
            options,
            on_select,
            on_cancel,
            ExtensionSelectorOptions::default(),
        )));
    }

    fn show_login_provider_selector(&self, auth_type: LoginAuthType) {
        let provider_options = get_login_provider_options(self.session().model_registry(), Some(auth_type));
        if provider_options.is_empty() {
            let message = match auth_type {
                LoginAuthType::Oauth => "No subscription providers available.",
                LoginAuthType::ApiKey => "No API key providers available.",
            };
            self.show_status(message);
            return;
        }
        let mode_id = self.ui_id.get();
        let options_for_select = provider_options.clone();
        let on_select: Rc<dyn Fn(String)> = Rc::new(move |provider_id: String| {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                if let Some(provider_option) = options_for_select
                    .iter()
                    .find(|provider| provider.id == provider_id)
                    .cloned()
                {
                    mode.actions
                        .borrow_mut()
                        .push_back(ModeAction::StartProviderLogin(provider_option));
                }
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.show_login_auth_type_selector();
            });
        });
        let runtime = self.session().model_registry().clone();
        self.show_selector(component(OAuthSelectorComponent::new(
            AuthSelectorMode::Login,
            runtime.auth_storage().clone(),
            provider_options,
            on_select,
            on_cancel,
            Some(runtime_auth_status_callback(runtime)),
        )));
    }

    async fn show_oauth_selector(&self, logout: bool) {
        if !logout {
            self.show_login_auth_type_selector();
            return;
        }
        let provider_options = match get_logout_provider_options(self.session().model_registry()) {
            Ok(options) => options,
            Err(error) => {
                self.show_error(&js_format!("Could not read stored credentials: {}", error));
                return;
            }
        };
        if provider_options.is_empty() {
            self.show_status(
                "No stored credentials to remove. /logout only removes credentials saved by /login; environment variables and models.json config are unchanged.",
            );
            return;
        }
        let mode_id = self.ui_id.get();
        let options_for_select = provider_options.clone();
        let on_select: Rc<dyn Fn(String)> = Rc::new(move |provider_id: String| {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                let Some(provider_option) = options_for_select
                    .iter()
                    .find(|provider| provider.id == provider_id)
                    .cloned()
                else {
                    return;
                };
                tokio::task::spawn_local(async move {
                    let runtime = mode.session().model_registry().clone();
                    let result = runtime
                        .auth_storage()
                        .logout(&provider_option.id)
                        .map_err(crate::core::auth_storage::StorageError::into_callback)
                        .and_then(|()| {
                            // Frozen6839–6852 catches logout/refresh/footer failures together.
                            runtime.refresh()?;
                            mode.update_available_provider_count()
                        });
                    match result {
                        Ok(()) => {
                            let message = if provider_option.auth_type == LoginAuthType::Oauth {
                                js_format!("Logged out of {}", provider_option.name)
                            } else {
                                js_format!(
                                    "Removed stored API key for {}. Environment variables and models.json config are unchanged.",
                                    provider_option.name
                                )
                            };
                            mode.show_status(&message);
                        }
                        Err(error) => {
                            let message = error.message;
                            mode.show_error(&js_format!("Logout failed: {}", message));
                        }
                    }
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        self.show_selector(component(OAuthSelectorComponent::new(
            AuthSelectorMode::Logout,
            self.session().auth_storage().clone(),
            provider_options,
            on_select,
            on_cancel,
            Some(runtime_auth_status_callback(self.session().model_registry().clone())),
        )));
    }

    async fn start_provider_login(&self, provider_option: AuthSelectorProvider) {
        match provider_option.auth_type {
            LoginAuthType::Oauth => {
                self.show_login_dialog(&provider_option.id, &provider_option.name).await;
            }
            LoginAuthType::ApiKey => {
                self.show_api_key_login_dialog(&provider_option.id, &provider_option.name)
                    .await;
            }
        }
    }

    async fn show_login_dialog(&self, provider_id: &str, provider_name: &JsString) {
        if let Err(error) = self
            .run_provider_login(provider_id, provider_name, LoginAuthType::Oauth)
            .await
        {
            let message = error.message;
            if message != "Login cancelled" {
                self.show_error(&js_format!("Failed to login to {}: {}", provider_name, message));
            }
        }
    }

    async fn show_api_key_login_dialog(&self, provider_id: &str, provider_name: &JsString) {
        if let Err(error) = self
            .run_provider_login(provider_id, provider_name, LoginAuthType::ApiKey)
            .await
        {
            let message = error.message;
            if message != "Login cancelled" {
                self.show_error(&js_format!("Failed to save API key for {}: {}", provider_name, message));
            }
        }
    }

    async fn run_provider_login(
        &self,
        provider_id: &str,
        provider_name: &JsString,
        auth_type: LoginAuthType,
    ) -> Result<(), CallbackError> {
        let previous_model = self.session().model();
        let mode_id = self.ui_id.get();
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| mode.ui.request_render());
        });
        let dialog = Rc::new(RefCell::new(LoginDialogComponent::new(
            request_render,
            provider_id,
            Rc::new(|_, _| {}),
            Some(provider_name),
            None,
        )));
        self.mount_auth_dialog(&dialog);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (manual_code, _) = tokio::sync::watch::channel(None);
        let uses_callback_server = self
            .session()
            .auth_storage()
            .get_oauth_providers()
            .iter()
            .find(|provider| provider.id() == provider_id)
            .and_then(|provider| provider.uses_callback_server())
            .unwrap_or(false);
        let signal = dialog.borrow().signal();
        *self.auth_ui.borrow_mut() = Some(AuthUiState {
            receiver,
            dialog: Rc::clone(&dialog),
            manual_code: manual_code.clone(),
            uses_callback_server,
        });
        let interaction = Arc::new(InteractiveAuthInteraction {
            sender: std::sync::Mutex::new(sender),
            signal,
            manual_code,
        });
        let runtime = self.session().model_registry().clone();
        let result = match auth_type {
            LoginAuthType::Oauth => runtime.auth_storage().login(provider_id, interaction).await,
            LoginAuthType::ApiKey => {
                let api_key = interaction
                    .prompt(AuthPrompt {
                        signal: None,
                        kind: AuthPromptKind::Text {
                            message: "Enter API key:".into(),
                            placeholder: None,
                        },
                    })
                    .await
                    .map_err(|error| crate::core::auth_storage::StorageError::new(error.message));
                match api_key {
                    Ok(api_key) if !api_key.trim().is_empty() => runtime.auth_storage().set(
                        provider_id,
                        pi_js_compat::js_json!({"type":"api_key","key": api_key.trim()}),
                    ),
                    Ok(_) => Err(crate::core::auth_storage::StorageError::new("API key cannot be empty.")),
                    Err(error) => Err(error),
                }
            }
        };
        *self.auth_ui.borrow_mut() = None;
        self.restore_editor();
        result.map_err(crate::core::auth_storage::StorageError::into_callback)?;
        self.complete_provider_authentication(provider_id, provider_name, auth_type, previous_model)
            .await?;
        Ok(())
    }

    fn schedule_anthropic_subscription_auth_warning(&self, model: Option<Model>) {
        let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) else {
            return;
        };
        let Some(registry) = mode.begin_anthropic_subscription_auth_warning(model) else {
            return;
        };
        tokio::task::spawn_local(async move {
            mode.warn_about_anthropic_subscription_api_key(&registry).await;
        });
    }

    async fn maybe_warn_about_anthropic_subscription_auth(&self, model: Option<Model>) {
        if let Some(registry) = self.begin_anthropic_subscription_auth_warning(model) {
            self.warn_about_anthropic_subscription_api_key(&registry).await;
        }
    }

    // The frozen async function handles stored OAuth before its first await.
    // Return the registry only when the asynchronous key lookup is still needed.
    fn begin_anthropic_subscription_auth_warning(&self, model: Option<Model>) -> Option<ModelRegistry> {
        let warnings_disabled = self.settings(|settings| {
            settings
                .get_warnings()
                .get("anthropicExtraUsage")
                .and_then(JsValue::as_bool)
        }) == Some(false);
        if warnings_disabled || self.anthropic_subscription_warning_shown.get() {
            return None;
        }
        let model = model.unwrap_or_else(|| self.session().model());
        if model.provider != "anthropic" {
            return None;
        }
        let registry = self.session().model_registry().clone();
        if registry.is_using_oauth(&model) {
            self.anthropic_subscription_warning_shown.set(true);
            self.show_warning(ANTHROPIC_SUBSCRIPTION_AUTH_WARNING);
            return None;
        }
        Some(registry)
    }

    async fn warn_about_anthropic_subscription_api_key(&self, registry: &ModelRegistry) {
        let auth = registry.get_api_key_for_provider("anthropic").await;
        if let Ok(Some(api_key)) = auth
            && api_key.starts_with("sk-ant-oat")
        {
            self.anthropic_subscription_warning_shown.set(true);
            self.show_warning(ANTHROPIC_SUBSCRIPTION_AUTH_WARNING);
        }
    }

    fn handle_armin_says_hi(&self) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let request_render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let animation = Rc::new(RefCell::new(ArminComponent::new(request_render)));
        self.active_armin_animations.borrow_mut().push(Rc::clone(&animation));
        self.chat_container.borrow_mut().add_child(animation);
        self.ui.request_render();
    }

    fn handle_demented_delves(&self) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.chat_container
            .borrow_mut()
            .add_child(component(EarendilAnnouncementComponent::new(
                crate::modes::interactive::theme::current_theme(),
            )));
        self.ui.request_render();
    }

    fn handle_daxnuts(&self) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let request_render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let animation = Rc::new(RefCell::new(DaxnutsComponent::new(request_render)));
        self.active_daxnuts_animations.borrow_mut().push(Rc::clone(&animation));
        self.chat_container.borrow_mut().add_child(animation);
        self.ui.request_render();
    }

    fn check_daxnuts_easter_egg(&self, model: &Model) {
        if model.provider == "opencode" && model.id.to_lowercase().contains("kimi-k2.5") {
            self.handle_daxnuts();
        }
    }

    async fn complete_provider_authentication(
        &self,
        provider_id: &str,
        provider_name: &JsString,
        auth_type: LoginAuthType,
        previous_model: Model,
    ) -> Result<(), CallbackError> {
        // Frozen6867 propagates into the API-key/OAuth caller catches.
        self.session().model_registry().refresh()?;
        let action_label = if auth_type == LoginAuthType::Oauth {
            js_format!("Logged in to {}", provider_name)
        } else {
            js_format!("Saved API key for {}", provider_name)
        };
        let mut selected_model: Option<Model> = None;
        let mut selection_error: Option<JsString> = None;
        if is_unknown_model(Some(&previous_model)) {
            let available_models = self.session().model_registry().get_available()?;
            let provider_models: Vec<Model> = available_models
                .into_iter()
                .filter(|model| model.provider == provider_id)
                .collect();
            let default_model_id = crate::core::model_resolver::default_model_for_provider(provider_id);
            match default_model_id {
                None => {
                    selection_error = Some(js_format!(
                        "{}, but no default model is configured for provider \"{}\". Use /model to select a model.",
                        action_label,
                        provider_id
                    ));
                }
                Some(_) if provider_models.is_empty() => {
                    selection_error = Some(js_format!(
                        "{}, but no models are available for that provider. Use /model to select a model.",
                        action_label
                    ));
                }
                Some(default_model_text) => {
                    selected_model = provider_models
                        .iter()
                        .find(|model| model.id == default_model_text)
                        .cloned();
                    match selected_model.clone() {
                        None => {
                            selection_error = Some(js_format!(
                                "{}, but its default model \"{}\" is not available. Use /model to select a model.",
                                action_label,
                                default_model_text
                            ));
                        }
                        Some(model) => {
                            if let Err(error) = self.session().set_model(model).await {
                                selected_model = None;
                                selection_error = Some(js_format!(
                                    "{}, but selecting its default model failed: {}. Use /model to select a model.",
                                    action_label,
                                    (error.message()).clone()
                                ));
                            }
                        }
                    }
                }
            }
        }

        self.update_available_provider_count()?;
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        let auth_path = crate::config::get_auth_path()?;
        if let Some(model) = &selected_model {
            self.show_status(&js_format!(
                "{}. Selected {}. Credentials saved to {}",
                action_label,
                model.id,
                auth_path
            ));
            self.schedule_anthropic_subscription_auth_warning(Some(model.clone()));
            self.check_daxnuts_easter_egg(model);
        } else {
            self.show_status(&js_format!("{}. Credentials saved to {}", action_label, auth_path));
            if let Some(error) = selection_error {
                self.show_error(&error);
            } else {
                self.schedule_anthropic_subscription_auth_warning(None);
            }
        }
        Ok(())
    }

    fn set_extension_status(&self, key: &JsString, text: Option<ExtensionStatus>) {
        self.footer_data_provider.set_extension_status(key, text);
        self.footer.borrow_mut().invalidate();
        self.ui.request_render();
    }

    fn show_trust_selector(&self) {
        let session = self.session();
        let cwd = session.cwd().to_owned();
        let trust_store = ProjectTrustStore::new(session.agent_dir())
            .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()));
        let saved_decision = match trust_store.get_entry(&cwd) {
            Ok(decision) => decision,
            Err(error) => {
                self.show_error(error.message());
                return;
            }
        };
        let mode_id = self.ui_id.get();
        let options = TrustSelectorOptions {
            cwd,
            saved_decision,
            project_trusted: self.settings(|settings| settings.is_project_trusted()),
            on_select: Rc::new(move |selection| {
                with_mode(mode_id, |mode| {
                    let trust_store = ProjectTrustStore::new(mode.session().agent_dir())
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()));
                    if let Err(error) = trust_store.set_many(&selection.updates) {
                        mode.show_error(error.message());
                        return;
                    }
                    mode.restore_editor();
                    mode.show_status(&js_format!(
                        "Saved trust decision: {}. Restart pi for this to take effect.",
                        if selection.trusted { "trusted" } else { "untrusted" }
                    ));
                });
            }),
            on_cancel: cancel_restores_editor(mode_id),
        };
        self.show_selector(component(
            TrustSelectorComponent::new(options).unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone())),
        ));
    }

    fn show_approval_selector(&self) {
        let mode_id = self.ui_id.get();
        let options = ApprovalSelectorOptions {
            current_preset: self.settings(|settings| settings.get_approval_preset()),
            on_select: Rc::new(move |selection| {
                with_mode(mode_id, |mode| {
                    let scope = match selection.scope {
                        crate::modes::interactive::components::approval_selector::ApprovalScope::Global => {
                            crate::core::settings_manager::SettingsScope::Global
                        }
                        crate::modes::interactive::components::approval_selector::ApprovalScope::Project => {
                            crate::core::settings_manager::SettingsScope::Project
                        }
                    };
                    mode.restore_editor();
                    if let Err(error) =
                        mode.settings_mut(|settings| settings.set_approval_preset(selection.preset, scope))
                    {
                        mode.show_error(error.message());
                        return;
                    }
                    mode.show_status(&js_format!(
                        "Saved approval preset to {} settings. Restart pi for this to take effect.",
                        selection.scope.as_str()
                    ));
                });
            }),
            on_cancel: cancel_restores_editor(mode_id),
        };
        self.show_selector(component(ApprovalSelectorComponent::new(options)));
    }

    fn update_bwrap_status_for_sandbox_profile(&self) {
        let profile = self.settings(|settings| settings.get_explicit_sandbox_profile());
        let profile = profile.filter(|profile| *profile != SandboxProfileName::FullAccess);
        let Some(profile) = profile else {
            self.set_extension_status(
                &JsString::from("bwrap"),
                Some(ExtensionStatus::Text(with_theme(|theme| {
                    theme.fg(ThemeColor::Muted, "bwrap: full access")
                }))),
            );
            return;
        };
        let bwrap_available = pi_js_compat::node_child_process::node_command("bwrap")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        let text = if bwrap_available {
            with_theme(|theme| theme.fg(ThemeColor::Accent, &js_format!("bwrap: {}", profile.as_str())))
        } else {
            with_theme(|theme| theme.fg(ThemeColor::Error, "bwrap unavailable"))
        };
        self.set_extension_status(&JsString::from("bwrap"), Some(ExtensionStatus::Text(text)));
    }

    fn show_sandbox_selector(&self) {
        let mode_id = self.ui_id.get();
        let options = SandboxSelectorOptions {
            current_profile: self.settings(|settings| settings.get_configured_sandbox_profile()),
            session_profile: self.settings(|settings| settings.get_session_sandbox_profile()),
            on_select: Rc::new(move |selection| {
                with_mode(mode_id, |mode| {
                    let (profile, scope) = match selection {
                        SandboxSelectorSelection::Saved { profile, scope } => (
                            Some(profile),
                            match scope {
                                SandboxScope::Global => SandboxProfileScope::Global,
                                SandboxScope::Project => SandboxProfileScope::Project,
                                SandboxScope::Session => SandboxProfileScope::Session,
                            },
                        ),
                        SandboxSelectorSelection::Session { profile } => (profile, SandboxProfileScope::Session),
                    };
                    mode.restore_editor();
                    if let Err(error) = mode.session().set_sandbox_profile(profile, scope) {
                        mode.show_error(error.message());
                        return;
                    }
                    mode.update_bwrap_status_for_sandbox_profile();
                    mode.show_status(&js_format!(
                        "Saved sandbox profile {} to {} scope.",
                        profile.map(SandboxProfileName::as_str).unwrap_or("inherit"),
                        scope.as_str()
                    ));
                });
            }),
            on_cancel: cancel_restores_editor(mode_id),
        };
        self.show_selector(component(SandboxSelectorComponent::new(options)));
    }

    async fn shutdown(&self) {
        if self.is_shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        self.clear_extension_widgets();
        self.close_response_complete_notification();
        self.theme_controller.borrow_mut().disable_auto_sync();
        self.ui.terminal().borrow_mut().drain_input(1000, 50);
        self.stop()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        self.runtime
            .clone()
            .dispose()
            .await
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        let resume_command = {
            let session = self.session();
            let manager = session.session_manager();
            format_resume_command(&manager).unwrap_or_else(|error| error.raise_uncaught())
        };
        if let Some(resume_command) = resume_command {
            use std::io::Write;
            let hint = crate::utils::chalk::Chalk::stdout().dim("To resume this session:");
            let _ =
                std::io::stdout().write_all(encode_node_utf8(&js_format!("{} {}\n", hint, resume_command)).as_bytes());
        }
    }

    /// `registerSignalHandlers`: SIGTERM performs the graceful shutdown,
    /// SIGHUP restarts the process. Both kill tracked detached children first.
    /// The `uncaughtException` listener becomes the process crash handler; the
    /// stdin/stdout/stderr `error` listeners are `handle_terminal_errors`.
    fn register_signal_handlers(self: &Rc<Self>) {
        self.unregister_signal_handlers();
        let handlers = spawn_signal_handlers(self);
        *self.signal_handlers.borrow_mut() = handlers;
        let shutting_down = Arc::clone(&self.is_shutting_down);
        let handlers: Vec<_> = self
            .signal_handlers
            .borrow()
            .iter()
            .map(|handler| handler.abort_handle())
            .collect();
        let restore = self.ui.terminal().borrow().crash_restore();
        set_process_crash_handler(Some(Arc::new(move |payload| {
            Self::uncaught_crash(payload, &shutting_down, &handlers, restore.as_ref());
        })));
    }

    fn unregister_signal_handlers(&self) {
        for handler in self.signal_handlers.borrow_mut().drain(..) {
            handler.abort();
        }
        set_process_crash_handler(None);
    }

    /// `emergencyTerminalExit`.
    fn emergency_terminal_exit(&self) -> ! {
        self.is_shutting_down.store(true, Ordering::SeqCst);
        self.unregister_signal_handlers();
        kill_tracked_detached_children();
        // The terminal is gone. Do not run normal shutdown because TUI and
        // extension cleanup can write restore sequences and re-trigger EIO.
        std::process::exit(129)
    }

    /// `uncaughtCrash`: last-resort handler for uncaught exceptions. Unlike
    /// `emergency_terminal_exit` the terminal is still alive, so `ui.stop()`
    /// restores cooked mode, the cursor, and the keyboard protocols.
    fn uncaught_crash(
        payload: &(dyn Any + Send),
        shutting_down: &AtomicBool,
        handlers: &[tokio::task::AbortHandle],
        restore: Option<&pi_tui::terminal::TerminalRestore>,
    ) -> ! {
        let dead_terminal = payload_is_dead_terminal_error(payload);
        let action = crash_action(dead_terminal, shutting_down.swap(true, Ordering::SeqCst));
        if action == CrashAction::ExitOne {
            std::process::exit(1);
        }
        if action == CrashAction::EmergencyExit {
            Self::unregister_crash_handlers(handlers);
            kill_tracked_detached_children();
            std::process::exit(129);
        }
        swallow_panics(|| Self::unregister_crash_handlers(handlers));
        swallow_panics(kill_tracked_detached_children);
        if let Some(restore) = restore {
            swallow_panics(|| {
                restore.restore_then(|_result| {
                    // TS catches ui.stop() failures and still reports the original error.
                    Self::report_uncaught_and_exit(payload);
                })
            });
        }
        Self::report_uncaught_and_exit(payload)
    }

    fn unregister_crash_handlers(handlers: &[tokio::task::AbortHandle]) {
        set_process_crash_handler(None);
        for handler in handlers {
            handler.abort();
        }
    }

    fn report_uncaught_and_exit(payload: &(dyn Any + Send)) -> ! {
        eprintln!("pi exiting due to uncaughtException:");
        eprintln!("{}", encode_node_utf8(&format_uncaught(payload)));
        std::process::exit(1)
    }

    /// `terminalErrorHandler`: the stdin/stdout/stderr `error` listener.
    fn terminal_error_handler(&self, failure: &pi_tui::terminal::TerminalIoError) {
        match terminal_error_action(&failure.error) {
            TerminalErrorAction::EmergencyExit => self.emergency_terminal_exit(),
            TerminalErrorAction::Ignore => {}
            TerminalErrorAction::Rethrow => throw_uncaught(ERROR, terminal_error_message(failure)),
        }
    }

    /// Delivers the terminal's queued I/O failures to `terminal_error_handler`
    /// (Node emits them as stream `error` events).
    fn handle_terminal_errors(&self) {
        let errors = self.ui.terminal().borrow_mut().take_errors();
        for failure in &errors {
            self.terminal_error_handler(failure);
        }
    }

    async fn shutdown_from_signal(&self) {
        if self.is_shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        self.runtime
            .clone()
            .dispose()
            .await
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        self.theme_controller.borrow_mut().disable_auto_sync();
        self.ui.terminal().borrow_mut().drain_input(1000, 50);
        self.stop()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        std::process::exit(0);
    }

    async fn restart_from_signal(&self) {
        self.theme_controller.borrow_mut().disable_auto_sync();
        let notice = JsString::from("Pi restarted on SIGHUP. Continue the session.");
        let result = self.runtime.clone().restart(Some(&notice), true).await;
        // `void this.restartProcess(...)`: a rejection is an uncaught exception.
        if let Err(error) = result {
            crate::utils::uncaught::throw_callback_uncaught(error);
        }
    }

    async fn handle_ui_requests(&self) {
        self.poll_auth_ui();
        self.poll_active_session_selector().await;
        loop {
            let request = {
                let mut slot = self.ui_requests.borrow_mut();
                let Some(receiver) = slot.as_mut() else {
                    return;
                };
                receiver.try_recv()
            };
            match request {
                Ok(request) => self.handle_ui_request(request).await,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            }
        }
    }

    async fn handle_ui_request(&self, request: UiRequest) {
        if matches!(
            &request,
            UiRequest::RuntimeNewSession { .. }
                | UiRequest::RuntimeFork { .. }
                | UiRequest::RuntimeNavigateTree { .. }
                | UiRequest::RuntimeSwitchSession { .. }
                | UiRequest::RuntimeReload { .. }
                | UiRequest::RuntimeRestart { .. }
        ) {
            with_mode(self.ui_id.get(), |mode| {
                tokio::task::spawn_local(async move {
                    mode.handle_ui_request_inner(request)
                        .await
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                });
            })
            .expect("runtime requests require their live UI owner");
        } else {
            self.handle_ui_request_inner(request)
                .await
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }
    }

    async fn handle_ui_request_inner(&self, request: UiRequest) -> Result<(), CallbackError> {
        match request {
            UiRequest::LifecycleTransition(transition) | UiRequest::RendererCompletion(transition) => {
                tokio::task::spawn_local(transition);
            }
            UiRequest::CallOnOwner(call) => call(self),
            request @ (UiRequest::Select { .. }
            | UiRequest::Confirm { .. }
            | UiRequest::Input { .. }
            | UiRequest::Editor { .. }) => self.show_ui_request_dialog(request),
            UiRequest::AbortExtensionDialog(token) => self.abort_extension_editor_dialog(&token),
            UiRequest::Notify { message, notify_type } => match notify_type {
                Some(NotifyType::Error) => self.show_error(&message),
                Some(NotifyType::Warning) => self.show_warning(&message),
                Some(NotifyType::Info) | None => self.show_status(&message),
            },
            UiRequest::ShowExtensionError {
                extension_path,
                error,
                stack,
            } => self.show_extension_error(&extension_path, &error, stack.as_deref()),
            UiRequest::BashOutput(chunk) => self.append_bash_output(&chunk),
            UiRequest::ClipboardTempFilesSettled(cleanup_id) => {
                self.cleanup_clipboard_temp_files_after_settled(cleanup_id);
            }
            UiRequest::RequestRender => self.ui.request_render(),
            UiRequest::RequestComponentRender(identity) => self.request_extension_component_render(identity)?,
            UiRequest::RequestRenderForce => self.ui.request_render_force(),
            request @ (UiRequest::SetWorkingMessage(..)
            | UiRequest::SetWorkingVisible(..)
            | UiRequest::SetWorkingIndicator(..)
            | UiRequest::SetHiddenThinkingLabel(..)
            | UiRequest::SetWidget { .. }
            | UiRequest::SetWidgetComponent { .. }
            | UiRequest::SetTitle(..)
            | UiRequest::SetFooter(..)
            | UiRequest::SetDefaultFooter(..)
            | UiRequest::Custom { .. }
            | UiRequest::AddTerminalInput { .. }
            | UiRequest::RemoveTerminalInput(..)
            | UiRequest::AddAutocompleteProvider(..)) => self.apply_extension_ui_request(request)?,
            UiRequest::AbortAndRestoreQueued => {
                self.restore_queued_messages_to_editor(true)?;
            }
            UiRequest::ShutdownRequested => {
                self.shutdown_requested.set(true);
            }
            UiRequest::ShowApprovalSelector => {
                self.show_approval_selector();
            }
            UiRequest::ShowSandboxSelector => {
                self.show_sandbox_selector();
            }
            request @ (UiRequest::RuntimeNewSession { .. }
            | UiRequest::RuntimeFork { .. }
            | UiRequest::RuntimeNavigateTree { .. }
            | UiRequest::RuntimeSwitchSession { .. }
            | UiRequest::RuntimeReload { .. }
            | UiRequest::RuntimeRestart { .. }) => self.handle_runtime_ui_request(request).await?,
        }
        Ok(())
    }

    fn show_ui_request_dialog(&self, request: UiRequest) {
        match request {
            UiRequest::Select {
                title,
                options,
                timeout,
                signal,
                respond,
            } => self.show_select_request(title, options, timeout, signal, respond),
            UiRequest::Confirm {
                title,
                message,
                timeout,
                signal,
                respond,
            } => self.show_confirm_request(title, message, timeout, signal, respond),
            UiRequest::Input {
                title,
                placeholder,
                timeout,
                secret,
                signal,
                respond,
            } => self.show_input_request(title, placeholder, timeout, secret, signal, respond),
            UiRequest::Editor {
                title,
                prefill,
                respond,
            } => self.show_editor_request(title, prefill, respond),
            _ => unreachable!("not an extension dialog request"),
        }
    }

    fn apply_extension_ui_request(&self, request: UiRequest) -> Result<(), CallbackError> {
        match request {
            UiRequest::SetWorkingMessage(message) => {
                *self.interaction.working_message.borrow_mut() = message;
                if let Some(loader) = self.loading_animation.borrow().as_ref() {
                    set_loader_message(loader, self.get_working_loader_message());
                }
                self.ui.request_render();
            }
            UiRequest::SetWorkingVisible(visible) => self.set_working_visible(visible),
            UiRequest::SetWorkingIndicator(options) => self.set_working_indicator(options),
            UiRequest::SetHiddenThinkingLabel(label) => self.apply_hidden_thinking_label(label),
            UiRequest::SetWidget {
                key,
                content,
                placement,
            } => self.add_extension_widget(
                &key,
                content.map(|lines| ExtensionWidget::Lines(Self::string_widget_lines(&lines))),
                placement,
            ),
            UiRequest::SetWidgetComponent {
                key,
                content,
                placement,
            } => {
                self.remove_extension_widget(&key);
                let widget = content.map(|factory| {
                    let component_ref = component(ExtensionComponentAdapter {
                        inner: factory(self.extension_factory_context()).into(),
                    });
                    ExtensionWidget::Component(component_ref)
                });
                self.add_extension_widget(&key, widget, placement);
            }
            UiRequest::SetTitle(title) => self.ui.terminal().borrow_mut().set_title(&title),
            UiRequest::SetFooter(factory) => {
                self.set_extension_footer(factory);
            }
            UiRequest::SetDefaultFooter(factory) => {
                self.set_default_extension_footer(factory);
            }
            UiRequest::Custom {
                factory,
                options,
                respond,
            } => self.show_extension_custom(Rc::new(move |context, done| factory(context, done)), options, respond)?,
            UiRequest::AddTerminalInput { handler, respond } => self.add_extension_terminal_input(handler, respond),
            UiRequest::RemoveTerminalInput(id) => {
                self.ui.remove_input_listener(id);
                self.terminal_input_listeners
                    .borrow_mut()
                    .retain(|(listener_id, _)| *listener_id != id);
            }
            UiRequest::AddAutocompleteProvider(factory) => {
                self.autocomplete_provider_wrappers.borrow_mut().push(factory);
                self.setup_autocomplete_provider();
            }
            _ => unreachable!("not an extension presentation request"),
        }
        Ok(())
    }

    async fn handle_runtime_ui_request(&self, request: UiRequest) -> Result<(), CallbackError> {
        match request {
            UiRequest::RuntimeNewSession { options, respond } => {
                self.runtime_new_session_request(options, respond).await
            }
            UiRequest::RuntimeFork {
                entry_id,
                options,
                respond,
            } => self.runtime_fork_request(entry_id, options, respond).await?,
            UiRequest::RuntimeNavigateTree {
                entry_id,
                options,
                respond,
            } => self.runtime_navigate_tree_request(entry_id, options, respond).await,
            UiRequest::RuntimeSwitchSession { path, options, respond } => {
                let result = self.handle_resume_session(&path, options).await;
                let _ = respond.send(result);
            }
            UiRequest::RuntimeReload { respond } => {
                self.handle_reload_command().await;
                let _ = respond.send(());
            }
            UiRequest::RuntimeRestart { options, respond } => {
                let runtime = self.runtime.clone();
                let result = runtime
                    .restart(options.as_ref().and_then(|options| options.notice.as_ref()), true)
                    .await
                    .map_err(crate::core::extensions::types::HandlerError::from);
                let _ = respond.send(result);
            }
            _ => unreachable!("not a runtime transition request"),
        }
        Ok(())
    }

    fn extension_dialog_callbacks<T: Clone + 'static>(
        &self,
        respond: tokio::sync::oneshot::Sender<T>,
        selected: impl Fn(JsString) -> T + 'static,
        cancelled: T,
        signal: Option<AbortSignal>,
    ) -> ExtensionDialogCallbacks {
        let dialog_token = Arc::new(());
        let dialog_mode = self.ui_id.get();
        let respond = Rc::new(RefCell::new(Some(respond)));
        let select_respond = Rc::clone(&respond);
        let select_token = Arc::clone(&dialog_token);
        let select_cancelled = cancelled.clone();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |option| {
            // Terminal input can reach this callback before a queued abort request is drained.
            let value = if signal.as_ref().is_some_and(AbortSignal::aborted) {
                select_cancelled.clone()
            } else {
                selected(option)
            };
            with_mode(dialog_mode, |mode| mode.close_extension_editor_dialog(&select_token));
            respond_once(&select_respond, value);
        });
        let cancel_respond = Rc::clone(&respond);
        let cancel_token = Arc::clone(&dialog_token);
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(dialog_mode, |mode| mode.close_extension_editor_dialog(&cancel_token));
            respond_once(&cancel_respond, cancelled.clone());
        });
        (dialog_token, on_select, on_cancel)
    }

    fn subscribe_extension_dialog_abort(
        &self,
        signal: Option<&AbortSignal>,
        token: &Arc<()>,
        on_cancel: &Rc<dyn Fn()>,
    ) -> Result<Option<ExtensionDialogAbort>, AbortReason> {
        let Some(signal) = signal else {
            return Ok(None);
        };
        let sender = self.ui_sender.clone();
        let token = Arc::clone(token);
        let subscription = signal.subscribe(move |_| {
            let _ = sender.send(UiRequest::AbortExtensionDialog(Arc::clone(&token)));
        })?;
        Ok(Some(ExtensionDialogAbort {
            _subscription: subscription,
            on_cancel: Rc::clone(on_cancel),
        }))
    }

    fn open_standard_extension_dialog<T: Clone + 'static>(
        &self,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<T>,
        selected: impl Fn(JsString) -> T + 'static,
        cancelled: T,
        create: impl FnOnce(Rc<dyn Fn(JsString)>, Rc<dyn Fn()>) -> ComponentRef,
    ) {
        let (token, on_select, on_cancel) =
            self.extension_dialog_callbacks(respond, selected, cancelled, signal.clone());
        let Ok(abort) = self.subscribe_extension_dialog_abort(signal.as_ref(), &token, &on_cancel) else {
            // The signal may have aborted while the request was waiting for the TUI.
            on_cancel();
            return;
        };
        let component = create(on_select, on_cancel);
        let dispose = Self::extension_editor_dialog_disposer(Rc::clone(&component));
        self.open_extension_editor_dialog(ExtensionEditorDialog {
            token,
            component,
            dispose,
            abort,
        });
    }

    fn extension_selector_options(&self, timeout: Option<f64>) -> ExtensionSelectorOptions {
        let ui = Rc::clone(&self.ui);
        let mode_id = self.ui_id.get();
        ExtensionSelectorOptions {
            request_render: Some(Rc::new(move || ui.request_render())),
            timeout: timeout.map(|timeout| timeout as u64),
            on_toggle_tools_expanded: Some(Rc::new(move || {
                with_mode(mode_id, |mode| {
                    mode.toggle_tool_output_expansion()
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                });
            })),
        }
    }

    fn show_select_request(
        &self,
        title: JsString,
        options: Vec<JsString>,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    ) {
        self.open_standard_extension_dialog(signal, respond, Some, None, |on_select, on_cancel| {
            component(ExtensionSelectorComponent::new(
                &title,
                options,
                on_select,
                on_cancel,
                self.extension_selector_options(timeout),
            ))
        });
    }

    fn show_confirm_request(
        &self,
        title: JsString,
        message: JsString,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<bool>,
    ) {
        self.open_standard_extension_dialog(
            signal,
            respond,
            |option| option == "Yes",
            false,
            |on_select, on_cancel| {
                component(ExtensionSelectorComponent::new(
                    &pi_js_compat::js_format!("{}\n{}", title, message),
                    vec!["Yes".into(), "No".into()],
                    on_select,
                    on_cancel,
                    self.extension_selector_options(timeout),
                ))
            },
        );
    }

    fn show_input_request(
        &self,
        title: JsString,
        placeholder: Option<JsString>,
        timeout: Option<f64>,
        secret: bool,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    ) {
        self.open_standard_extension_dialog(signal, respond, Some, None, |on_submit, on_cancel| {
            component(ExtensionInputComponent::new(
                &title,
                placeholder.as_ref(),
                on_submit,
                on_cancel,
                ExtensionInputOptions {
                    request_render: Some(Rc::new({
                        let ui = Rc::clone(&self.ui);
                        move || ui.request_render()
                    })),
                    timeout: timeout.map(|timeout| timeout as u64),
                    secret,
                },
            ))
        });
    }

    fn show_editor_request(
        &self,
        title: JsString,
        prefill: Option<JsString>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    ) {
        self.open_standard_extension_dialog(None, respond, Some, None, |on_submit, on_cancel| {
            component(ExtensionEditorComponent::new(
                Rc::new(InteractiveTuiHost(Rc::clone(&self.ui))),
                self.keybindings.clone(),
                &title,
                prefill.as_ref(),
                on_submit,
                on_cancel,
                crate::modes::interactive::components::extension_editor::ExtensionEditorOptions {
                    editor: EditorOptions::default(),
                    external_editor_command: Some(self.settings(|settings| settings.get_external_editor_command())),
                },
            ))
        });
    }

    fn add_extension_terminal_input(&self, handler: TerminalInputHandler, respond: std::sync::mpsc::Sender<usize>) {
        let handler = Arc::new(handler);
        let registered: TerminalInputHandler = Arc::clone(&handler);
        let mode_id = self.ui_id.get();
        let id = self.ui.add_input_listener(Rc::new(move |data: &JsString| {
            let result = match crate::utils::uncaught::catch_panics(|| handler(data)) {
                Ok(result) => result,
                Err(payload) => {
                    let message = extension_terminal_input_error_message(payload.as_ref());
                    let error = js_format!("Extension terminal input handler failed: {}", message);
                    if let Some(mode) = with_mode(mode_id, |mode| mode) {
                        mode.show_error(error);
                    } else {
                        eprintln!(
                            "could not report extension terminal input failure after UI owner shutdown: {error:?}"
                        );
                    }
                    return TuiInputListenerResult::default();
                }
            };
            match result {
                Some(result) => TuiInputListenerResult {
                    consume: result.consume.unwrap_or(false),
                    data: result.data,
                },
                None => TuiInputListenerResult::default(),
            }
        }));
        self.terminal_input_listeners.borrow_mut().push((id, registered));
        let _ = respond.send(id);
    }

    async fn runtime_new_session_request(
        &self,
        options: Option<crate::core::extensions::types::NewSessionOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    ) {
        self.clear_session_transition_status();
        let options = options.map(|options| {
            let setup = options.setup.map(crate::modes::extension_actions::adapt_session_setup);
            let with_session = options
                .with_session
                .map(crate::modes::extension_actions::adapt_with_session);
            crate::core::agent_session_runtime::NewSessionOptions {
                parent_session: options.parent_session,
                setup,
                with_session,
            }
        });
        let runtime = self.runtime.clone();
        let result = runtime
            .new_session(
                options.unwrap_or(crate::core::agent_session_runtime::NewSessionOptions {
                    parent_session: None,
                    setup: None,
                    with_session: None,
                }),
            )
            .await;
        let transition = match result {
            Ok(result) => Ok(SessionTransitionResult {
                cancelled: result.cancelled,
            }),
            Err(error) => self.handle_fatal_runtime_error(&JsString::from("Failed to create session"), error),
        };
        let _ = respond.send(transition);
    }

    async fn runtime_fork_request(
        &self,
        entry_id: JsString,
        options: Option<crate::core::extensions::types::ForkOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    ) -> Result<(), CallbackError> {
        let position = options
            .as_ref()
            .and_then(|options| options.position)
            .map(|position| match position {
                crate::core::extensions::types::ForkPosition::Before => {
                    crate::core::agent_session_runtime::ForkPosition::Before
                }
                crate::core::extensions::types::ForkPosition::At => {
                    crate::core::agent_session_runtime::ForkPosition::At
                }
            })
            .unwrap_or(crate::core::agent_session_runtime::ForkPosition::Before);
        let with_session = options
            .and_then(|options| options.with_session)
            .map(crate::modes::extension_actions::adapt_with_session);
        let runtime = self.runtime.clone();
        let result = runtime.fork(&entry_id, position, with_session).await;
        let transition = match result {
            Ok(result) => {
                if !result.cancelled {
                    self.pending_compaction_summary_edit_id.borrow_mut().take();
                    self.live_compaction_display.borrow_mut().take();
                    self.editor()
                        .borrow_mut()
                        .set_text(&result.selected_text.unwrap_or_default())?;
                    self.show_status("Forked to new session");
                }
                Ok(SessionTransitionResult {
                    cancelled: result.cancelled,
                })
            }
            Err(error) => self.handle_fatal_runtime_error(&JsString::from("Failed to fork session"), error),
        };
        let _ = respond.send(transition);
        Ok(())
    }

    /// Re-renders the chat after a tree navigation and offers the navigated-from text in an empty editor.
    fn show_tree_navigation_result(&self, editor_text: Option<JsString>) -> Result<(), CallbackError> {
        self.pending_compaction_summary_edit_id.borrow_mut().take();
        self.live_compaction_display.borrow_mut().take();
        self.chat_container.borrow_mut().clear();
        self.render_initial_messages();
        if let Some(editor_text) = editor_text.filter(|text| !text.is_empty())
            && self.editor().borrow().get_text()?.trim().is_empty()
        {
            self.editor().borrow_mut().set_text(&editor_text)?;
        }
        self.show_status("Navigated to selected point");
        if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
            tokio::task::spawn_local(mode.flush_compaction_queue(false));
        }
        Ok(())
    }

    async fn runtime_navigate_tree_request(
        &self,
        entry_id: JsString,
        options: Option<crate::core::extensions::types::NavigateTreeOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    ) {
        let result = self
            .session()
            .navigate_tree(
                &entry_id,
                crate::core::agent_session::NavigateTreeOptions {
                    summarize: options.as_ref().and_then(|options| options.summarize),
                    custom_instructions: options.as_ref().and_then(|options| options.custom_instructions.clone()),
                    replace_instructions: options.as_ref().and_then(|options| options.replace_instructions),
                    label: options.as_ref().and_then(|options| options.label.clone()),
                },
            )
            .await;
        let transition = (|| match result {
            Ok(result) if result.cancelled => Ok(SessionTransitionResult { cancelled: true }),
            Ok(result) => {
                self.show_tree_navigation_result(result.editor_text)?;
                Ok(SessionTransitionResult { cancelled: false })
            }
            Err(error) => Err(CallbackError::from(error)),
        })();
        let _ = respond.send(transition);
    }

    fn set_extension_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        if let Some(previous) = self.custom_footer.borrow_mut().take() {
            previous.borrow_mut().dispose();
        }
        match factory {
            Some(factory) => {
                let component_ref = self.build_footer_component(&factory);
                *self.custom_footer.borrow_mut() = Some(Rc::clone(&component_ref));
                self.footer_container.borrow_mut().clear();
                self.footer_container.borrow_mut().add_child(component_ref);
            }
            None => self.restore_footer(),
        }
        self.ui.request_render();
    }

    fn set_default_extension_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        if let Some(previous) = self.default_extension_footer.borrow_mut().take() {
            previous.borrow_mut().dispose();
        }
        if let Some(factory) = factory {
            let component_ref = self.build_footer_component(&factory);
            *self.default_extension_footer.borrow_mut() = Some(component_ref);
        }
        if self.custom_footer.borrow().is_none() {
            self.restore_footer();
        }
        self.ui.request_render();
    }

    fn restore_footer(&self) {
        self.footer_container.borrow_mut().clear();
        if let Some(default) = self.default_extension_footer.borrow().clone() {
            self.footer_container.borrow_mut().add_child(default);
        } else {
            self.footer_container
                .borrow_mut()
                .add_child(component(FooterHandle(Rc::clone(&self.footer))));
        }
    }

    fn new_extension_ui_tui(&self) -> ExtensionUiTui {
        ExtensionUiTui::new(Arc::new(InteractiveUiTuiBackend {
            mode_id: self.ui_id.get(),
            shared: Arc::clone(&self.ui_shared),
            sender: self.ui_sender.clone(),
        }))
    }

    fn build_footer_component(&self, factory: &ExtensionUiFooterFactory) -> ComponentRef {
        let context = crate::core::extensions::types::ExtensionUiFooterContext {
            tui: self.new_extension_ui_tui(),
            theme: ExtensionUiTheme::Active,
            footer_data: (*self.footer_data_provider).clone(),
        };
        component(ExtensionComponentAdapter {
            inner: factory(context).into(),
        })
    }

    fn extension_factory_context(&self) -> crate::core::extensions::types::ExtensionUiFactoryContext {
        crate::core::extensions::types::ExtensionUiFactoryContext {
            tui: self.new_extension_ui_tui(),
            theme: ExtensionUiTheme::Active,
            keybindings: self.keybindings.clone(),
        }
    }

    fn set_extension_header(&self, factory: Option<ExtensionUiHeaderFactory>) -> Result<(), CallbackError> {
        let Some(built_in) = self.built_in_header.borrow().clone() else {
            return Ok(());
        };
        let custom = self.custom_header.borrow().clone();
        if let Some(custom) = &custom {
            dispose_extension_component(&custom.component);
        }
        let current = custom.as_ref().unwrap_or(&built_in);
        let index = self
            .header_container
            .borrow()
            .children()
            .iter()
            .position(|child| Rc::ptr_eq(child, &current.component));
        match factory {
            Some(factory) => {
                let header = factory(self.extension_factory_context())?;
                let mounted = MountedHeader {
                    component: component(ExtensionComponentAdapter {
                        inner: header.component.into(),
                    }),
                    set_expanded: header.set_expanded,
                };
                *self.custom_header.borrow_mut() = Some(mounted.clone());
                self.apply_header_expansion(&mounted)?;
                if let Some(index) = index {
                    self.header_container.borrow_mut().remove_child(&current.component);
                    self.header_container
                        .borrow_mut()
                        .insert_child(index, mounted.component);
                } else {
                    self.header_container.borrow_mut().insert_child(0, mounted.component);
                }
            }
            None => {
                self.custom_header.borrow_mut().take();
                self.apply_header_expansion(&built_in)?;
                if let Some(index) = index {
                    self.header_container.borrow_mut().remove_child(&current.component);
                    self.header_container
                        .borrow_mut()
                        .insert_child(index, built_in.component);
                }
            }
        }
        self.ui.request_render();
        Ok(())
    }

    fn apply_header_expansion(&self, header: &MountedHeader) -> Result<(), CallbackError> {
        if let Some(set_expanded) = &header.set_expanded {
            set_expanded(self.tool_output_expanded.get())?;
        }
        Ok(())
    }

    fn expand_active_header(&self) -> Result<(), CallbackError> {
        let header = self
            .custom_header
            .borrow()
            .clone()
            .or_else(|| self.built_in_header.borrow().clone());
        if let Some(header) = header {
            self.apply_header_expansion(&header)?;
        }
        Ok(())
    }

    fn show_extension_custom(
        &self,
        factory: LocalExtensionUiCustomFactory,
        options: Option<ExtensionUiCustomOptions>,
        respond: tokio::sync::oneshot::Sender<Result<Option<JsValue>, CallbackError>>,
    ) -> Result<(), CallbackError> {
        let context = self.extension_factory_context();
        let respond = Arc::new(std::sync::Mutex::new(Some(respond)));
        let done_respond = Arc::clone(&respond);
        let overlay_handle_slot = Rc::new(RefCell::new(None));
        let done_overlay_handle_slot = Rc::clone(&overlay_handle_slot);
        let dialog_token = Arc::new(());
        let done_dialog_token = Arc::clone(&dialog_token);
        let mode = self.ui_id.get();
        let overlay = options.as_ref().and_then(|options| options.overlay).unwrap_or(false);
        let saved_text = self.editor().borrow().get_expanded_text()?;
        let done_text = saved_text.clone();
        let closed = Rc::new(Cell::new(false));
        let done_closed = closed.clone();
        let done = ExtensionUiDone::new(Rc::new(move |value| {
            if done_closed.replace(true) {
                return;
            }
            let respond = done_respond
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if overlay {
                with_mode(mode, |mode| mode.close_extension_overlay(&done_overlay_handle_slot));
            } else {
                with_mode(mode, |mode| {
                    mode.editor()
                        .borrow_mut()
                        .set_text(&done_text)
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                    mode.close_extension_editor_dialog(&done_dialog_token);
                });
            }
            if let Some(respond) = respond {
                let _ = respond.send(Ok(value));
            }
        }));
        let pending = match factory(context, done.clone()) {
            Ok(pending) => pending,
            Err(error) => {
                // A synchronous TS factory throw rejects before the chained
                // async catch: no mounting, restoration, or disposal occurs.
                if let Some(respond) = respond.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                    let _ = respond.send(Err(error.into()));
                }
                return Ok(());
            }
        };
        tokio::task::spawn_local(async move {
            let result = pending.await;
            if closed.get() {
                return;
            }
            match result {
                Ok(inner) => {
                    with_mode(mode, |mode| {
                        mode.mount_extension_custom(inner.into(), options, dialog_token, overlay_handle_slot, done)
                    });
                }
                Err(error) => {
                    with_mode(mode, |mode| {
                        if !overlay {
                            mode.editor()
                                .borrow_mut()
                                .set_text(&saved_text)
                                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                        }
                    });
                    if let Some(respond) = respond.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                        let _ = respond.send(Err(error.into()));
                    }
                }
            }
        });
        Ok(())
    }

    fn mount_extension_custom(
        &self,
        inner: Rc<dyn ExtensionUiComponent>,
        options: Option<ExtensionUiCustomOptions>,
        dialog_token: Arc<()>,
        overlay_handle_slot: Rc<RefCell<Option<OverlayHandle>>>,
        done: ExtensionUiDone,
    ) {
        let overlay = options.as_ref().and_then(|options| options.overlay).unwrap_or(false);
        let overlay_options = if overlay {
            options
                .as_ref()
                .and_then(|options| options.overlay_options.as_ref())
                .map(|resolve| resolve().into())
                .or_else(|| {
                    inner
                        .width()
                        .filter(|width| !matches!(width, pi_tui::tui::SizeValue::Absolute(0.0)))
                        .map(|width| OverlayOptions {
                            width: Some(width),
                            ..Default::default()
                        })
                })
        } else {
            None
        };
        let component_ref = component(ExtensionComponentAdapter {
            inner: Rc::clone(&inner),
        });
        if overlay {
            let overlay_handle = self.ui.show_overlay(component_ref, overlay_options);
            *overlay_handle_slot.borrow_mut() = Some(overlay_handle.clone());
            self.interaction
                .extension_overlays
                .borrow_mut()
                .push(ExtensionOverlayRegistration {
                    overlay: overlay_handle_slot,
                    component: Rc::clone(&inner),
                });
            let handle: Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle> =
                Rc::new(InteractiveOverlayHandle(overlay_handle));
            inner.on_overlay_handle(Rc::clone(&handle));
            if let Some(on_handle) = options.and_then(|options| options.on_handle) {
                on_handle(handle);
            }
        } else {
            let signal = options.as_ref().and_then(|options| options.inline_dismissal.as_ref());
            let dismiss: Rc<dyn Fn()> = Rc::new(move || done.call(None));
            let Ok(abort) = self.subscribe_extension_dialog_abort(signal, &dialog_token, &dismiss) else {
                dismiss();
                return;
            };
            self.open_extension_editor_dialog(ExtensionEditorDialog {
                token: dialog_token,
                component: component_ref,
                dispose: Rc::new(move || inner.dispose()),
                abort,
            });
        }
    }

    /// `handleHiddenMainSessionDisplayEvent`.
    fn handle_hidden_main_session_display_event(&self, event: &AgentSessionEvent) -> bool {
        if !self.is_viewing_agent_session() || !is_main_session_display_event(event) {
            return false;
        }
        self.sync_tool_execution_tracking_for_hidden_main_event(event);
        if !matches!(event, AgentSessionEvent::Agent(AgentEvent::MessageUpdate { .. })) {
            self.ui.request_render();
        }
        true
    }

    /// `syncToolExecutionTrackingForHiddenMainEvent`.
    fn sync_tool_execution_tracking_for_hidden_main_event(&self, event: &AgentSessionEvent) {
        match event {
            AgentSessionEvent::Agent(AgentEvent::AgentStart | AgentEvent::AgentEnd { .. }) => {
                self.interaction.executing_tool_names.borrow_mut().clear();
                self.interaction.executing_tool_started_at.borrow_mut().clear();
                self.stop_tool_waiting_timer_if_idle();
                self.set_working_message_for_active_tools();
            }
            AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                started_at,
                ..
            }) => {
                self.interaction
                    .executing_tool_names
                    .borrow_mut()
                    .insert(tool_call_id.clone().into(), tool_name.clone());
                self.interaction
                    .executing_tool_started_at
                    .borrow_mut()
                    .insert((tool_call_id.clone()).into(), *started_at);
                self.start_tool_waiting_timer();
                self.set_working_message_for_active_tools();
            }
            AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd {
                tool_call_id,
                started_at,
                finished_at,
                ..
            }) => {
                self.interaction
                    .completed_tool_timings
                    .borrow_mut()
                    .insert((tool_call_id.clone()).into(), (*started_at, *finished_at));
                self.interaction
                    .executing_tool_names
                    .borrow_mut()
                    .shift_remove(tool_call_id);
                self.interaction
                    .executing_tool_started_at
                    .borrow_mut()
                    .shift_remove(tool_call_id);
                self.stop_tool_waiting_timer_if_idle();
                self.set_working_message_for_active_tools();
            }
            _ => {}
        }
    }

    fn is_visible_assistant_delta(&self, event: &AgentSessionEvent) -> bool {
        let AgentSessionEvent::Agent(AgentEvent::MessageUpdate {
            assistant_message_event,
            ..
        }) = event
        else {
            return false;
        };
        match &**assistant_message_event {
            pi_ai::types::AssistantMessageEvent::TextDelta { delta, .. } => !delta.is_empty(),
            pi_ai::types::AssistantMessageEvent::ThinkingDelta { delta, .. } => {
                !self.interaction.hide_thinking_block.get() && !delta.is_empty()
            }
            pi_ai::types::AssistantMessageEvent::ThinkingEnd {
                content_index, partial, ..
            } => matches!(
                partial.content.get(*content_index),
                Some(pi_ai::types::AssistantContent::Thinking(content))
                    if pi_ai::is_server_narration_signature(content.thinking_signature.as_deref())
            ),
            _ => false,
        }
    }

    async fn handle_event(&self, event: AgentSessionEvent) {
        let (event, runtime_message_marker) = match event {
            AgentSessionEvent::Message(message) => {
                (AgentSessionEvent::Agent(message.event), message.runtime_message_marker)
            }
            other => (other, None),
        };
        if runtime_message_marker == Some(RuntimeMessageMarker::DuplicateTurnAssistant)
            && let AgentSessionEvent::Agent(AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(assistant),
            }) = &event
        {
            let session_id = self.session().session_manager().get_session_id().to_owned();
            self.interaction
                .duplicate_turn_assistant_messages
                .borrow_mut()
                .push((session_id, (**assistant).clone()));
        }
        match &event {
            AgentSessionEvent::Agent(AgentEvent::ModelRequestStart) => self.start_thinking_timer(),
            AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd) => self.stop_thinking_timer(),
            AgentSessionEvent::Agent(AgentEvent::AgentStart) => self.close_response_complete_notification(),
            _ => {}
        }
        if let AgentSessionEvent::AgentEnd(event) = &event
            && !event.will_retry
        {
            self.notify_response_complete();
        }
        let visible_delta = self.is_visible_assistant_delta(&event);
        if visible_delta {
            self.stop_thinking_timer();
            self.set_default_working_message("Streaming...");
        }
        if self.handle_hidden_main_session_display_event(&event) {
            return;
        }
        match event {
            AgentSessionEvent::Agent(event) => {
                self.handle_agent_display_event(event, runtime_message_marker, visible_delta)
            }
            AgentSessionEvent::AgentEnd(_) => self.handle_agent_end_display(),
            AgentSessionEvent::QueueUpdate(_) => {
                self.update_pending_messages_display();
                self.ui.request_render();
            }
            AgentSessionEvent::SteeringMessageQueued(_) => {
                if let Some(wake) = self.options.wake_wait_agents_after_steering.as_ref() {
                    wake();
                }
            }
            AgentSessionEvent::CompactionStart(event) => self.handle_compaction_start_display(event),
            AgentSessionEvent::CompactionEnd(event) => self.handle_compaction_end_display(*event),
            AgentSessionEvent::AutoRetryStart(event) => self.handle_retry_start_display(event),
            AgentSessionEvent::AutoRetryEnd(event) => self.handle_retry_end_display(event),
            AgentSessionEvent::ProviderStreamRetry(event) => {
                let message = Self::format_provider_stream_retry_message(&event.retry);
                self.chat_container.borrow_mut().add_child(component(Text::new(
                    with_theme(|theme| theme.fg(ThemeColor::Warning, &message)),
                    1,
                    0,
                )));
                self.ui.request_render();
            }
            AgentSessionEvent::BashMessagesCommitted(_) => {
                self.footer.borrow_mut().invalidate();
                self.ui.request_render();
            }
            AgentSessionEvent::SessionInfoChanged(_) => {
                self.update_terminal_title();
                self.footer.borrow_mut().invalidate();
                self.ui.request_render();
            }
            AgentSessionEvent::ThinkingLevelChanged(_) => {
                self.footer.borrow_mut().invalidate();
                self.update_editor_border_color();
            }
            AgentSessionEvent::EntryAppended(event) => {
                if let Some(KnownSessionEntry::Custom(custom)) = event.entry.known().as_deref()
                    && self.add_custom_entry_to_chat(custom)
                {
                    self.ui.request_render();
                }
            }
            AgentSessionEvent::AgentSettled(_) => {}
            AgentSessionEvent::Message(_) => {}
        }
    }

    fn handle_agent_display_event(
        &self,
        event: AgentEvent,
        runtime_message_marker: Option<RuntimeMessageMarker>,
        visible_delta: bool,
    ) {
        match event {
            AgentEvent::AgentStart => self.handle_agent_start_display(),
            AgentEvent::ModelRequestStart | AgentEvent::ModelRequestEnd => {
                self.ui.request_render();
            }
            AgentEvent::MessageStart { message } => self.handle_message_start_display(message, runtime_message_marker),
            AgentEvent::MessageUpdate { message, .. } => self.handle_message_update_display(message, visible_delta),
            AgentEvent::MessageEnd { message } => self.handle_message_end_display(message, runtime_message_marker),
            AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                started_at,
            } => self.handle_tool_start_display(tool_call_id, tool_name, args, started_at),
            AgentEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => self.handle_tool_update_display(tool_call_id, partial_result),
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                started_at,
                finished_at,
                ..
            } => self.handle_tool_end_display(tool_call_id, result, is_error, started_at, finished_at),
            AgentEvent::AgentEnd { .. } => {}
            AgentEvent::TurnStart => {}
            AgentEvent::TurnEnd { .. } => {}
        }
    }

    fn handle_agent_start_display(&self) {
        self.clear_pending_tool_components();
        self.interaction.executing_tool_names.borrow_mut().clear();
        self.interaction.executing_tool_started_at.borrow_mut().clear();
        self.stop_tool_waiting_timer_if_idle();
        self.stop_thinking_timer();
        self.set_default_working_message("Thinking...");
        if self.settings(|settings| settings.get_show_terminal_progress()) {
            self.ui.terminal().borrow_mut().set_progress(true);
        }
        if let Some(handler) = self.interaction.retry_escape_handler.borrow_mut().take() {
            self.default_editor.borrow_mut().on_escape = Some(handler);
        }
        self.interaction.retry_countdown.borrow_mut().take();
        self.stop_working_loader();
        if let Some(loader) = self.interaction.retry_loader.borrow_mut().take() {
            set_loader_message(&loader, self.get_working_loader_message());
            *self.loading_animation.borrow_mut() = Some(loader);
            *self.interaction.working_loader_view.borrow_mut() = Some(WorkingLoaderView::Main);
        }
        self.sync_working_loader_visibility();
        self.ui.request_render();
    }

    fn handle_message_update_display(&self, message: AgentMessage, visible_delta: bool) {
        if !visible_delta {
            return;
        }
        let streaming = self.interaction.streaming_component.borrow().clone();
        if let (Some(streaming), AgentMessage::Assistant(assistant)) = (streaming, &message) {
            *self.interaction.streaming_message.borrow_mut() = Some((**assistant).clone());
            if let Some(component_value) = streaming
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component_value.update_content((**assistant).clone());
            }
            self.ui.request_render();
        }
    }

    fn complete_streaming_tool_display(&self, assistant: &AssistantMessage) {
        if matches!(
            assistant.stop_reason,
            pi_ai::types::StopReason::Aborted | pi_ai::types::StopReason::Error
        ) {
            let error_message = assistant
                .error_message
                .clone()
                .filter(|error| !error.is_empty())
                .unwrap_or_else(|| JsString::from("Error"));
            for tool in self.pending_tools.borrow().values() {
                tool.borrow_mut().update_result(
                    ToolExecutionResult {
                        content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                            error_message.clone(),
                        ))],
                        details: None,
                        is_error: true,
                    },
                    false,
                    None,
                );
            }
            self.clear_pending_tool_components();
            self.interaction.executing_tool_names.borrow_mut().clear();
            self.interaction.executing_tool_started_at.borrow_mut().clear();
            self.stop_tool_waiting_timer_if_idle();
        } else {
            for content in &assistant.content {
                if let pi_ai::types::AssistantContent::ToolCall(call) = content {
                    self.ensure_tool_component(&call.name, &call.id, JsValue::Object(call.arguments.clone()));
                }
            }
            for tool in self.pending_tools.borrow().values() {
                tool.borrow_mut().set_args_complete();
            }
        }
    }

    fn handle_message_end_display(&self, message: AgentMessage, runtime_message_marker: Option<RuntimeMessageMarker>) {
        self.footer.borrow_mut().invalidate();
        if matches!(message, AgentMessage::User(_)) {
            return;
        }
        if matches!(message, AgentMessage::Assistant(_))
            && is_duplicate_turn_assistant_message(None, runtime_message_marker)
        {
            self.discard_streaming_component();
            self.ui.request_render();
            return;
        }
        if let AgentMessage::Assistant(assistant) = &message
            && self.interaction.streaming_component.borrow().is_some()
        {
            let assistant = (**assistant).clone();
            *self.interaction.streaming_message.borrow_mut() = Some(assistant.clone());
            if let Some(streaming) = self.interaction.streaming_component.borrow().as_ref()
                && let Some(component_value) = streaming
                    .borrow_mut()
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component_value.set_streaming(false);
                component_value.update_content(assistant.clone());
            }
            self.move_streaming_component_to_chat();
            self.add_completed_thinking_duration_before_tool_call(&assistant);

            self.complete_streaming_tool_display(&assistant);
            *self.interaction.streaming_component.borrow_mut() = None;
            *self.interaction.streaming_message.borrow_mut() = None;
        }
        self.ui.request_render();
    }

    fn handle_tool_start_display(&self, tool_call_id: String, tool_name: String, args: JsValue, started_at: f64) {
        self.interaction
            .executing_tool_names
            .borrow_mut()
            .insert(tool_call_id.clone().into(), tool_name.clone());
        self.interaction
            .executing_tool_started_at
            .borrow_mut()
            .insert((tool_call_id.clone()).into(), started_at);
        self.ensure_tool_component(&tool_name, &tool_call_id, args);
        if let Some(tool) = self.pending_tools.borrow().get(&tool_call_id).cloned() {
            tool.borrow_mut()
                .mark_execution_started(started_at, ToolExecutionStartOptions::default());
        }
        self.start_tool_waiting_timer();
        self.set_working_message_for_active_tools();
        self.ui.request_render();
    }

    fn handle_tool_update_display(
        &self,
        tool_call_id: String,
        partial_result: pi_agent_core::agent::types::AgentToolResult,
    ) {
        let tool = self.pending_tools.borrow().get(&tool_call_id).cloned();
        if let Some(tool) = tool {
            let mut tool = tool.borrow_mut();
            tool.update_result(
                ToolExecutionResult {
                    content: partial_result.content.clone(),
                    details: partial_result.details.clone(),
                    is_error: false,
                },
                true,
                None,
            );
            self.ui.request_render();
        }
    }

    fn handle_tool_end_display(
        &self,
        tool_call_id: String,
        result: pi_agent_core::agent::types::AgentToolResult,
        is_error: bool,
        started_at: f64,
        finished_at: f64,
    ) {
        self.interaction
            .completed_tool_timings
            .borrow_mut()
            .insert((tool_call_id.clone()).into(), (started_at, finished_at));
        let tool = self.pending_tools.borrow_mut().shift_remove(&tool_call_id);
        let had_component = tool.is_some();
        if let Some(tool) = tool {
            let mut tool = tool.borrow_mut();
            tool.mark_execution_started(started_at, ToolExecutionStartOptions::default());
            tool.update_result(
                ToolExecutionResult {
                    content: result.content.clone(),
                    details: result.details.clone(),
                    is_error,
                },
                false,
                Some(finished_at),
            );
        }
        self.interaction
            .executing_tool_names
            .borrow_mut()
            .shift_remove(&tool_call_id);
        self.interaction
            .executing_tool_started_at
            .borrow_mut()
            .shift_remove(&tool_call_id);
        self.stop_tool_waiting_timer_if_idle();
        self.set_default_working_message("Thinking...");
        self.set_working_message_for_active_tools();
        if had_component {
            self.ui.request_render();
        }
    }

    fn handle_message_start_display(
        &self,
        message: AgentMessage,
        runtime_message_marker: Option<RuntimeMessageMarker>,
    ) {
        match &message {
            AgentMessage::Assistant(assistant) => {
                self.set_working_message_for_active_tools();
                let mut component_value = AssistantMessageComponent::new(
                    None,
                    self.interaction.hide_thinking_block.get(),
                    Some(self.markdown_theme()),
                    Some(self.interaction.hidden_thinking_label.borrow().clone()),
                    self.output_pad(),
                );
                component_value.set_mermaid_mode_source(self.mermaid_mode_source());
                component_value.set_streaming(true);
                component_value.update_content((**assistant).clone());
                let component_ref = component(component_value);
                self.transcript_tail_container
                    .borrow_mut()
                    .add_child(Rc::clone(&component_ref));
                *self.interaction.streaming_component.borrow_mut() = Some(component_ref);
                *self.interaction.streaming_message.borrow_mut() = Some((**assistant).clone());
                self.ui.request_render();
            }
            AgentMessage::Custom(_) => {
                self.add_message_to_chat(&message, false);
                self.ui.request_render();
            }
            AgentMessage::User(_) => {
                if crate::core::runtime_message_markers::is_duplicate_turn_guard_message(None, runtime_message_marker) {
                    return;
                }
                if !self.consume_prepared_user_message(&message) {
                    self.add_message_to_chat(&message, false);
                }
                self.update_pending_messages_display();
                self.ui.request_render();
            }
            AgentMessage::ToolResult(_) => {}
        }
    }

    fn handle_agent_end_display(&self) {
        self.stop_thinking_timer();
        self.interaction.executing_tool_names.borrow_mut().clear();
        self.interaction.executing_tool_started_at.borrow_mut().clear();
        self.stop_tool_waiting_timer_if_idle();
        if self.settings(|settings| settings.get_show_terminal_progress()) {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
        self.stop_working_loader();
        crate::modes::interactive::working_editor::clear_working_editor(&mut *self.editor().borrow_mut());
        self.discard_streaming_component();
        self.clear_pending_tool_components();
        self.ui.request_render();
    }

    fn handle_compaction_start_display(&self, event: crate::core::agent_session::CompactionStartEvent) {
        self.stop_working_loader();
        if self.settings(|settings| settings.get_show_terminal_progress()) {
            self.ui.terminal().borrow_mut().set_progress(true);
        }
        let previous_escape = self.default_editor.borrow().on_escape.clone();
        *self.interaction.auto_compaction_escape_handler.borrow_mut() = previous_escape;
        let session = self.session();
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            session.abort_compaction();
        }));
        self.status_container.borrow_mut().clear();
        *self.interaction.auto_compaction_source_hint.borrow_mut() = event.source_hint.clone();
        let cancel_hint = js_format!(
            "({} to cancel)",
            crate::modes::interactive::components::keybinding_hints::key_text("app.interrupt")
        );
        let label = format_compaction_start_label(&JsString::from(&event.reason), &cancel_hint);
        let ui = Rc::clone(&self.ui);
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            ui.request_render();
        });
        let loader = component(Loader::new(
            request_render,
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            label,
            Some(hidden_loader_indicator()),
        ));
        *self.interaction.auto_compaction_loader.borrow_mut() = Some(Rc::clone(&loader));
        self.status_container.borrow_mut().add_child(loader);
        self.set_prompt_activity(PromptActivitySource::Compaction, true);
        self.ui.request_render();
    }

    fn handle_compaction_end_display(&self, event: crate::core::agent_session::CompactionEndEvent) {
        if self.settings(|settings| settings.get_show_terminal_progress()) {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
        if let Some(handler) = self.interaction.auto_compaction_escape_handler.borrow_mut().take() {
            self.default_editor.borrow_mut().on_escape = Some(handler);
        }
        if self.interaction.auto_compaction_loader.borrow().is_some() {
            self.stop_auto_compaction_loader();
            self.status_container.borrow_mut().clear();
        }
        self.set_prompt_activity(PromptActivitySource::Compaction, false);
        if event.aborted {
            if event.reason == "manual" {
                self.show_error("Compaction cancelled");
            } else {
                self.show_status("Auto-compaction cancelled");
            }
        } else if let Some(result) = &event.result {
            let source_log_message = format_compaction_source_log_message(result.source.as_ref());
            self.rebuild_chat_after_compaction(result);
            self.footer.borrow_mut().invalidate();
            self.show_status(&source_log_message);
        } else if let Some(error) = event.error_message.as_ref().filter(|error| !error.is_empty()) {
            let source_hint = self.interaction.auto_compaction_source_hint.borrow().clone();
            let failure_message =
                format_compaction_failure_message(error, &JsString::from(&event.reason), source_hint.as_ref());
            if event.reason == "manual" {
                self.show_error(&failure_message);
            } else {
                self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                self.chat_container.borrow_mut().add_child(component(Text::new(
                    with_theme(|theme| theme.fg(ThemeColor::Error, failure_message.clone())),
                    1,
                    0,
                )));
            }
        }
        *self.interaction.auto_compaction_source_hint.borrow_mut() = None;
        self.sync_working_loader_visibility();
        if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
            tokio::task::spawn_local(async move {
                mode.flush_compaction_queue(event.will_retry).await;
            });
        }
        self.ui.request_render();
    }

    fn handle_retry_start_display(&self, event: crate::core::agent_session::AutoRetryStartEvent) {
        let previous_escape = self.default_editor.borrow().on_escape.clone();
        *self.interaction.retry_escape_handler.borrow_mut() = previous_escape;
        let session = self.session();
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            session.abort_retry();
        }));
        self.status_container.borrow_mut().clear();
        self.interaction.retry_countdown.borrow_mut().take();
        let attempt = event.attempt;
        let max_attempts = event.max_attempts;
        let retry_message = move |seconds: f64| {
            js_format!(
                "Retrying ({}/{}) in {}s... ({} to cancel)",
                attempt,
                max_attempts,
                pi_js_compat::number::js_number_to_string(seconds),
                crate::modes::interactive::components::keybinding_hints::key_text("app.interrupt")
            )
        };
        let ui = Rc::clone(&self.ui);
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            ui.request_render();
        });
        let loader = component(Loader::new(
            Rc::clone(&request_render),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Warning, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            retry_message((event.delay_ms / 1000.0).ceil()),
            Some(hidden_loader_indicator()),
        ));
        *self.interaction.retry_loader.borrow_mut() = Some(Rc::clone(&loader));
        let tick_loader = Rc::clone(&loader);
        let countdown = CountdownTimer::new(
            event.delay_ms,
            Some(request_render),
            Rc::new(move |seconds| set_loader_message(&tick_loader, retry_message(seconds))),
            Rc::new(|| {}),
        );
        *self.interaction.retry_countdown.borrow_mut() = Some(countdown);
        self.status_container.borrow_mut().add_child(loader);
        self.set_prompt_activity(PromptActivitySource::Retry, true);
        self.ui.request_render();
    }

    fn handle_retry_end_display(&self, event: crate::core::agent_session::AutoRetryEndEvent) {
        if let Some(handler) = self.interaction.retry_escape_handler.borrow_mut().take() {
            self.default_editor.borrow_mut().on_escape = Some(handler);
        }
        self.interaction.retry_countdown.borrow_mut().take();
        self.stop_retry_loader();
        self.set_prompt_activity(PromptActivitySource::Retry, false);
        if !event.success {
            self.show_error(&js_format!(
                "Retry failed after {} attempts: {}",
                event.attempt,
                event
                    .final_error
                    .as_ref()
                    .filter(|error| !error.is_empty())
                    .unwrap_or(&JsString::from("Unknown error"))
            ));
        }
        self.ui.request_render();
    }

    fn format_provider_stream_retry_message(retry: &pi_ai::types::ProviderRetryEvent) -> JsString {
        use pi_js_compat::number::js_number_to_string;
        let attempts = retry.max_attempts.map_or_else(
            || js_format!(" (attempt {})", js_number_to_string(retry.attempt)),
            |max| js_format!(" ({}/{})", js_number_to_string(retry.attempt), js_number_to_string(max)),
        );
        let delay = retry
            .delay_ms
            .map(|delay| js_format!(" in {}s", js_number_to_string((delay / 1000.0).ceil())))
            .unwrap_or_default();
        let fallback_transport = retry.fallback_transport.map(|transport| match transport {
            pi_ai::types::Transport::Sse => "SSE",
            pi_ai::types::Transport::Websocket => "WEBSOCKET",
            pi_ai::types::Transport::WebsocketCached => "WEBSOCKET-CACHED",
            pi_ai::types::Transport::Auto => "AUTO",
        });
        let action = fallback_transport.map_or_else(
            || js_format!("provider retry{}{}", attempts, delay),
            |transport| js_format!("falling back to {}", transport),
        );
        js_format!("{}: {}", action, retry.reason)
    }

    fn ensure_tool_component(&self, tool_name: &str, tool_call_id: &str, args: JsValue) {
        if let Some(existing) = self.pending_tools.borrow().get(tool_call_id).cloned() {
            existing.borrow_mut().update_args(args);
            return;
        }
        let tool = self.create_tool_component(tool_name, tool_call_id, args, &self.cwd());
        self.chat_container.borrow_mut().add_child(tool.clone());
        self.pending_tools
            .borrow_mut()
            .insert((tool_call_id.to_owned()).into(), tool);
    }

    /// Builds a tool execution component without mounting it.
    fn create_tool_component(
        &self,
        tool_name: &str,
        tool_call_id: &str,
        args: JsValue,
        cwd: &JsString,
    ) -> Rc<RefCell<ToolExecutionComponent>> {
        let request_render: Arc<dyn Fn() + Send + Sync> = {
            let sender = self.ui_sender.clone();
            Arc::new(move || {
                let _ = sender.send(UiRequest::RequestRender);
            })
        };
        let definition = self.session().extension_runner().get_tool_definition(tool_name);
        let component_value = ToolExecutionComponent::new(
            tool_name,
            tool_call_id,
            args,
            ToolExecutionOptions {
                show_images: Some(self.settings(|settings| settings.get_show_images())),
                image_width_cells: Some(self.settings(|settings| settings.get_image_width_cells())),
                hide_output: Some(self.settings(|settings| settings.get_hide_tool_output())),
            },
            definition,
            request_render,
            cwd,
        );
        let completion_sender = self.ui_sender.clone();
        component_value
            .borrow()
            .set_render_completion_executor(Some(Arc::new(move |completion| {
                if completion_sender
                    .send(UiRequest::RendererCompletion(completion))
                    .is_err()
                {
                    // Disposed owner: the same no-op boundary as InteractiveUiContext::send.
                }
            })));
        component_value
            .borrow_mut()
            .set_expanded(self.tool_output_expanded.get());
        component_value
    }

    fn notify_response_complete(&self) {
        self.close_response_complete_notification();
        let notification = crate::core::desktop_notification::send_desktop_notification(
            &crate::core::desktop_notification::DesktopNotification {
                title: JsString::from("Pi response complete"),
                body: JsString::from("Pi is idle and ready for your next message."),
                urgency: Some(crate::core::desktop_notification::DesktopNotificationUrgency::Normal),
                expire_time_ms: Some(crate::core::desktop_notification::PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS),
            },
            None,
        );
        *self.interaction.response_complete_notification.borrow_mut() = notification;
    }

    /// `clearTranscriptTail`.
    fn clear_transcript_tail(&self) {
        if let Some(region) = self.transcript_tail_region.borrow().as_ref() {
            region.clear();
        }
        self.transcript_tail_container.borrow_mut().clear();
    }

    /// `moveStreamingComponentToChat`.
    fn move_streaming_component_to_chat(&self) {
        let Some(component_ref) = self.interaction.streaming_component.borrow().clone() else {
            return;
        };
        self.clear_transcript_tail();
        if !self
            .chat_container
            .borrow()
            .children()
            .iter()
            .any(|child| Rc::ptr_eq(child, &component_ref))
        {
            self.chat_container.borrow_mut().add_child(component_ref);
        }
    }

    /// `discardStreamingComponent`.
    fn discard_streaming_component(&self) {
        if self.interaction.streaming_component.borrow().is_none() {
            return;
        }
        self.clear_transcript_tail();
        *self.interaction.streaming_component.borrow_mut() = None;
        *self.interaction.streaming_message.borrow_mut() = None;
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

#[cfg(test)]
mod ui_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lossless_ui_bridge_tests;
