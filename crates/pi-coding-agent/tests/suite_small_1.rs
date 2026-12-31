// Small integration tests in one program: each test program costs a link in every build.
// Tests that change process-wide state or start their own program again stay separate.

#[path = "support/ui_thread.rs"]
pub mod shared_ui_thread;
// These two only add methods to the shared harness.
#[path = "support/bundled_extension_commands.rs"]
pub mod command_support;
#[path = "support/bundled_extension_load.rs"]
pub mod shared_bundled_extension_load;

#[path = "support/mode_harness.rs"]
pub mod mode_harness;
#[path = "support/render_theme.rs"]
pub mod render_theme;
pub use shared_scripted_registry as scripted_registry;
#[path = "support/bundled_extensions.rs"]
pub mod shared_bundled_extensions;
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "support/windows_cleanup.rs"]
pub mod windows_cleanup;

#[path = "agent_session_codex_pool_deadline.rs"]
pub mod agent_session_codex_pool_deadline;
#[path = "agent_session_services.rs"]
pub mod agent_session_services;
#[path = "auth_codex_credential_order.rs"]
pub mod auth_codex_credential_order;
#[path = "bash_core.rs"]
pub mod bash_core;
#[path = "bash_stdin.rs"]
pub mod bash_stdin;
#[path = "bundled_extensions_run_plan.rs"]
pub mod bundled_extensions_run_plan;
#[path = "components.rs"]
pub mod components;
#[path = "config_runtime_error_carriers.rs"]
pub mod config_runtime_error_carriers;
#[path = "deprecation.rs"]
pub mod deprecation;
#[path = "example_custom_footer.rs"]
pub mod example_custom_footer;
#[path = "example_qna.rs"]
pub mod example_qna;
#[path = "example_tic_tac_toe.rs"]
pub mod example_tic_tac_toe;
#[path = "lossless_agent_session_paths.rs"]
pub mod lossless_agent_session_paths;
#[path = "lossless_tool_paths.rs"]
pub mod lossless_tool_paths;
#[path = "model_registry_registration_repin.rs"]
pub mod model_registry_registration_repin;
#[path = "model_selector.rs"]
pub mod model_selector;
#[path = "remote_tool_close.rs"]
pub mod remote_tool_close;
#[path = "rpc_login_required.rs"]
pub mod rpc_login_required;
#[path = "server_federation.rs"]
pub mod server_federation;
#[path = "server_protocol.rs"]
pub mod server_protocol;
#[path = "session_tools.rs"]
pub mod session_tools;
#[path = "settings_selector.rs"]
pub mod settings_selector;
#[path = "version_check_release.rs"]
pub mod version_check_release;
#[path = "windows_service.rs"]
pub mod windows_service;
#[path = "windows_spoke.rs"]
pub mod windows_spoke;
