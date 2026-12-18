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
use crate::modes::interactive::components::keybinding_hints::{
    KeyTextFormatOptions, bound_key_hint, bound_key_texts, key_text, raw_key_hint,
};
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

thread_local! {
    static MODE_REGISTRY: std::cell::RefCell<HashMap<usize, std::rc::Weak<InteractiveMode>>> =
        std::cell::RefCell::new(HashMap::new());
    static NEXT_MODE_ID: std::cell::Cell<usize> = const { std::cell::Cell::new(1) };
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

type PendingToolComponents = IndexMap<JsString, Rc<RefCell<ToolExecutionComponent>>>;

#[derive(Default)]
struct ExternalEditorState {
    /// Held for one external editor round trip, so repeated requests run one after another.
    turn: tokio::sync::Mutex<()>,
    /// Draft file of the open external editor; signal exits remove it.
    draft: RefCell<Option<JsString>>,
}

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
    external_editor: ExternalEditorState,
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

mod terminal_failures;
use terminal_failures::{
    CrashAction, TerminalErrorAction, crash_action, extension_terminal_input_error_message,
    payload_is_dead_terminal_error, terminal_error_action,
};
pub use terminal_failures::{is_dead_terminal_error, terminal_error_message};
mod completion_helpers;
use completion_helpers::{autocomplete_item_from_value, drive_autocomplete, model_argument_completions};
pub(crate) use completion_helpers::{get_directory_completions, quote_if_needed};
mod display_text;
pub use display_text::{
    ExpandableText, format_compaction_failure_message, format_compaction_start_label, format_resume_command,
};
use display_text::{
    expand_component, format_aborted_message, format_compaction_source_log_message, format_session_info,
    loaded_theme_source_path, snapshot_session_event_for_display,
};
pub(crate) use display_text::{format_compact_list, format_follow_up_preview, is_skill_invocation, section_header};
mod mode_callbacks;
pub use mode_callbacks::FooterHandle;
use mode_callbacks::{
    ACTIVE_INTERACTIVE_MODE, await_ui_response, cancel_restores_editor, create_compaction_queue_delivery_error_handler,
    create_compaction_queue_prompt_error_handler, dispose_extension_component, hidden_loader_indicator,
    prepared_user_message_callback, prompt_compaction_queue_message, register_mode, respond_once,
    runtime_auth_status_callback, set_loader_message, spawn_mode_action, stop_loader, with_mode,
};
mod selector_helpers;
use selector_helpers::{
    HOTKEY_TABLE_HEADER, get_builtin_command_conflict_diagnostics, hotkey_table_row, read_editing_hotkeys,
    read_navigation_hotkeys, read_other_hotkeys, resolve_enabled_models_persist_target, sort_named_sessions_first,
    tree_filter_mode,
};
mod view_construction;
use view_construction::SettingsMarkdownTheme;
mod child_transcript;
pub use child_transcript::read_child_transcript;
use child_transcript::{
    AGENT_SLOT_KEYBINDINGS, MAX_AGENT_LOG_VIEW_BYTES, MAX_CHILD_TRANSCRIPT_RELOAD_RETRIES,
    find_readable_agent_file_path, is_complete_jsonl_file, is_interruptible_lifecycle, is_steerable_agent,
};
mod terminal_setup;
pub use terminal_setup::{check_tmux_keyboard_setup, check_tmux_keyboard_setup_with};
use terminal_setup::{spawn_external_editor, spawn_signal_handlers};
mod event_helpers;
use event_helpers::{agent_event, is_main_session_display_event};
mod command_helpers;
use command_helpers::{changelog_display_for, json_string};
mod ui_requests;
pub use ui_requests::UiShared;
use ui_requests::{PendingClipboardTempFileCleanup, UiRequest};
mod agent_view;
mod agent_view_render;
mod auth_interaction;
mod bash_command;
mod bindings;
mod cache_drop;
use cache_drop::CacheDropTracker;
mod chat_messages;
mod commands;
mod compaction;
mod construction;
mod editor_input;
mod editor_widgets;
mod event_display;
mod extension_chrome;
mod extension_custom;
mod extension_dialogs;
mod extension_ui;
mod extension_ui_context;
mod follow_up_queue;
mod loaded_resources;
mod login;
mod main_loop;
mod model_selectors;
mod recovery_display;
mod reload_commands;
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
fn fixture_package() -> PathBuf {
    // A shared Cargo target can reuse a test binary compiled in a different checkout.
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"))
        .join("../pi-coding-agent")
}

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
