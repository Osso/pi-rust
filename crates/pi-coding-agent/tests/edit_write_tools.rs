use std::future::{Future, poll_fn};
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::edit::{EditOperations, EditTool, EditToolOptions, create_edit_tool_definition};
use pi_coding_agent::core::tools::file_mutation_queue::with_file_mutation_queue;
use pi_coding_agent::core::tools::grep::GrepTool;
use pi_coding_agent::core::tools::read::ReadTool;
use pi_coding_agent::core::tools::write::WriteTool;
use pi_js_compat::abort::AbortController;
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

#[derive(Debug, PartialEq, Eq)]
enum EditIo {
    Access(JsString),
    Read(JsString),
    Write(JsString, JsString),
}

#[derive(Default)]
struct RecordedEditIo(Mutex<Vec<EditIo>>);

impl EditOperations for RecordedEditIo {
    fn access<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async {
            self.0.lock().unwrap().push(EditIo::Access(path.clone()));
            Ok(())
        })
    }

    fn read_file<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async {
            self.0.lock().unwrap().push(EditIo::Read(path.clone()));
            Ok(b"before\xff\r\nkeep\r\n".to_vec())
        })
    }

    fn write_file<'a>(&'a self, path: &'a JsString, content: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async {
            self.0
                .lock()
                .unwrap()
                .push(EditIo::Write(path.clone(), content.clone()));
            Ok(())
        })
    }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditPhase {
    Access,
    Read,
    Write,
}

struct BlockedEditFailure {
    phase: EditPhase,
    entered: tokio::sync::Notify,
    finish: tokio::sync::Notify,
    abort: AbortController,
}

impl BlockedEditFailure {
    async fn fail_at<T>(&self, phase: EditPhase, ok: T) -> io::Result<T> {
        if phase != self.phase {
            return Ok(ok);
        }
        self.entered.notify_one();
        self.finish.notified().await;
        self.abort.abort(None);
        Err(io::Error::other(match phase {
            EditPhase::Access => "access failed",
            EditPhase::Read => "read failed",
            EditPhase::Write => "write failed",
        }))
    }
}

impl EditOperations for BlockedEditFailure {
    fn access<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(self.fail_at(EditPhase::Access, ()))
    }

    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(self.fail_at(EditPhase::Read, b"before".to_vec()))
    }

    fn write_file<'a>(&'a self, _: &'a JsString, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(self.fail_at(EditPhase::Write, ()))
    }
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
