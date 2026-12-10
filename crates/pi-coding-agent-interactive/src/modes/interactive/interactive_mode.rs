//! Composition root for the interactive TUI.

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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// Checks the error code, not the error class.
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
    let root: JsString = match normalized_prefix.to_utf8().ok()?.as_str() {
        "~" => "~/".into(),
        ".." => "../".into(),
        "." => "./".into(),
        _ => return None,
    };
    Some(directory_completion_value(&root, quoted, &root))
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
    let filtered = search_models(&items, prefix, std::clone::Clone::clone);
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
    let body = message.find(marker).map_or_else(
        || message.clone(),
        |index| {
            let remainder = message.slice(index + marker.len(), message.len());
            remainder
                .find(marker)
                .map_or_else(|| remainder.clone(), |end| remainder.slice(0, end))
        },
    );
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
            info.push_str(&js_format!(
                "{} {}\n",
                theme.fg(ThemeColor::Dim, "Name:"),
                pi_tui::utils::blank_control_characters(name)
            ));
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
        .map(pi_js_compat::js_json::JsString::trim)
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

/// A session event stamped with the transcript generation current when it was emitted.
pub(super) type SessionDisplayEvent = (u64, AgentSessionEvent);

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
/// Async callbacks start before the next key; pending work must not block input.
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
    #[cfg(test)]
    question_clipboard_image: std::sync::Mutex<Option<pi_ai::types::ImageContent>>,
    rows: std::sync::atomic::AtomicUsize,
    columns: std::sync::atomic::AtomicUsize,
}

impl UiShared {
    fn new() -> Self {
        Self {
            owner_thread: std::thread::current().id(),
            #[cfg(test)]
            question_clipboard_image: std::sync::Mutex::new(None),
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
    with_loader(loader, |loader| loader.set_message(message));
}

fn stop_loader(loader: &ComponentRef) {
    with_loader(loader, Loader::stop);
}

fn with_loader(loader: &ComponentRef, update: impl FnOnce(&mut Loader)) {
    if let Some(loader) = loader
        .borrow_mut()
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Loader>())
    {
        update(loader);
    }
}

/// `InteractiveMode`: TUI rendering and user interaction for the coding agent.
/// Checks the core target shape without optional capability methods.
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
    events: RefCell<Option<tokio::sync::mpsc::UnboundedSender<SessionDisplayEvent>>>,
    /// Bumped when the transcript is rebuilt from session state; see `handle_session_event`.
    transcript_generation: Arc<AtomicU64>,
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
    defer_core_footer: Cell<bool>,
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
    /// Held for one external editor round trip, so repeated requests run one after another.
    external_editor_turn: tokio::sync::Mutex<()>,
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
    let mut text = js_format!("**{}**\n{}", title, HOTKEY_TABLE_HEADER);
    for (actions, description) in rows {
        let keys: Vec<_> = actions.iter().map(|action| key_display_text(*action)).collect();
        text.push_str(hotkey_table_row(&keys, &JsString::from(*description)));
    }
    text
}

const HOTKEY_TABLE_HEADER: &str = "| Key | Action |\n|-----|--------|\n";

/// One `/hotkeys` table row; `|` in a key or description is escaped so it stays in its cell.
fn hotkey_table_row(keys: &[JsString], description: &JsString) -> JsString {
    let keys = JsString::join(
        keys.iter().map(|key| js_format!("`{}`", key.replace("|", "\\|"))),
        " / ",
    );
    js_format!("| {} | {} |\n", keys, description.replace("|", "\\|"))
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
            // An external SIGINT (`kill -INT`) shuts down like SIGTERM; Ctrl+C in raw mode is a key.
            let (Ok(mut terminate), Ok(mut interrupt)) =
                (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
            else {
                return;
            };
            let received = tokio::select! {
                received = terminate.recv() => received,
                received = interrupt.recv() => received,
            };
            if received.is_some() {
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
                // A closed terminal also sends SIGHUP; restarting would only fail on the dead terminal.
                if pi_tui::is_stdin_terminal_hung_up() {
                    mode.emergency_terminal_exit();
                }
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
    // An empty TMUX value also means the session is outside tmux.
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
mod auth_interaction;
mod bash_command;
mod bindings;
mod chat_messages;
mod commands;
mod compaction;
mod construction;
mod editor_input;
mod editor_widgets;
mod event_display;
mod extension_dialogs;
mod extension_ui;
mod extension_ui_context;
mod follow_up_queue;
mod loaded_resources;
mod login;
mod main_loop;
mod model_selectors;
mod session_navigation;
mod settings_actions;
mod signals;
mod slash_dispatch;
mod trust_selectors;
mod tui_handle;
mod view_status;
mod working_loader;
use auth_interaction::{AuthUiEvent, AuthUiState, InteractiveAuthInteraction, ManualCodePromise};
use extension_ui_context::{
    ExtensionComponentAdapter, ExtensionWidget, InteractiveOverlayHandle, InteractiveUiContext,
    InteractiveUiTuiBackend, LocalExtensionUiCustomFactory, MAX_WIDGET_LINES,
};

use tui_handle::InteractiveThemeUi;
pub use tui_handle::{
    AnyEditorHandle, InteractiveTuiHandle, InteractiveTuiHost, InteractiveTuiOptions, Renderer, SharedBorderedLoader,
    SharedContainer, SharedLoginDialog, SharedSessionSelector, create_interactive_tui,
};

#[cfg(test)]
mod ui_tests;

#[cfg(test)]
mod ui_tests_models;

#[cfg(test)]
mod ui_tests_overlay;

#[cfg(test)]
mod ui_tests_commands;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lossless_ui_bridge_tests;
