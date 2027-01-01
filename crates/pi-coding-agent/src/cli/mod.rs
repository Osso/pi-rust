pub use pi_coding_agent_core::cli::args;

pub mod config_selector;
pub mod control_command;
pub mod debug_command;
pub(crate) mod export_terminal;
pub mod file_processor;
pub mod initial_message;
pub mod list_extensions;
pub mod list_models;
pub mod list_tools;
pub mod login_command;
mod project_archive_command;
pub mod project_trust;
pub mod questions_control;
pub mod questions_list;
pub mod questions_tui;
mod redact_secrets_command;
pub mod resident_console_command;
mod server_access;
#[cfg(target_os = "linux")]
mod server_approve;
#[cfg(target_os = "linux")]
mod server_attest;
mod server_authsudo_proof;
#[cfg(target_os = "linux")]
mod server_capability;
#[cfg(target_os = "linux")]
mod server_capability_cli;
#[cfg(target_os = "linux")]
mod server_capability_token;
pub mod server_command;
pub mod server_command_handlers;
mod server_computer_use_commands;
pub mod server_control_requests;
pub mod server_daemon;
mod server_default_model;
#[cfg(target_os = "linux")]
mod server_deployments;
mod server_device_frames;
mod server_device_http;
mod server_device_push;
mod server_devices;
#[cfg(unix)]
mod server_federation;
mod server_health;
pub mod server_hub;
pub mod server_hub_requests;
#[cfg(unix)]
pub mod server_launch;
pub mod server_link_heartbeat;
pub mod server_list_directory;
pub mod server_load;
#[cfg(target_os = "linux")]
mod server_local_network;
pub mod server_logins;
pub mod server_move_folder;
pub mod server_move_source;
pub mod server_move_tail;
pub mod server_move_target;
pub mod server_question_handlers;
pub mod server_question_utils;
mod server_read_session_file;
pub mod server_relay;
mod server_remote_grant_commands;
pub mod server_remote_grants;
pub mod server_restore;
mod server_secret_prompts;
pub mod server_session_admin;
pub mod server_session_agents;
mod server_session_flag_commands;
#[cfg(target_os = "linux")]
mod server_session_grants;
#[cfg(target_os = "linux")]
mod server_session_identity;
pub mod server_spoke_link;
mod server_stall_log;
pub mod server_stop_notice;
mod server_subscription_quota;
#[cfg(target_os = "linux")]
mod server_user_requests;
#[cfg(target_os = "linux")]
mod server_user_requests_cli;
pub mod server_worker;
mod server_write_session_file;
pub mod session_picker;
pub mod sessions_command;
pub mod startup_ui;
pub mod windows_service;
pub use control_command::{ControlCommandDependencies, ControlCommandOutcome, handle_control_command};
pub use debug_command::{DebugCommandDependencies, DebugCommandOutcome, attach_debug_repl, handle_debug_command};
pub use file_processor::{FileProcessorError, ProcessFileOptions, ProcessedFiles, process_file_arguments};
pub use list_models::{ListModelsIo, ListModelsRuntime, StdioListModelsIo, format_token_count};
pub use list_tools::{format_tool_inventory, list_tools};
pub use login_command::{
    BrowserCliOpener, LoginCommandDependencies, LoginCommandOutcome, LoginIo, RunLoginCommandOptions, StdioLoginIo,
    handle_login_command, run_login_command,
};
pub use project_archive_command::run_project_archive_command;
pub use project_trust::{CreateProjectTrustContextOptions, ProjectTrustStartupUi, create_project_trust_context};
pub use questions_control::handle_questions_control;
pub use questions_tui::handle_questions_command;
pub use server_daemon::handle_server_command;
pub use server_read_session_file::run_project_read_file_command;
pub use server_write_session_file::run_project_write_file_command;
pub use sessions_command::{SessionsCommandDependencies, SessionsCommandOutcome, handle_sessions_command};

/// `--help` or `-h`, as accepted after a CLI command or subcommand name.
pub(crate) fn is_help_flag(arg: Option<&String>) -> bool {
    matches!(arg.map(String::as_str), Some("--help" | "-h"))
}
