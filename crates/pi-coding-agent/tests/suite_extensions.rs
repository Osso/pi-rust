// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[cfg(target_os = "linux")]
#[path = "support/peak_memory.rs"]
mod peak_memory;

#[path = "native_user_extensions.rs"]
pub mod native_user_extensions;
#[path = "native_user_extensions_process.rs"]
pub mod native_user_extensions_process;

#[path = "extension_context_supervisor_cancellation.rs"]
pub mod extension_context_supervisor_cancellation;
#[path = "extension_session_read_view.rs"]
pub mod extension_session_read_view;

#[path = "bwrap_file_tools.rs"]
pub mod bwrap_file_tools;
#[path = "bwrap_profiles.rs"]
pub mod bwrap_profiles;
#[path = "bwrap_repin.rs"]
pub mod bwrap_repin;
#[path = "computer_use_tools.rs"]
pub mod computer_use_tools;

#[path = "bundled_commands.rs"]
pub mod bundled_commands;
#[path = "bundled_extensions.rs"]
pub mod bundled_extensions;
#[path = "bundled_extensions_tools.rs"]
pub mod bundled_extensions_tools;
#[path = "codex_daybreak.rs"]
pub mod codex_daybreak;
#[path = "codex_usage_extension.rs"]
pub mod codex_usage_extension;
#[path = "mcp_servers_extension.rs"]
pub mod mcp_servers_extension;
#[path = "detached_pyrun_evaluation.rs"]
pub mod detached_pyrun_evaluation;
#[path = "goal_extension.rs"]
pub mod goal_extension;
#[path = "goal_rendering.rs"]
pub mod goal_rendering;
#[path = "goal_review_evidence.rs"]
pub mod goal_review_evidence;
#[path = "goal_scheduling.rs"]
pub mod goal_scheduling;
#[path = "list_extensions.rs"]
pub mod list_extensions;
#[path = "loop_runtime.rs"]
pub mod loop_runtime;
#[path = "lossless_extension_loader.rs"]
pub mod lossless_extension_loader;
#[path = "pyrun_extension.rs"]
pub mod pyrun_extension;
#[path = "pyrun_session_proxy.rs"]
pub mod pyrun_session_proxy;
#[path = "raw_extension_dialogs.rs"]
pub mod raw_extension_dialogs;
#[path = "raw_extension_ui_types.rs"]
pub mod raw_extension_ui_types;
#[path = "session_autoname.rs"]
pub mod session_autoname;
#[path = "supervisor_session.rs"]
pub mod supervisor_session;

// Shared support is compiled once per integration target.
#[path = "support/bundled.rs"]
pub mod shared_bundled;
#[path = "support/bundled_extension_load.rs"]
pub mod shared_bundled_extension_load;
#[path = "support/bundled_extensions.rs"]
pub mod shared_bundled_extensions;
#[path = "../examples/extensions/doom_overlay/doom_engine.rs"]
pub mod shared_doom_engine;
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/extension_examples_e.rs"]
pub mod shared_extension_examples_e;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "../examples/extensions/forms.rs"]
pub mod shared_forms;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "support/tool_context.rs"]
pub mod shared_tool_context;
#[path = "../../pi-tui/tests/support/virtual_terminal.rs"]
pub mod shared_tui_virtual_terminal;
#[path = "support/ui_thread.rs"]
pub mod shared_ui_thread;

#[path = "ask_secret_process.rs"]
pub mod ask_secret_process;
#[path = "example_ssh.rs"]
pub mod example_ssh;
#[path = "extension_example_forms.rs"]
pub mod extension_example_forms;

#[path = "extension_example_space_invaders.rs"]
pub mod extension_example_space_invaders;

#[path = "example_commands.rs"]
pub mod example_commands;
#[path = "example_custom_header.rs"]
pub mod example_custom_header;
#[path = "example_notification_rejections.rs"]
pub mod example_notification_rejections;
#[path = "example_provider_payload.rs"]
pub mod example_provider_payload;
