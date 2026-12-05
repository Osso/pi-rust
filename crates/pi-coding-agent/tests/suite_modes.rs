// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

pub static SUPERVISOR_CLIENT_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[path = "export_terminal.rs"]
pub mod export_terminal;

#[path = "auth_phase1_modes.rs"]
pub mod auth_phase1_modes;
#[path = "cli_mode.rs"]
pub mod cli_mode;
#[path = "clipboard_native.rs"]
pub mod clipboard_native;
#[path = "differential_model_catalog_cache.rs"]
pub mod differential_model_catalog_cache;
#[path = "differential_print_mode.rs"]
pub mod differential_print_mode;
#[path = "differential_rpc_client.rs"]
pub mod differential_rpc_client;
#[path = "lossless_model_scope.rs"]
pub mod lossless_model_scope;
#[path = "lossless_package_cli.rs"]
pub mod lossless_package_cli;
#[path = "support/mode_harness.rs"]
pub mod mode_harness;
#[path = "model_resolver.rs"]
pub mod model_resolver;
#[path = "modes_index.rs"]
pub mod modes_index;
#[path = "package_manager_cli.rs"]
pub mod package_manager_cli;
#[path = "print_mode_wire.rs"]
pub mod print_mode_wire;
#[path = "rpc_client.rs"]
pub mod rpc_client;
#[path = "rpc_jsonl.rs"]
pub mod rpc_jsonl;
#[path = "rpc_mode_wire_a.rs"]
pub mod rpc_mode_wire_a;
#[path = "rpc_mode_wire_b.rs"]
pub mod rpc_mode_wire_b;
#[path = "rpc_types.rs"]
pub mod rpc_types;
#[path = "supervisor_client.rs"]
pub mod supervisor_client;

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
