use pi_coding_agent::cli::list_tools::{format_tool_inventory, list_tools};
use pi_coding_agent::core::extensions::types::ToolInfo;
use pi_coding_agent::core::source_info::{SourceInfo, SourceOrigin, SourceScope};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use serde_json::json;

fn tool(name: &str, description: &str, source: &str, path: &str) -> ToolInfo {
    ToolInfo {
        name: name.to_owned(),
        description: description.into(),
        parameters: json!({"type": "object"}),
        prompt_guidelines: None,
        source_info: SourceInfo {
            path: path.into(),
            source: source.into(),
            scope: SourceScope::User,
            origin: SourceOrigin::TopLevel,
            base_dir: None,
        },
    }
}

#[test]
fn astral_truncation_respects_display_columns_without_splitting_wide_characters() {
    let tools = vec![tool(
        "astral",
        &format!("{}\u{1F600}tail", "d".repeat(50)),
        "builtin",
        "<builtin:astral>",
    )];
    let expected = JsString::from(format!("{}...", "d".repeat(50)));
    let inventory = format_tool_inventory(&tools, &[]);

    assert!(inventory.contains(expected));
    assert!(encode_node_utf8(&list_tools(&tools, &[])).contains(&format!("{}...", "d".repeat(50))));
}

#[test]
fn list_tools_appends_the_console_log_newline() {
    let tools = vec![tool("read", "Read file contents", "builtin", "<builtin:read>")];
    assert_eq!(
        list_tools(&tools, &["read".to_owned()]),
        format_tool_inventory(&tools, &["read".to_owned()]) + "\n"
    );
}
