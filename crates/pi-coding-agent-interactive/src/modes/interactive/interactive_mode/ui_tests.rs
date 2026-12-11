mod scripted_registry {
    use crate as pi_coding_agent;
    include!(concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
        "/tests/support/scripted_registry.rs"
    ));
}
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use pi_agent_core::agent::{Agent, AgentInitialState, AgentOptions};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxModelDefinition, RegisterFauxProviderOptions, faux_assistant_message, faux_provider, faux_text,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{Context, Model};
use pi_tui::terminal::{Terminal, TerminalEvent, TerminalRawModeError};

use super::*;
use crate::core::agent_session::{AgentSession, AgentSessionConfig};
use crate::core::agent_session_runtime::{
    AgentSessionRuntimeDiagnostic, CreateAgentSessionRuntimeOptions, CreateAgentSessionRuntimeResult,
    create_agent_session_runtime,
};
use crate::core::agent_session_services::AgentSessionServices;
use crate::core::auth_storage::AuthStorage;
use crate::core::extensions::InputEventResult;
use crate::core::model_registry::ModelRegistry;
use crate::core::resource_loader::StaticResourceLoader;
use crate::core::session_manager::SessionManager;
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};

mod terminal_fixture;
mod terminal_text;
pub(super) use terminal_fixture::CaptureTerminal;
use terminal_fixture::completed_fixture_response;
mod clipboard_and_queue;
mod coordination_and_relocation;
mod mode_fixture;
use mode_fixture::{
    NotifyGate, TestModeSetup, build_mode_with_extra_providers, build_mode_with_loader, build_mode_with_settings,
    build_mode_with_setup, init_dark_theme, js_path, pump, single_extension_loader, start_ui, take_test_user_input,
    take_test_user_inputs, type_and_submit,
};
pub(super) use mode_fixture::{build_mode, build_mode_with_persisted_session, start};
mod reload_and_settings;
pub(super) use reload_and_settings::bind_test_extension_context;
mod viewed_child_models;
use viewed_child_models::wait_for_terminal_text;
mod editor_input_and_autocomplete;
mod model_completion_and_resources;
use model_completion_and_resources::init_zero_index_theme;
mod extension_dialogs;
mod extension_widgets_and_settings;
mod session_commands;
use extension_widgets_and_settings::{DisposableWidget, StaticWidget, activate_setting, open_settings, settings_file};
mod project_grants_and_selectors;
mod resume_errors;
use resume_errors::write_resume_test_session;
mod child_agent_fixture;
mod fork_and_model_scope;
mod session_transitions;
mod share_commands;
mod startup_notices_and_activity;
mod tree_navigation;
pub(super) use child_agent_fixture::chat_text;
use child_agent_fixture::{
    FakeClock, FakeLiveChildAgentSession, build_mode_with_store, completed_child_tool_event, spawn_agent, status_text,
    test_store, write_child_session,
};
mod activity_timers;
mod child_transcripts;
mod compaction_display;
mod extension_custom_layouts;
mod extension_editors;
use extension_custom_layouts::{FocusedExtensionInput, LocalEditorForm, SizedExtensionInput};
mod custom_renderers;
mod extension_factory_settlement;
mod extension_overlay_lifecycle;
use custom_renderers::{build_mode_with_custom_entry_renderer, custom_entry};
mod editor_shortcuts_and_restart;
mod transcript_rendering;
use editor_shortcuts_and_restart::{DisposingFooter, TestEditorComponent, build_mode_for_stop, stop_settings};
mod queued_input_and_bash;
mod renderer_and_footer;
mod startup_header;

include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_transfer_commands.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_display_commands.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_help_notices.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_event_display.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_audit_native.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_startup.rs"
));
use mode_fixture::RuntimeRequestObserver;
use startup_notices_and_activity::EmptyBody;
use tree_navigation::gated_input_loader;
