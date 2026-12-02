// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

pub static SUPERVISOR_CLIENT_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[path = "export_terminal.rs"]
pub mod export_terminal;

#[path = "support/mode_harness.rs"]
mod mode_harness;

#[path = "auth_phase1_modes.rs"]
pub mod auth_phase1_modes;
#[path = "cli_mode.rs"]
pub mod cli_mode;
#[path = "clipboard_native.rs"]
pub mod clipboard_native;
#[path = "differential_cli_mode.rs"]
pub mod differential_cli_mode;
#[path = "differential_list_models.rs"]
pub mod differential_list_models;
#[path = "differential_model_catalog_cache.rs"]
pub mod differential_model_catalog_cache;
#[path = "differential_package_manager_cli.rs"]
pub mod differential_package_manager_cli;
#[path = "differential_print_mode.rs"]
pub mod differential_print_mode;
#[path = "differential_rpc_client.rs"]
pub mod differential_rpc_client;
#[path = "differential_rpc_jsonl.rs"]
pub mod differential_rpc_jsonl;
#[path = "differential_rpc_mode.rs"]
pub mod differential_rpc_mode;
#[path = "differential_supervisor_client.rs"]
pub mod differential_supervisor_client;
#[path = "lossless_model_scope.rs"]
pub mod lossless_model_scope;
#[path = "lossless_package_cli.rs"]
pub mod lossless_package_cli;
#[path = "model_registry_clear_cache_repin.rs"]
pub mod model_registry_clear_cache_repin;
#[path = "model_registry_compat_requests.rs"]
pub mod model_registry_compat_requests;
#[path = "model_registry_frozen.rs"]
pub mod model_registry_frozen;
#[path = "model_registry_oauth_throw_probe.rs"]
pub mod model_registry_oauth_throw_probe;
#[path = "model_registry_repin.rs"]
pub mod model_registry_repin;
#[path = "model_resolver.rs"]
pub mod model_resolver;
#[path = "modes_index.rs"]
pub mod modes_index;
#[path = "package_manager_cli.rs"]
pub mod package_manager_cli;
#[path = "rpc_client.rs"]
pub mod rpc_client;
#[path = "rpc_client_frozen_server.rs"]
pub mod rpc_client_frozen_server;
#[path = "rpc_jsonl.rs"]
pub mod rpc_jsonl;
#[path = "rpc_jsonl_errors.rs"]
pub mod rpc_jsonl_errors;
#[path = "rpc_persisted_branch.rs"]
mod rpc_persisted_branch;
#[path = "rpc_types.rs"]
pub mod rpc_types;
#[path = "supervisor_client.rs"]
pub mod supervisor_client;

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/oracle.rs"]
pub mod shared_oracle;
