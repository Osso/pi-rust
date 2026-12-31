//! Differential tests: session directory and session/coordination tools against the pinned TypeScript source.

use pi_js_compat::js_json::JsString;

#[test]
fn broadcast_tool_unavailable_channel_post_available() {
    use pi_coding_agent::core::tools::{ToolsOptions, create_all_tool_definitions};

    let tools = create_all_tool_definitions(&JsString::from("/tmp"), ToolsOptions::default());
    assert!(!tools.iter().any(|(name, _)| name.as_str() == "broadcast"));
    assert!(tools.iter().any(|(name, _)| name.as_str() == "channel_post"));
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/tool_context.rs"]
pub mod shared_tool_context;
