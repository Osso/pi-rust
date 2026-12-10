use super::*;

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

/// The diff and patch describe the change from the original file content to the written content.
#[test]
fn edit_diff_and_patch_describe_the_original_to_written_change() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("lines.txt");
    std::fs::write(&file, "alpha\nbeta\ngamma\n").expect("fixture");
    let tool = EditTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "edits": [{"oldText": "beta", "newText": "BETA"}]}),
    )
    .expect("edit result");
    assert_eq!(
        std::fs::read_to_string(&file).expect("edited file"),
        "alpha\nBETA\ngamma\n"
    );
    let details = result.details.expect("details");
    let patch = details["patch"].as_string().expect("patch").to_utf8_lossy();
    assert!(patch.contains("\n alpha\n-beta\n+BETA\n gamma\n"), "{patch}");
    let diff = details["diff"].as_string().expect("diff").to_utf8_lossy();
    assert!(diff.contains("-2 beta") && diff.contains("+2 BETA"), "{diff}");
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
fn edit_validates_every_replacement_before_resolving_the_path() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let tool = EditTool::new(cwd);
    let path = "file:///note%2Fbad.txt";
    let valid = json!({"oldText":"before","newText":"after"});
    for (edits, expected) in [
        (
            json!([]),
            "Edit tool input is invalid. edits must contain at least one replacement.",
        ),
        (
            json!(false),
            "Edit tool input is invalid. edits must contain at least one replacement.",
        ),
        (
            json!([valid.clone(), {"oldText":"keep"}]),
            "edit tool requires string oldText and newText fields",
        ),
        (
            json!([valid.clone(), {"oldText":7,"newText":"keep"}]),
            "edit tool requires string oldText and newText fields",
        ),
    ] {
        assert_eq!(
            execute(&tool, json!({"path":path,"edits":edits})).unwrap_err(),
            expected
        );
    }
    assert_eq!(
        execute(&tool, json!({"path":path,"edits":[valid]})).unwrap_err(),
        "File URL path must not include encoded / characters"
    );
}

#[test]
fn edit_keeps_path_and_content_units_until_the_io_boundary() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let path = JsString::from("note-🐱-") + JsString::from_utf16(vec![0xdfff]) + ".txt";
    let replacement = JsString::from("after-") + JsString::from_utf16(vec![0xd800]) + "-🐱";
    let args = json!({"path":path,"edits":[{"oldText":"before","newText":replacement}]});
    let absolute_path = JsString::from(cwd) + "/" + &path;
    let expected = JsString::from("after-") + JsString::from_utf16(vec![0xd800]) + "-🐱�\r\nkeep\r\n";

    let io = Arc::new(RecordedEditIo::default());
    let tool = EditTool::with_options(
        cwd,
        EditToolOptions {
            operations: Some(io.clone()),
        },
    );
    let result = execute(&tool, args.clone()).unwrap();
    assert_eq!(
        text(&result),
        JsString::from("Successfully replaced 1 block(s) in ") + path + "."
    );
    assert_eq!(
        *io.0.lock().unwrap(),
        [
            EditIo::Access(absolute_path.clone()),
            EditIo::Read(absolute_path.clone()),
            EditIo::Write(absolute_path, expected),
        ]
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);

    let file = temp.path().join("note-🐱-�.txt");
    std::fs::write(&file, b"before\xff\r\nkeep\r\n").unwrap();
    execute(&EditTool::new(cwd), args).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), "after-�-🐱�\r\nkeep\r\n".as_bytes());
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn edit_queue_holds_abort_and_failure_until_each_io_phase_settles() {
    let temp = tempfile::tempdir().unwrap();
    let file = JsString::from(temp.path().join("note.txt").to_str().unwrap());
    let other = JsString::from(temp.path().join("other.txt").to_str().unwrap());
    let cwd = temp.path().to_str().unwrap();
    for (phase, expected) in [
        (EditPhase::Access, "Operation aborted"),
        (EditPhase::Read, "read failed"),
        (EditPhase::Write, "write failed"),
    ] {
        let io = Arc::new(BlockedEditFailure {
            phase,
            entered: tokio::sync::Notify::new(),
            finish: tokio::sync::Notify::new(),
            abort: AbortController::new(),
        });
        let tool = EditTool::with_options(
            cwd,
            EditToolOptions {
                operations: Some(io.clone()),
            },
        );
        let active = tokio::spawn(tool.execute(
            "active".into(),
            json!({"path":"note.txt","edits":[{"oldText":"before","newText":"after"}]}),
            Some(io.abort.signal()),
            Arc::new(|_| Ok(())),
            None,
        ));
        tokio::time::timeout(Duration::from_secs(5), io.entered.notified())
            .await
            .unwrap();
        let waiting = with_file_mutation_queue(&file, async || "next edit");
        tokio::pin!(waiting);
        // The independent registration can finish only after the earlier waiter resolves its key.
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                biased;
                result = &mut waiting => panic!("{phase:?}: waiter ran before failure settled: {result:?}"),
                result = with_file_mutation_queue(&other, async || "other edit") => assert_eq!(result.unwrap(), "other edit"),
            }
        }).await.unwrap();
        let status = poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx))).await;
        assert!(status.is_pending(), "{phase:?}: {status:?}");
        io.finish.notify_one();
        assert_eq!(active.await.unwrap().unwrap_err().message, expected, "{phase:?}");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), waiting)
                .await
                .unwrap()
                .unwrap(),
            "next edit"
        );
    }
}

#[test]
fn edit_default_filesystem_preserves_decoding_and_applies_exact_bytes() {
    let cases: [(&[u8], JsString, JsString, &[u8]); 7] = [
        (b"before\nkeep\n", "before".into(), "after".into(), b"after\nkeep\n"),
        (
            b"\xef\xbb\xbfbefore\r\nkeep\r\n",
            "before".into(),
            "after\nmore".into(),
            b"\xef\xbb\xbfafter\r\nmore\r\nkeep\r\n",
        ),
        (b"before\rkeep\r", "before".into(), "after".into(), b"after\rkeep\r"),
        (
            b"before\xff\xed\xa0\x80",
            "before����".into(),
            "after����".into(),
            "after����".as_bytes(),
        ),
        (
            "🐱".as_bytes(),
            JsString::from_utf16(vec![0xdc31]),
            "x".into(),
            "�x".as_bytes(),
        ),
        (
            b"before",
            "before".into(),
            JsString::from_utf16(vec![0xd800]),
            "�".as_bytes(),
        ),
        (b"before", "before".into(), "after\0body".into(), b"after\0body"),
    ];
    for (index, (before, old, new, after)) in cases.into_iter().enumerate() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file.txt");
        std::fs::write(&file, before).unwrap();
        let result = execute(
            &EditTool::new(temp.path().to_str().unwrap()),
            json!({
                "path":"file.txt","edits":[{"oldText":old,"newText":new}]
            }),
        )
        .unwrap_or_else(|error| panic!("case {index}: {error:?}"));
        assert_eq!(text(&result), "Successfully replaced 1 block(s) in file.txt.");
        assert_eq!(result.details.unwrap()["firstChangedLine"], json!(1));
        assert_eq!(std::fs::read(&file).unwrap(), after, "case {index}");
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1, "case {index}");
    }
}

#[test]
fn edit_default_filesystem_keeps_bytes_on_unmatchable_or_identical_replacements() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("file.txt");
    let tool = EditTool::new(temp.path().to_str().unwrap());
    for (before, old, new, expected) in [
        (
            "before",
            "missing",
            "after",
            "Could not find the exact text in file.txt. The old text must match exactly including all whitespace and newlines.",
        ),
        (
            "before\nbefore",
            "before",
            "after",
            "Found 2 occurrences of the text in file.txt. The text must be unique. Please provide more context to make it unique.\n\nDuplicate match context:\n1) line 1\n> 1: before\n  2: before\n\n2) line 2\n  1: before\n> 2: before",
        ),
        (
            "before",
            "before",
            "before",
            "No changes made to file.txt. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected.",
        ),
    ] {
        std::fs::write(&file, before).unwrap();
        assert_eq!(
            execute(
                &tool,
                json!({"path":"file.txt","edits":[{"oldText":old,"newText":new}]})
            )
            .unwrap_err(),
            expected
        );
        assert_eq!(std::fs::read(&file).unwrap(), before.as_bytes());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn edit_default_filesystem_rejects_bad_paths_without_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    std::fs::create_dir(temp.path().join("folder")).unwrap();
    std::fs::write(temp.path().join("leaf"), "before").unwrap();
    std::os::unix::fs::symlink("loop.txt", temp.path().join("loop.txt")).unwrap();
    let tool = EditTool::new(cwd);
    for (path, expected) in [
        (
            "missing.txt",
            "Could not edit file: missing.txt. Error code: ENOENT.".to_owned(),
        ),
        (
            "folder",
            format!("EISDIR: illegal operation on a directory, read '{cwd}/folder'"),
        ),
        (
            "leaf/child.txt",
            "Could not edit file: leaf/child.txt. Error code: ENOTDIR.".to_owned(),
        ),
        (
            "loop.txt",
            format!("ELOOP: too many symbolic links encountered, realpath '{cwd}/loop.txt'"),
        ),
        (
            "null\0file.txt",
            format!(
                "The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received '{cwd}/null\\x00file.txt'"
            ),
        ),
        ("", format!("EISDIR: illegal operation on a directory, read '{cwd}'")),
    ] {
        assert_eq!(
            execute(
                &tool,
                json!({"path":path,"edits":[{"oldText":"before","newText":"after"}]})
            )
            .unwrap_err(),
            expected,
            "{path:?}"
        );
    }
    assert_eq!(
        execute(&tool, json!({"path":"null\0file.txt","edits":[]})).unwrap_err(),
        "Edit tool input is invalid. edits must contain at least one replacement."
    );
    assert_eq!(std::fs::read(temp.path().join("leaf")).unwrap(), b"before");
    assert_eq!(
        std::fs::read_link(temp.path().join("loop.txt")).unwrap(),
        std::path::Path::new("loop.txt")
    );
    assert_eq!(std::fs::read_dir(temp.path().join("folder")).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 3);
}
