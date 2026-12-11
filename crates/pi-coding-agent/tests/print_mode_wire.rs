use crate::mode_harness;

use pi_coding_agent::modes::rpc::{DEFAULT_EVENT_TIMEOUT, RpcClient, RpcClientOptions, RpcCommandBody};
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::shared_executable_script as executable_script;
use mode_harness::{ModeHarness, Normalizer, create_package_dir};
use pi_agent_core::agent::AgentMessage;
use pi_ai::types::AssistantMessage;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::utils::clipboard::copy_to_clipboard;
use pi_coding_agent::utils::clipboard_image::ClipboardEnvironment;
use pi_coding_agent::utils::clipboard_native::{ClipboardError, ClipboardModule};
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use serde_json::{Value, json};
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::time::Instant;
use tempfile::TempDir;

#[tokio::test]
async fn clipboard_text_process_matrix() {
    run_matrix(None).await;
}

#[path = "print_mode_wire/support_1.rs"]
mod support_1;

#[path = "print_mode_wire/support_2.rs"]
mod support_2;

#[path = "print_mode_wire/part_1.rs"]
mod part_1;

#[path = "print_mode_wire/part_2.rs"]
mod part_2;

#[path = "print_mode_wire/resource_paths.rs"]
mod resource_paths;

use support_1::*;
use support_2::*;
