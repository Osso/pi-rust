use super::*;

#[test]
fn reads_files_that_fit_within_limits() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("test.txt");
    let content = "Hello, world!\nLine 2\nLine 3";
    std::fs::write(&file, content).expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect("read result");
    assert_eq!(text(&result), content);
    assert!(!text(&result).contains("Use offset="));
    assert!(result.details.is_none());
}

#[test]
fn missing_files_report_enoent() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("nonexistent.txt");
    let error = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect_err("missing file");
    assert!(error.contains("ENOENT"), "{error:?}");
    assert!(error.contains("access"), "{error:?}");
}

#[test]
fn truncates_files_exceeding_the_line_limit() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("large.txt");
    let lines = vec!["x"; 2500];
    std::fs::write(&file, lines.join("\n")).expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect("read result");
    let output = text(&result);
    assert_eq!(output.split('\n').filter(|line| *line == "x").count(), 2000);
    assert!(
        output.contains("[Showing lines 1-2000 of 2500. Use offset=2001 to continue.]"),
        "{output:?}"
    );
    let truncation = &result.details.expect("details")["truncation"];
    assert_eq!(truncation["truncated"], json!(true));
    assert_eq!(truncation["truncatedBy"], json!("lines"));
    assert_eq!(truncation["totalLines"], json!(2500));
    assert_eq!(truncation["outputLines"], json!(2000));
}

#[test]
fn truncates_when_the_byte_limit_is_exceeded() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("large-bytes.txt");
    let lines = (0..500)
        .map(|index| format!("Line {}: {}", index + 1, "x".repeat(200)))
        .collect::<Vec<_>>();
    std::fs::write(&file, lines.join("\n")).expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect("read result");
    let output = text(&result);
    assert!(output.contains("Line 1:"), "{output:?}");
    assert!(
        output.contains("[Showing lines 1-") && output.contains(" limit). Use offset="),
        "{output:?}"
    );
}

#[test]
fn counts_the_final_line_when_head_read_reaches_eof() {
    let temp = tempfile::tempdir().expect("temp dir");
    let payload = format!("a\n{}", "x".repeat(10_239));
    std::fs::write(temp.path().join("exact-eof.txt"), payload).expect("fixture");
    let tool = ReadTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(&tool, json!({"path": "exact-eof.txt"})).expect("read result");

    assert_eq!(
        text(&result),
        "a\n\n[Showing lines 1-1 of file (10.0KB limit). Use offset=2 to continue.]"
    );
    let truncation = &result.details.expect("details")["truncation"];
    assert_eq!(truncation["truncated"], json!(true));
    assert_eq!(truncation["truncatedBy"], json!("bytes"));
    assert_eq!(truncation["totalLines"], json!(2));
    assert_eq!(truncation["totalBytes"], json!(10_241));
    assert_eq!(truncation["outputLines"], json!(1));
    assert_eq!(truncation["outputBytes"], json!(1));
}

#[test]
fn caps_oversized_user_limits_before_returning_content() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("huge-user-limit.txt");
    let lines = (0..5000)
        .map(|index| format!("Line {}: {}", index + 1, "x".repeat(40)))
        .collect::<Vec<_>>();
    std::fs::write(&file, lines.join("\n")).expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path"), "limit": 5000}),
    )
    .expect("read result");
    let output = text(&result);
    assert!(output.contains("Line 1:"), "{output:?}");
    assert!(!output.contains("Line 5000:"), "{output:?}");
    assert!(output.contains("Use offset="), "{output:?}");
    assert_eq!(result.details.expect("details")["truncation"]["truncated"], json!(true));
}

#[test]
fn blank_lines_at_read_page_boundaries_are_not_skipped() {
    let temp = tempfile::tempdir().expect("temp dir");
    let cases = [
        ("xxxx\n".repeat(2000), format!("\n{}\n", "y".repeat(500)), None, "file"),
        (
            format!("{}{}", "é".repeat(4120), "\n".repeat(2000)),
            "\n".to_owned(),
            None,
            "file",
        ),
        ("x\n".repeat(2000), "\nlast".to_owned(), Some(2001), "2002"),
    ];

    for (index, (prefix, rest, limit, total)) in cases.into_iter().enumerate() {
        let file = temp.path().join(format!("blank-page-{index}.txt"));
        std::fs::write(&file, format!("{prefix}{rest}")).expect("fixture");
        let mut params = json!({"path": file.to_str().expect("utf-8 test path")});
        if let Some(limit) = limit {
            params["limit"] = json!(limit);
        }
        let tool = ReadTool::new(temp.path().to_str().expect("utf-8 test path"));
        let page = execute(&tool, params).expect("first page");
        let displayed_prefix = prefix.strip_suffix('\n').expect("fixture ends with newline");
        assert_eq!(
            text(&page),
            format!("{displayed_prefix}\n\n[Showing lines 1-2000 of {total}. Use offset=2001 to continue.]"),
            "first page case {index}"
        );
        assert_eq!(page.details.as_ref().unwrap()["truncation"]["outputLines"], json!(2000));

        let next_page = execute(&tool, json!({"path": file.to_str().unwrap(), "offset": 2001})).expect("next page");
        assert_eq!(text(&next_page), rest, "next page case {index}");
    }
}

#[test]
fn oversized_first_line_reports_the_actual_file_size() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("oversized-first-line.txt");
    let bytes = format!("{}é\nnext\n", "a".repeat(DEFAULT_MAX_BYTES)).into_bytes();
    std::fs::write(&file, &bytes).expect("fixture");

    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect("read result");
    let truncation = &result.details.as_ref().expect("details")["truncation"];
    assert_eq!(truncation["firstLineExceedsLimit"], json!(true));
    assert_eq!(truncation["totalBytes"], json!(bytes.len()));
    assert_eq!(truncation["outputBytes"], json!(0));
}

#[test]
fn oversized_line_fallback_uses_the_resolved_shell_quoted_path() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("long line's file.txt");
    std::fs::write(&file, "x".repeat(DEFAULT_MAX_BYTES + 20)).expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": "long line's file.txt"}),
    )
    .expect("read result");
    let output = text(&result);
    assert!(
        output.contains(temp.path().to_str().expect("utf-8 test path")),
        "{output:?}"
    );
    assert!(output.contains("long line'\\''s file.txt'"), "{output:?}");
    assert!(output.contains("Use bash: sed -n '1p'"), "{output:?}");
}

#[test]
fn read_schema_uses_integer_offsets_and_positive_limits() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = ReadTool::new(temp.path().to_str().expect("utf-8 test path"));
    let properties = &tool.parameters()["properties"];
    assert_eq!(properties["offset"]["type"].as_str(), Some("integer"));
    assert_eq!(properties["limit"]["type"].as_str(), Some("integer"));
    assert_eq!(properties["limit"]["minimum"].as_u64(), Some(1));
}

#[test]
fn streams_oversized_pages_with_split_utf8_without_full_reads() {
    let temp = tempfile::tempdir().expect("temp dir");
    let lines = (0..1500)
        .map(|index| format!("Line {} é🙂", index + 1))
        .collect::<Vec<_>>();
    let operations = Arc::new(StreamOperations {
        bytes: lines.join("\n").into_bytes(),
        full_reads: AtomicUsize::new(0),
        stream_reads: AtomicUsize::new(0),
        close_count: Arc::new(AtomicUsize::new(0)),
    });
    let tool = ReadTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        ReadToolOptions {
            auto_resize_images: None,
            operations: Some(operations.clone()),
        },
    );

    let result = execute(&tool, json!({"path": "large.txt", "offset": 1200, "limit": 2})).expect("stream page");

    assert_eq!(
        text(&result),
        format!(
            "{}\n{}\n\n[299 more lines in file. Use offset=1202 to continue.]",
            lines[1199], lines[1200]
        )
    );
    assert_eq!(operations.stream_reads.load(Ordering::SeqCst), 1);
    assert_eq!(operations.full_reads.load(Ordering::SeqCst), 0);
    assert_eq!(operations.close_count.load(Ordering::SeqCst), 1);
}

#[test]
fn local_reads_use_streaming_for_oversized_offset_pages() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("large-local.txt");
    let lines = (0..1500)
        .map(|index| format!("Line {} é🙂", index + 1))
        .collect::<Vec<_>>();
    std::fs::write(&file, lines.join("\n")).expect("fixture");
    let tool = ReadTool::new(temp.path().to_str().expect("utf-8 test path"));

    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "offset": 1200, "limit": 2}),
    )
    .expect("read streamed local page");

    assert_eq!(
        text(&result),
        format!(
            "{}\n{}\n\n[299 more lines in file. Use offset=1202 to continue.]",
            lines[1199], lines[1200]
        )
    );
}

#[test]
fn streams_later_pages_of_sparse_multi_gigabyte_files() {
    const FILE_SIZE: u64 = 2 * 1024 * 1024 * 1024;
    const PREFIX: &[u8] = b"alpha\nbeta\ngamma\n";
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("sparse.txt");
    std::fs::write(&file, PREFIX).expect("prefix");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .expect("open sparse file")
        .set_len(FILE_SIZE)
        .expect("extend sparse file");

    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path"), "offset": 4}),
    )
    .expect("read sparse page");
    let output = text(&result).to_utf8_lossy();
    let truncation = &result.details.as_ref().expect("details")["truncation"];

    assert!(output.starts_with("[Line 4 is "), "{output:?}");
    assert!(output.contains("exceeds"), "{output:?}");
    assert_eq!(truncation["truncated"], json!(true));
    assert_eq!(truncation["truncatedBy"], json!("bytes"));
    assert_eq!(truncation["firstLineExceedsLimit"], json!(true));
    assert_eq!(truncation["totalBytes"], json!(FILE_SIZE as f64 - PREFIX.len() as f64));
    assert_eq!(truncation["outputBytes"], json!(0));
}

#[test]
fn caps_streamed_reads_at_the_default_line_limit() {
    let temp = tempfile::tempdir().expect("temp dir");
    let lines = vec!["xxxx"; 2500];
    let operations = Arc::new(StreamOperations {
        bytes: lines.join("\n").into_bytes(),
        full_reads: AtomicUsize::new(0),
        stream_reads: AtomicUsize::new(0),
        close_count: Arc::new(AtomicUsize::new(0)),
    });
    let tool = ReadTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        ReadToolOptions {
            auto_resize_images: None,
            operations: Some(operations.clone()),
        },
    );

    let result = execute(&tool, json!({"path": "large.txt"})).expect("stream bounded output");

    let output = text(&result).to_utf8_lossy();
    assert_eq!(output.lines().filter(|line| *line == "xxxx").count(), 2000);
    assert!(output.contains("[Showing lines 1-2000 of 2500. Use offset=2001 to continue.]"));
    assert_eq!(
        result.details.as_ref().expect("truncation details")["truncation"]["totalLines"],
        json!(2500)
    );
    assert_eq!(operations.stream_reads.load(Ordering::SeqCst), 1);
    assert_eq!(operations.full_reads.load(Ordering::SeqCst), 0);
    assert_eq!(operations.close_count.load(Ordering::SeqCst), 1);
}

#[test]
fn avoids_full_reads_for_oversized_files() {
    let temp = tempfile::tempdir().expect("temp dir");
    let operations = Arc::new(RangeOperations {
        full_reads: AtomicUsize::new(0),
        range_reads: AtomicUsize::new(0),
    });
    let tool = ReadTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        ReadToolOptions {
            auto_resize_images: None,
            operations: Some(operations.clone()),
        },
    );
    let result = execute(&tool, json!({"path": "large.txt"})).expect("read result");
    let output = text(&result);
    assert_eq!(operations.full_reads.load(Ordering::SeqCst), 0);
    assert_eq!(operations.range_reads.load(Ordering::SeqCst), 1);
    assert!(output.contains("Line 1"), "{output:?}");
    assert!(output.contains("Use offset="), "{output:?}");
}

#[test]
fn offset_and_limit_select_lines_and_report_remaining() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("offset-test.txt");
    let lines = (0..100).map(|index| format!("Line {}", index + 1)).collect::<Vec<_>>();
    std::fs::write(&file, lines.join("\n")).expect("fixture");
    let tool = ReadTool::new(temp.path().to_str().expect("utf-8 test path"));

    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "offset": 51}),
    )
    .expect("offset read");
    let output = text(&result);
    assert!(!output.contains("Line 50"), "{output:?}");
    assert!(output.contains("Line 51"), "{output:?}");
    assert!(output.contains("Line 100"), "{output:?}");
    assert!(!output.contains("Use offset="), "{output:?}");

    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "limit": 10}),
    )
    .expect("limit read");
    let output = text(&result);
    assert!(output.contains("Line 1"), "{output:?}");
    assert!(output.contains("Line 10"), "{output:?}");
    assert!(!output.contains("Line 11"), "{output:?}");
    assert!(
        output.contains("[90 more lines in file. Use offset=11 to continue.]"),
        "{output:?}"
    );

    let result = execute(
        &tool,
        json!({"path": file.to_str().expect("utf-8 test path"), "offset": 41, "limit": 20}),
    )
    .expect("offset+limit read");
    let output = text(&result);
    assert!(!output.contains("Line 40"), "{output:?}");
    assert!(output.contains("Line 41"), "{output:?}");
    assert!(output.contains("Line 60"), "{output:?}");
    assert!(!output.contains("Line 61"), "{output:?}");
    assert!(
        output.contains("[40 more lines in file. Use offset=61 to continue.]"),
        "{output:?}"
    );
}

#[test]
fn offset_beyond_end_reports_the_total_line_count() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("short.txt");
    std::fs::write(&file, "Line 1\nLine 2\nLine 3").expect("fixture");
    let error = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path"), "offset": 100}),
    )
    .expect_err("offset beyond end");
    assert_eq!(error, "Offset 100 is beyond end of file (3 lines total)");
}

#[test]
fn detects_images_from_file_magic() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("image.txt");
    let png = base64_png();
    std::fs::write(&file, &png).expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect("read result");
    assert!(
        text(&result).contains("Read image file [image/png]"),
        "{:?}",
        text(&result)
    );
    let image = result
        .content
        .iter()
        .find_map(|entry| match entry {
            TextOrImageContent::Image(image) => Some(image),
            TextOrImageContent::Text(_) => None,
        })
        .expect("image block");
    assert_eq!(image.mime_type, "image/png");
    assert!(!image.data.is_empty());
}

#[test]
fn converts_bmp_files_to_png_attachments() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("image.bmp");
    std::fs::write(&file, tiny_bmp()).expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect("read result");
    let output = text(&result);
    assert!(output.contains("Read image file [image/png]"), "{output:?}");
    assert!(
        output.contains("[Image converted from image/bmp to image/png.]"),
        "{output:?}"
    );
    let image = result
        .content
        .iter()
        .find_map(|entry| match entry {
            TextOrImageContent::Image(image) => Some(image),
            TextOrImageContent::Text(_) => None,
        })
        .expect("image block");
    assert_eq!(image.mime_type, "image/png");
}

#[test]
fn treats_image_extension_with_non_image_content_as_text() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("not-an-image.png");
    std::fs::write(&file, "definitely not a png").expect("fixture");
    let result = execute(
        &ReadTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"path": file.to_str().expect("utf-8 test path")}),
    )
    .expect("read result");
    assert!(text(&result).contains("definitely not a png"));
    assert!(
        !result
            .content
            .iter()
            .any(|entry| matches!(entry, TextOrImageContent::Image(_)))
    );
}

#[test]
fn aborted_reads_return_the_source_error() {
    let temp = tempfile::tempdir().expect("temp dir");
    let controller_token = pi_js_compat::abort::AbortController::new();
    let token = controller_token.signal();
    controller_token.abort(None);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let error = runtime
        .block_on(ReadTool::new(temp.path().to_str().expect("utf-8 test path")).execute(
            "call".to_owned(),
            json!({"path": "file.txt"}),
            Some(token),
            Arc::new(|_result| Ok(())),
            None,
        ))
        .expect_err("aborted");
    assert_eq!(error.message, "Operation aborted");
}

#[test]
fn preaborted_read_rejects_before_polling_the_producer() {
    use futures_util::FutureExt;

    let controller = AbortController::new();
    controller.abort(Some(AbortReason::Value(json!("user canceled"))));
    let tool = ReadTool::new("/repo");
    // Invalid input distinguishes polling the producer from rejecting before it can start.
    // No Tokio runtime is active, so starting a detached producer would also fail this test.
    let error = tool
        .execute(
            "call".into(),
            json!({}),
            Some(controller.signal()),
            Arc::new(|_| Ok(())),
            None,
        )
        .now_or_never()
        .expect("an already-aborted read resolves immediately")
        .expect_err("abort takes precedence over validation");
    assert_eq!(error.message, "Operation aborted");
}

#[tokio::test]
async fn read_abort_settles_before_gated_stat_then_reads_file() {
    let controller = AbortController::new();
    let operations = Arc::new(StatGatedRead {
        abort_during_stat: Some(controller.clone()),
        ..Default::default()
    });
    let observer = start_stat_gated_read(operations.clone(), &controller);

    let error = tokio::time::timeout(ABORT_TEST_TIMEOUT, observer)
        .await
        .expect("abort during stat settles without releasing stat")
        .expect_err("read is aborted");
    assert_eq!(error.message, "Operation aborted");

    operations.release_stat.notify_one();
    tokio::time::timeout(ABORT_TEST_TIMEOUT, operations.file_read.notified())
        .await
        .expect("the producer reads the file after the observer settles");
}

#[tokio::test]
async fn read_producer_continues_after_dropping_its_pending_observer() {
    let controller = AbortController::new();
    let operations = Arc::new(StatGatedRead::default());
    let mut observer = start_stat_gated_read(operations.clone(), &controller);
    tokio::select! {
        entered = tokio::time::timeout(ABORT_TEST_TIMEOUT, operations.stat_entered.notified()) => {
            entered.expect("read producer enters stat");
        }
        result = &mut observer => panic!("read settled before stat was released: {result:?}"),
    }
    drop(observer);

    operations.release_stat.notify_one();
    tokio::time::timeout(ABORT_TEST_TIMEOUT, operations.file_read.notified())
        .await
        .expect("the producer reads the file after its observer is dropped");
}

#[tokio::test]
async fn config_root_reads_use_canonical_paths_and_reject_escapes_before_access() {
    use std::os::unix::fs::symlink;
    let cwd = tempfile::tempdir().unwrap();
    let root = cwd.path().join("allowed");
    let sibling = cwd.path().join("allowed-sibling");
    let alias = cwd.path().join("alias");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&sibling).unwrap();
    std::fs::write(root.join("inside.txt"), "inside").unwrap();
    std::fs::write(sibling.join("outside.txt"), "outside").unwrap();
    symlink(&root, &alias).unwrap();
    symlink(sibling.join("outside.txt"), root.join("escape.txt")).unwrap();
    symlink(root.join("inside.txt"), root.join("inside-link.txt")).unwrap();
    let cwd = cwd.path().to_str().unwrap();
    let root = root.to_str().unwrap();
    let alias = alias.to_str().unwrap();
    for (root, path, expected) in [
        (root, "allowed/inside.txt", "inside"),
        (root, "allowed/inside-link.txt", "inside"),
        (alias, "alias/inside.txt", "inside"),
        ("", "allowed-sibling/outside.txt", "outside"),
    ] {
        assert_eq!(
            config_root_read(cwd, root, &path.into()).await.unwrap(),
            expected,
            "{path}"
        );
    }
    for path in [
        "allowed/escape.txt",
        "allowed-sibling/outside.txt",
        "allowed/../allowed-sibling/outside.txt",
    ] {
        assert_eq!(
            config_root_read(cwd, root, &path.into()).await.unwrap_err(),
            format!("Read access denied: {path} resolves outside allowed roots")
        );
    }
    assert_eq!(
        config_root_read(cwd, root, &"allowed/missing.txt".into())
            .await
            .unwrap_err(),
        format!("ENOENT: no such file or directory, realpath '{root}/missing.txt'")
    );
    let missing_root = format!("{cwd}/missing-root");
    assert_eq!(
        config_root_read(cwd, &missing_root, &"allowed/inside.txt".into())
            .await
            .unwrap_err(),
        format!("ENOENT: no such file or directory, realpath '{missing_root}'")
    );
    let invalid = JsString::from("allowed/") + JsString::from_utf16(vec![0xd800, 0, 0xdfff]);
    assert_eq!(
        config_root_read(cwd, root, &invalid).await.unwrap_err(),
        format!(
            r"The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received '{root}/\ud800\x00\udfff'"
        )
    );
}
