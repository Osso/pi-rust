use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::edit::{EditOperations, EditTool, EditToolOptions, create_edit_tool_definition};
use pi_coding_agent::core::tools::write::WriteTool;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

fn execute(tool: &dyn AgentTool, params: JsValue) -> Result<AgentToolResult, JsString> {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute("call".into(), params, None, Arc::new(|_result| Ok(())), None))
        .map_err(|error| error.message)
}

fn text(result: &AgentToolResult) -> JsString {
    let parts = result
        .content
        .iter()
        .filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>();
    JsString::join(&parts, "\n")
}

#[test]
fn writes_file_contents_and_creates_parent_directories() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = WriteTool::new(temp.path().to_str().expect("utf-8 test path"));
    let file = temp.path().join("nested/dir/write-test.txt");
    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "content": "Test content"}),
    )
    .expect("write result");
    assert_eq!(
        text(&result),
        format!(
            "Successfully wrote 12 bytes to {}",
            file.to_str().expect("utf-8 test path")
        )
    );
    assert_eq!(std::fs::read_to_string(&file).expect("written file"), "Test content");
}

#[test]
fn write_reports_utf8_byte_length() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = WriteTool::new(temp.path().to_str().expect("utf-8 test path"));
    let file = temp.path().join("emoji.txt");
    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "content": "a😀b"}),
    )
    .expect("write result");

    assert_eq!(std::fs::read(&file).expect("written bytes").len(), 6);
    assert!(
        text(&result).contains("Successfully wrote 6 bytes"),
        "{:?}",
        text(&result)
    );
}

#[test]
fn edit_replaces_text_and_reports_diff_and_patch() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("edit-test.txt");
    std::fs::write(&file, "Hello, world!").expect("fixture");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [{"oldText": "world", "newText": "universe"}]}),
    )
    .expect("edit result");
    assert_eq!(
        text(&result),
        format!(
            "Successfully replaced 1 block(s) in {}.",
            file.to_str().expect("utf-8 test path")
        )
    );
    assert_eq!(std::fs::read_to_string(&file).expect("edited file"), "Hello, universe!");
    let details = result.details.expect("details");
    assert!(
        details["diff"]
            .as_string()
            .expect("diff")
            .contains("+1 Hello, universe!"),
        "{:?}",
        details["diff"]
    );
    assert!(details["patch"].as_string().expect("patch").contains("@@"));
    assert_eq!(details["firstChangedLine"], json!(1));
}

#[test]
fn edit_fails_when_text_is_missing_or_ambiguous() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("edit-test.txt");
    std::fs::write(&file, "same\nsame").expect("fixture");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    let error = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [{"oldText": "missing", "newText": "x"}]}),
    )
    .expect_err("missing text");
    assert!(error.contains("Could not find the exact text"), "{error:?}");
    let error = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [{"oldText": "same", "newText": "x"}]}),
    )
    .expect_err("ambiguous text");
    assert!(error.contains("Found 2 occurrences"), "{error:?}");
    assert_eq!(std::fs::read_to_string(&file).expect("unchanged file"), "same\nsame");
}

#[test]
fn edit_reports_enoent_for_missing_files() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    let file = temp.path().join("missing.txt");
    let error = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [{"oldText": "a", "newText": "b"}]}),
    )
    .expect_err("missing file");
    assert_eq!(
        error,
        format!(
            "Could not edit file: {}. Error code: ENOENT.",
            file.to_str().expect("utf-8 test path")
        )
    );
}

#[test]
fn edit_rejects_empty_and_overlapping_edits() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("edit-test.txt");
    std::fs::write(&file, "abcdef").expect("fixture");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    let error = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": []}),
    )
    .expect_err("empty edits");
    assert_eq!(
        error,
        "Edit tool input is invalid. edits must contain at least one replacement."
    );
    let error = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [
            {"oldText": "abcd", "newText": "x"},
            {"oldText": "cdef", "newText": "y"}
        ]}),
    )
    .expect_err("overlapping edits");
    assert!(error.contains("overlap"), "{error:?}");
    assert_eq!(std::fs::read_to_string(&file).expect("unchanged file"), "abcdef");
}

#[test]
fn edit_applies_disjoint_edits_against_the_original_content() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("edit-test.txt");
    std::fs::write(&file, "alpha\nbeta\ngamma\ndelta").expect("fixture");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [
            {"oldText": "alpha", "newText": "one"},
            {"oldText": "gamma", "newText": "three"}
        ]}),
    )
    .expect("multi edit");
    assert_eq!(
        std::fs::read_to_string(&file).expect("edited file"),
        "one\nbeta\nthree\ndelta"
    );
}

#[test]
fn edit_preserves_crlf_and_bom() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("edit-test.txt");
    std::fs::write(&file, "\u{feff}first\r\nsecond\r\n").expect("fixture");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [{"oldText": "first\nsecond", "newText": "one\ntwo"}]}),
    )
    .expect("crlf edit");
    assert_eq!(
        std::fs::read_to_string(&file).expect("edited file"),
        "\u{feff}one\r\ntwo\r\n"
    );
    let details = result.details.expect("edit details");
    let patch = details["patch"].as_string().expect("patch");
    assert!(patch.contains("\u{feff}first\r\n"), "{patch:?}");
    assert!(patch.contains("\u{feff}one\r\n"), "{patch:?}");
}

#[test]
fn edit_preserves_untouched_mixed_endings_between_distant_edits() {
    let cases: [(&str, &[u8]); 2] = [("A", &b"A\nX\nX\r\nB\n"[..]), ("A\t", &b"A \nX\nX\r\nB\n"[..])];
    for (old_text, original) in cases {
        let temp = tempfile::tempdir().expect("temp dir");
        let file = temp.path().join("mixed.txt");
        std::fs::write(&file, original).expect("fixture");
        let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
        let result = execute(
            &tool,
            json!({"path": "mixed.txt", "edits": [
                {"oldText": old_text, "newText": "X"},
                {"oldText": "B", "newText": "Z"}
            ]}),
        )
        .expect("mixed-ending edit");

        assert_eq!(std::fs::read(&file).expect("edited bytes"), b"X\nX\nX\r\nZ\n");
        let details = result.details.expect("edit details");
        let patch = details["patch"].as_string().expect("patch");
        assert!(
            patch.contains(" X\r\n"),
            "the untouched CRLF line is in the patch: {patch:?}"
        );
    }
}

#[test]
fn prepare_arguments_accepts_json_strings_and_legacy_fields() {
    let tool = EditTool::new(".");
    let prepared = tool
        .prepare_arguments(json!({
            "path": "file.txt",
            "edits": "[{\"oldText\":\"a\",\"newText\":\"b\"}]"
        }))
        .expect("prepare arguments");
    assert_eq!(
        prepared,
        json!({"path": "file.txt", "edits": [{"oldText": "a", "newText": "b"}]})
    );
    let prepared = tool
        .prepare_arguments(json!({
            "path": "file.txt",
            "edits": [{"oldText": "a", "newText": "b"}],
            "oldText": "c",
            "newText": "d"
        }))
        .expect("prepare arguments");
    assert_eq!(
        prepared,
        json!({"path": "file.txt", "edits": [
            {"oldText": "a", "newText": "b"},
            {"oldText": "c", "newText": "d"}
        ]})
    );
}

#[test]
fn gap_e_prepare_preserves_non_array_edits_strings() {
    let tool = EditTool::new(".");
    for encoded in ["[", "{\"oldText\":\"a\"}", "null", "true", "42", "\"text\"", ""] {
        let input = json!({"path":"file.txt", "edits":encoded, "oldText":"unpaired", "extra":false});
        assert_eq!(tool.prepare_arguments(input.clone()).unwrap(), input, "{encoded:?}");
    }
    for input in [json!(null), json!(42), json!(["edits"]), json!("text")] {
        assert_eq!(tool.prepare_arguments(input.clone()).unwrap(), input);
    }
    assert_eq!(
        tool.prepare_arguments(json!({"edits":"[]"})).unwrap(),
        json!({"edits":[]})
    );
}

#[test]
fn gap_e_prepare_appends_legacy_edits_preserving_utf16_and_key_order() {
    use pi_js_compat::js_json::{parse_lossless, stringify_lossless};
    let tool = EditTool::new(".");
    let cases = [
        (
            r#"{"first":true,"oldText":"\ud800","edits":[{"oldText":"a","newText":"b"}],"path":"f\udfff","newText":"\udfff","extra":{"x":null},"2":2,"1":1}"#,
            r#"{"1":1,"2":2,"first":true,"edits":[{"oldText":"a","newText":"b"},{"oldText":"\ud800","newText":"\udfff"}],"path":"f\udfff","extra":{"x":null}}"#,
        ),
        (
            r#"{"path":"f","oldText":"","marker":false,"newText":"\ud800"}"#,
            r#"{"path":"f","marker":false,"edits":[{"oldText":"","newText":"\ud800"}]}"#,
        ),
        (
            r#"{"edits":"[{\"oldText\":\"a\",\"newText\":\"b\"}]","oldText":"c","newText":"d","after":7}"#,
            r#"{"edits":[{"oldText":"a","newText":"b"},{"oldText":"c","newText":"d"}],"after":7}"#,
        ),
    ];
    for (input, expected) in cases {
        let prepared = tool
            .prepare_arguments(parse_lossless(JsString::from(input)).unwrap())
            .unwrap();
        assert_eq!(stringify_lossless(&prepared), expected);
    }
}

#[test]
fn edit_definition_forwards_prepare_arguments() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("legacy.txt"), "before\n").expect("fixture");
    let definition = create_edit_tool_definition(
        JsString::from(temp.path().to_str().expect("utf-8 test path")),
        EditToolOptions::default(),
    );
    let prepare = definition
        .prepare_arguments
        .as_ref()
        .expect("prepare arguments forwarded");
    let prepared =
        prepare(&json!({"path": "legacy.txt", "oldText": "before", "newText": "after"})).expect("prepare arguments");
    assert_eq!(
        prepared,
        json!({"path": "legacy.txt", "edits": [{"oldText": "before", "newText": "after"}]})
    );
    execute(&EditTool::new(temp.path().to_str().expect("utf-8 test path")), prepared).expect("prepared edit executes");
    assert_eq!(
        std::fs::read_to_string(temp.path().join("legacy.txt")).expect("edited file"),
        "after\n"
    );
}

#[test]
fn edit_reports_eacces_for_read_only_files() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("edit-readonly.txt");
    std::fs::write(&file, "hello\n").expect("fixture");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).expect("chmod");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    let error = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [{"oldText": "hello", "newText": "world"}]}),
    )
    .expect_err("read-only file");
    assert_eq!(
        error,
        format!(
            "Could not edit file: {}. Error code: EACCES.",
            file.to_str().expect("utf-8 test path")
        )
    );
}

struct UnknownAccessError;

impl EditOperations for UnknownAccessError {
    fn read_file<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        Box::pin(async { Ok(b"hello\n".to_vec()) })
    }

    fn write_file<'a>(
        &'a self,
        _absolute_path: &'a JsString,
        _content: &'a JsString,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn access<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async { Err(std::io::Error::other("disk offline")) })
    }
}

#[test]
fn edit_reports_the_original_message_for_unknown_access_errors() {
    let tool = EditTool::with_options(
        ".",
        EditToolOptions {
            operations: Some(Arc::new(UnknownAccessError)),
        },
    );
    let error = execute(
        &tool,
        json!({"path": "broken.txt", "edits": [{"oldText": "hello", "newText": "world"}]}),
    )
    .expect_err("access failure");
    assert_eq!(error, "Could not edit file: broken.txt. Error: disk offline.");
}

#[test]
fn edit_preserves_the_line_ending_after_the_matched_range() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("mixed-range-boundary.txt");
    std::fs::write(&file, b"const text =\r\n  \"value\";\nnext();\n").expect("fixture");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));

    execute(
        &tool,
        json!({
            "path": "mixed-range-boundary.txt",
            "edits": [{"oldText": "const text =\n  \"value\";", "newText": "const text = \"value\";"}]
        }),
    )
    .expect("edit mixed-ending range");

    assert_eq!(
        std::fs::read(&file).expect("edited bytes"),
        b"const text = \"value\";\nnext();\n"
    );
}

#[test]
fn edits_one_line_of_a_large_file_without_quadratic_line_joining() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("large.txt");
    let cwd = temp.path().to_str().expect("utf-8 test path");
    let line = format!("{}\n", "0123456789".repeat(5));
    let unchanged = line.repeat(55_000);
    let original = format!("{unchanged}old\n{unchanged}");
    let expected = format!("{unchanged}new\n{unchanged}");
    std::fs::write(&file, original).expect("fixture");
    let tool = EditTool::new(cwd);

    let started = std::time::Instant::now();
    execute(
        &tool,
        json!({
            "path": "large.txt",
            "edits": [{"oldText": "old\n", "newText": "new\n"}]
        }),
    )
    .expect("edit large file");
    let elapsed = started.elapsed();

    assert_eq!(std::fs::read_to_string(file).expect("edited file"), expected);
    assert!(elapsed < std::time::Duration::from_secs(10), "edit took {elapsed:?}");
}
