use pi_agent_core::agent::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_coding_agent::core::tools::tool_definition_wrapper::{ToolOutputSpill, cap_tool_result_output};
use pi_js_compat::js_json::{JsString, encode_node_utf8};

#[test]
fn spill_path_remains_raw_in_footer_and_details_but_encodes_for_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let path = JsString::from(temp.path().to_str().unwrap()) + "/spill-" + JsString::from_utf16(vec![0xd800]);
    let text = JsString::from("line\n".repeat(4_000));
    let mut spill = ToolOutputSpill {
        full_output_path: Some(path.clone()),
        ..Default::default()
    };
    let capped = cap_tool_result_output(
        AgentToolResult {
            content: vec![TextOrImageContent::Text(TextContent::new(text.clone()))],
            details: None,
            is_error: None,
            terminate: None,
        },
        &mut spill,
    )
    .unwrap();
    let TextOrImageContent::Text(output) = &capped.content[0] else {
        panic!("text result")
    };
    assert!(output.text.contains(&path));
    assert_eq!(capped.details.unwrap()["fullOutputPath"].as_string(), Some(&path));
    assert_eq!(spill.full_output_path, Some(path.clone()));
    assert_eq!(
        std::fs::read(encode_node_utf8(&path)).unwrap(),
        encode_node_utf8(&text).as_bytes()
    );
}

#[test]
fn wrapper_spill_reads_mutable_tmpdir_priority() {
    const CHILD: &str = "PI_WRAPPER_TMPDIR_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = std::path::PathBuf::from(root);
        let after = root.join("after");
        let mut spill = ToolOutputSpill::default();
        let text = "line\n".repeat(4000);
        let result = AgentToolResult {
            content: vec![TextOrImageContent::Text(TextContent::new(text.clone()))],
            details: None,
            is_error: None,
            terminate: None,
        };
        pi_js_compat::process_env::set("TMPDIR", "");
        pi_js_compat::process_env::set("TMP", after.to_str().unwrap());
        let capped = cap_tool_result_output(result, &mut spill).unwrap();
        let path = spill.full_output_path.unwrap();
        assert_eq!(capped.details.unwrap()["fullOutputPath"].as_string(), Some(&path));
        let file = std::path::PathBuf::from(encode_node_utf8(&path));
        assert_eq!(file.parent(), Some(after.as_path()));
        assert_eq!(std::fs::read(file).unwrap(), text.as_bytes());
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let before = root.path().join("before");
    std::fs::create_dir(&before).unwrap();
    std::fs::create_dir(root.path().join("after")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "lossless_tool_output_spill::wrapper_spill_reads_mutable_tmpdir_priority",
        ])
        .env(CHILD, root.path())
        .env("TMPDIR", before)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}
