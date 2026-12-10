use super::*;

#[cfg(unix)]
#[test]
fn edit_default_filesystem_keeps_modes_and_writes_through_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("target.txt");
    let alias = temp.path().join("alias.txt");
    std::fs::write(&file, b"before").unwrap();
    symlink("target.txt", &alias).unwrap();
    let tool = EditTool::new(temp.path().to_str().unwrap());
    let args = json!({"path":"alias.txt","edits":[{"oldText":"before","newText":"after"}]});
    for mode in [0o444, 0] {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            execute(&tool, args.clone()).unwrap_err(),
            "Could not edit file: alias.txt. Error code: EACCES."
        );
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, mode);
    }
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"before");
    execute(&tool, args).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"after");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(std::fs::read_link(&alias).unwrap(), std::path::Path::new("target.txt"));
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 2);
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

/// QA round 91: read, edit, write and grep on a named pipe with no peer blocked in `open` and
/// stalled the turn. Each now fails at once and names the pipe; the pipe is left in place.
#[test]
fn file_tools_refuse_a_named_pipe_instead_of_blocking() {
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    let fifo = temp.path().join("pipe");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR).expect("mkfifo");
    let path = fifo.to_str().expect("utf-8 test path").to_owned();

    let cases: Vec<(&str, Box<dyn AgentTool>, JsValue)> = vec![
        ("read", Box::new(ReadTool::new(&cwd)), json!({"path": path})),
        (
            "read page",
            Box::new(ReadTool::new(&cwd)),
            json!({"path": path, "offset": 2, "limit": 1}),
        ),
        (
            "edit",
            Box::new(EditTool::new(&cwd)),
            json!({"path": path, "edits": [{"oldText": "a", "newText": "b"}]}),
        ),
        (
            "write",
            Box::new(WriteTool::new(&cwd)),
            json!({"path": path, "content": "x"}),
        ),
        (
            "grep",
            Box::new(GrepTool::new(&cwd)),
            json!({"path": path, "pattern": "x"}),
        ),
    ];
    for (name, tool, params) in cases {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(execute(tool.as_ref(), params));
        });
        let outcome = receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("{name} blocked on the named pipe"));
        let message = outcome.expect_err(name).to_utf8_lossy();
        assert!(
            message.contains(&format!("{path} is a named pipe (FIFO)")),
            "{name}: {message}"
        );
    }
    assert!(
        std::fs::symlink_metadata(&fifo)
            .expect("pipe kept")
            .file_type()
            .is_fifo()
    );
}

#[test]
fn grep_reports_a_symlink_loop_search_path_with_its_cause() {
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    let looped = temp.path().join("loop");
    std::os::unix::fs::symlink("loop", &looped).expect("symlink");
    let path = looped.to_str().expect("utf-8 test path").to_owned();

    let error = execute(&GrepTool::new(&cwd), json!({"path": path, "pattern": "x"}))
        .expect_err("symlink loop")
        .to_utf8_lossy();

    assert!(error.starts_with("ELOOP: "), "{error}");
    assert!(error.ends_with(&format!("stat '{path}'")), "{error}");
    let missing = temp
        .path()
        .join("missing")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let error = execute(&GrepTool::new(&cwd), json!({"path": missing, "pattern": "x"})).expect_err("missing");
    assert_eq!(error.to_utf8_lossy(), format!("Path not found: {missing}"));
}
