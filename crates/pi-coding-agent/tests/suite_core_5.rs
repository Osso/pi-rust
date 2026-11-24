// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[path = "settings_manager_drain.rs"]
pub mod settings_manager_drain;
#[path = "shell.rs"]
pub mod shell;
#[path = "skill_block.rs"]
pub mod skill_block;
#[path = "skills.rs"]
pub mod skills;
#[path = "slash_commands.rs"]
pub mod slash_commands;
#[path = "sleep.rs"]
pub mod sleep;
#[path = "source_info.rs"]
pub mod source_info;
#[path = "standalone_worker_factories.rs"]
pub mod standalone_worker_factories;
#[path = "standalone_worker_main_process.rs"]
pub mod standalone_worker_main_process;
#[path = "standalone_worker_runtime.rs"]
pub mod standalone_worker_runtime;
#[path = "status_indicator_api.rs"]
pub mod status_indicator_api;
#[path = "summary_stream_acquisition.rs"]
pub mod summary_stream_acquisition;
#[path = "system_prompt.rs"]
pub mod system_prompt;
#[path = "telemetry_provider_attribution.rs"]
pub mod telemetry_provider_attribution;
#[path = "terminal_current_directory.rs"]
pub mod terminal_current_directory;
#[path = "terminal_outbox_delivery.rs"]
pub mod terminal_outbox_delivery;
#[path = "test_isolation.rs"]
pub mod test_isolation;
#[path = "thinking_level_validator.rs"]
pub mod thinking_level_validator;
#[path = "usage_totals.rs"]
pub mod usage_totals;
#[path = "windows_self_update.rs"]
pub mod windows_self_update;

// Shared support is compiled once per integration target.
#[path = "support/oracle.rs"]
pub mod shared_oracle;
