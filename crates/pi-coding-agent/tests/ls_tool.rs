use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::extensions::types::{ToolRenderContext, ToolRenderResultOptions, ToolRenderState};
use pi_coding_agent::core::tools::ls::{
    LocalLsOperations, LsOperations, LsTool, LsToolOptions, render_call, render_result,
};
use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme, load_theme_from_path, set_theme_instance};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_tui::tui::ComponentRef;

fn execute(tool: &LsTool, params: JsValue) -> Result<AgentToolResult, JsString> {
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
fn lists_dotfiles_and_directories_sorted_case_insensitively() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("a.txt"), "a").expect("file");
    std::fs::write(temp.path().join(".hidden"), "h").expect("file");
    std::fs::write(temp.path().join("B.txt"), "b").expect("file");
    std::fs::create_dir(temp.path().join("zdir")).expect("dir");
    let result = execute(&LsTool::new(temp.path().to_str().expect("utf-8 test path")), json!({})).expect("ls result");
    assert_eq!(text(&result), ".hidden\na.txt\nB.txt\nzdir/");
    assert!(result.details.is_none());
}

#[test]
fn case_insensitive_ties_keep_node_readdir_byte_order() {
    let temp = tempfile::tempdir().expect("temp dir");
    for name in ["a_", "b", "Zeta", "config", "Config", "B", "zeta", "A_"] {
        std::fs::write(temp.path().join(name), "x").expect("file");
    }
    let result = execute(&LsTool::new(temp.path().to_str().expect("utf-8 test path")), json!({})).expect("ls result");
    assert_eq!(text(&result), "A_\na_\nB\nb\nConfig\nconfig\nZeta\nzeta");
}

#[test]
fn reports_empty_directories() {
    let temp = tempfile::tempdir().expect("temp dir");
    let result = execute(&LsTool::new(temp.path().to_str().expect("utf-8 test path")), json!({})).expect("ls result");
    assert_eq!(text(&result), "(empty directory)");
}

#[test]
fn enforces_the_entry_limit_and_reports_it() {
    let temp = tempfile::tempdir().expect("temp dir");
    for index in 0..5 {
        std::fs::write(temp.path().join(format!("file-{index}")), "x").expect("file");
    }
    let result = execute(
        &LsTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"limit": 2}),
    )
    .expect("ls result");
    assert_eq!(
        text(&result),
        "file-0\nfile-1\n\n[2 entries limit reached. Use limit=4 for more]"
    );
    assert_eq!(result.details.expect("details")["entryLimitReached"], json!(2));
}

#[test]
fn advertises_a_positive_entry_limit_minimum() {
    let tool = LsTool::new(".");
    assert_eq!(tool.parameters()["properties"]["limit"]["minimum"].as_u64(), Some(1));
}

#[test]
fn floors_fractional_entry_limits() {
    let temp = tempfile::tempdir().expect("temp dir");
    for name in ["a.txt", "b.txt"] {
        std::fs::write(temp.path().join(name), "x").expect("file");
    }
    let result = execute(
        &LsTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"limit": 1.9}),
    )
    .expect("ls result");
    assert_eq!(
        text(&result),
        "a.txt\n\n[1 entries limit reached. Use limit=2 for more]"
    );
    assert_eq!(result.details.expect("details")["entryLimitReached"], json!(1));
}

#[cfg(unix)]
#[test]
fn skips_unlistable_entries_before_reporting_the_entry_limit() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("a.txt"), "x").expect("file");
    let missing = temp.path().join("missing.txt");
    std::os::unix::fs::symlink(&missing, temp.path().join("z-link")).expect("dangling symlink");

    let result = execute(
        &LsTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"limit": 1}),
    )
    .expect("ls result");
    assert_eq!(text(&result), "a.txt");
    assert!(result.details.is_none());
}

#[test]
fn truncates_by_byte_limit() {
    let temp = tempfile::tempdir().expect("temp dir");
    for index in 0..500 {
        std::fs::write(temp.path().join(format!("file-{index:03}-xxxxxxxxxxxxxxxx")), "x").expect("file");
    }
    let result = execute(&LsTool::new(temp.path().to_str().expect("utf-8 test path")), json!({})).expect("ls result");
    let output = text(&result);
    assert!(output.contains("[10.0KB limit reached]"), "{output:?}");
    let details = result.details.expect("details");
    assert_eq!(details["truncation"]["truncated"], json!(true));
    assert!(details.get("entryLimitReached").is_none());
}

fn ls_with_operations(cwd: &str, operations: Arc<dyn LsOperations>) -> LsTool {
    LsTool::with_options(
        cwd,
        LsToolOptions {
            operations: Some(operations),
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectoryRequest {
    Exists,
    Stat,
    Read,
}

struct RecordedDirectory {
    failure: Option<DirectoryRequest>,
    requests: Mutex<Vec<(DirectoryRequest, JsString)>>,
}

impl RecordedDirectory {
    fn record(&self, request: DirectoryRequest, path: &JsString) -> io::Result<()> {
        use DirectoryRequest::{Exists, Read, Stat};

        self.requests.lock().unwrap().push((request, path.clone()));
        if self.failure == Some(request) {
            let message = match request {
                Exists => "exists offline",
                Stat => "stat offline",
                Read => "readdir offline",
            };
            return Err(io::Error::other(message));
        }
        Ok(())
    }
}

impl LsOperations for RecordedDirectory {
    fn exists<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move { self.record(DirectoryRequest::Exists, path).map(|()| true) })
    }

    fn is_directory<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move {
            self.record(DirectoryRequest::Stat, path)
                .map(|()| path != "/repo/logs/trace.txt")
        })
    }

    fn readdir<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<JsString>>> {
        Box::pin(async move {
            self.record(DirectoryRequest::Read, path)
                .map(|()| vec!["trace.txt".into(), "archive".into()])
        })
    }
}

#[test]
fn ls_injected_directory_requests_stop_at_the_first_error() {
    use DirectoryRequest::{Exists, Read, Stat};

    let requests = [
        (Exists, "/repo/logs".into()),
        (Stat, "/repo/logs".into()),
        (Read, "/repo/logs".into()),
        (Stat, "/repo/logs/archive".into()),
        (Stat, "/repo/logs/trace.txt".into()),
    ];
    for (failure, expected, count) in [
        (Some(Exists), Err("exists offline"), 1),
        (Some(Stat), Err("stat offline"), 2),
        (Some(Read), Err("Cannot read directory: readdir offline"), 3),
        (None, Ok("archive/\ntrace.txt"), 5),
    ] {
        let directory = Arc::new(RecordedDirectory {
            failure,
            requests: Mutex::default(),
        });
        let tool = ls_with_operations("/repo", directory.clone());
        let result = execute(&tool, json!({"path":"logs"})).map(|result| text(&result));
        assert_eq!(result, expected.map(JsString::from).map_err(JsString::from));
        assert_eq!(*directory.requests.lock().unwrap(), requests[..count]);
    }
}

#[derive(Default)]
struct PausedDirectory {
    exists_started: tokio::sync::Notify,
    release_exists: tokio::sync::Notify,
    read_completed: tokio::sync::Notify,
}

impl LsOperations for PausedDirectory {
    fn exists<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move {
            self.exists_started.notify_one();
            self.release_exists.notified().await;
            Ok(true)
        })
    }

    fn is_directory<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async { Ok(true) })
    }

    fn readdir<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<JsString>>> {
        Box::pin(async move {
            self.read_completed.notify_one();
            Ok(Vec::new())
        })
    }
}

#[tokio::test]
async fn ls_abort_rejects_before_the_producer_resumes_directory_io() {
    const WAIT: Duration = Duration::from_secs(5);
    let directory = Arc::new(PausedDirectory::default());
    let tool = ls_with_operations("/repo", directory.clone());
    let controller = AbortController::new();
    let observer = tokio::spawn(tool.execute(
        "ls".into(),
        json!({}),
        Some(controller.signal()),
        Arc::new(|_| Ok(())),
        None,
    ));
    tokio::time::timeout(WAIT, directory.exists_started.notified())
        .await
        .unwrap();
    controller.abort(None);
    let error = tokio::time::timeout(WAIT, observer)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.message, "Operation aborted");
    directory.release_exists.notify_one();
    tokio::time::timeout(WAIT, directory.read_completed.notified())
        .await
        .unwrap();
}

struct ChangeBeforeScandir {
    replace_with_file: bool,
}

impl LsOperations for ChangeBeforeScandir {
    fn exists<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        LocalLsOperations.exists(path)
    }

    fn is_directory<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        LocalLsOperations.is_directory(path)
    }

    fn readdir<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<JsString>>> {
        Box::pin(async move {
            let native_path = path.to_utf8_lossy();
            std::fs::remove_dir(&native_path).unwrap();
            if self.replace_with_file {
                std::fs::write(&native_path, "now a file").unwrap();
            }
            LocalLsOperations.readdir(path).await
        })
    }
}

#[test]
fn ls_reports_scandir_errors_after_a_directory_disappears_or_becomes_a_file() {
    for (replace_with_file, diagnostic) in [
        (false, "ENOENT: no such file or directory"),
        (true, "ENOTDIR: not a directory"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let tool = ls_with_operations(
            root.path().to_str().unwrap(),
            Arc::new(ChangeBeforeScandir { replace_with_file }),
        );
        let error = execute(&tool, json!({"path":"target"})).unwrap_err();
        assert_eq!(
            error,
            format!("Cannot read directory: {diagnostic}, scandir '{}'", target.display())
        );
    }
}

#[cfg(unix)]
#[test]
fn ls_reports_a_scandir_permission_error() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("unreadable");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o100)).unwrap();
    if std::fs::read_dir(&target).is_ok() {
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        return; // CAP_DAC_OVERRIDE makes the directory listable.
    }
    let tool = ls_with_operations(root.path().to_str().unwrap(), Arc::new(LocalLsOperations));
    let result = execute(&tool, json!({"path":"unreadable"}));
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        result.unwrap_err(),
        format!(
            "Cannot read directory: EACCES: permission denied, scandir '{}'",
            target.display()
        )
    );
}

#[cfg(unix)]
#[test]
fn ls_skips_unstatable_names_and_marks_symlinks_to_directories() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("real-dir")).unwrap();
    symlink("real-dir", temp.path().join("dir-link")).unwrap();
    symlink("missing", temp.path().join("broken")).unwrap();
    symlink("cycle", temp.path().join("cycle")).unwrap();
    let invalid_name = std::ffi::OsStr::from_bytes(b"invalid-\xff");
    std::fs::write(temp.path().join(invalid_name), "not listed").unwrap();
    let tool = ls_with_operations(temp.path().to_str().unwrap(), Arc::new(LocalLsOperations));
    let result = execute(&tool, json!({})).unwrap();
    assert_eq!(text(&result), "dir-link/\nreal-dir/");
    assert_eq!(result.details, None);
}

fn renderer_fixture() -> (Arc<Theme>, ToolRenderContext) {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/theme/dark.json");
    let theme = Arc::new(load_theme_from_path(&path.into(), Some(ColorMode::Truecolor)).unwrap());
    set_theme_instance(theme.clone());
    let context = ToolRenderContext {
        args: json!({}),
        tool_call_id: "ls".to_owned(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: "/repo".into(),
        execution_started: false,
        args_complete: true,
        is_partial: false,
        expanded: false,
        show_images: false,
        is_error: false,
    };
    (theme, context)
}

fn rendered_lines(component: &ComponentRef) -> Vec<JsString> {
    component
        .borrow_mut()
        .render(100)
        .iter()
        .map(|line| pi_coding_agent::utils::ansi::strip_ansi(line).trim_end())
        .collect()
}

fn listing_result(contents: JsValue) -> AgentToolResult {
    pi_js_compat::js_json::from_value(&contents).unwrap()
}

#[test]
fn ls_renderers_update_each_prior_component_without_stale_text() {
    let (theme, mut context) = renderer_fixture();
    let call = render_call(&json!({"path":"original","limit":12}), &theme, &context).unwrap();
    assert_eq!(rendered_lines(&call), ["ls original (limit 12)"]);
    context.last_component = Some(call.clone());
    let updated_call = render_call(&json!({"path":"new"}), &theme, &context).unwrap();
    assert!(std::rc::Rc::ptr_eq(&call, &updated_call));
    assert_eq!(rendered_lines(&updated_call), ["ls new"]);

    context.last_component = None;
    context.call_component = Some(updated_call);
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let original = listing_result(json!({"content":[{"type":"text","text":"first\nstale"}]}));
    let result = render_result(&original, &options, &theme, &context).unwrap();
    assert_eq!(rendered_lines(&result), ["", "first", "stale"]);
    context.last_component = Some(result.clone());
    let updated = listing_result(json!({"content":[{"type":"text","text":"replacement"}]}));
    let updated_result = render_result(&updated, &options, &theme, &context).unwrap();
    assert!(std::rc::Rc::ptr_eq(&result, &updated_result));
    assert_eq!(rendered_lines(&updated_result), ["", "replacement"]);
    assert_eq!(rendered_lines(&call), ["ls new"]);
}

#[test]
fn ls_renderers_show_call_labels_and_project_the_listing_preview() {
    use pi_coding_agent::core::keybindings::keybindings;

    pi_tui::set_keybindings(pi_tui::KeybindingsManager::new(keybindings(), Vec::new()));
    let (theme, context) = renderer_fixture();
    for (args, expected) in [
        (json!({}), "ls ."),
        (json!({"path":"test-data","limit":2.5}), "ls test-data (limit 2.5)"),
        (json!({"path":42,"limit":"7"}), "ls [invalid arg]"),
    ] {
        let call = render_call(&args, &theme, &context).unwrap();
        assert_eq!(rendered_lines(&call), [expected]);
    }

    let repeated = "visible\n".repeat(19);
    let result = listing_result(json!({"content":[
        {"type":"image","data":"AA==","mimeType":"image/png"},
        {"type":"text","text":format!("\u{feff} \n{repeated}twentieth")},
        {"type":"text","text":"last.txt"}
    ]}));
    let mut expected = [vec![""], vec!["visible"; 19], vec!["twentieth"]].concat();
    let mut collapsed = expected.clone();
    collapsed.push("... (2 more lines, ctrl+o to expand)");
    expected.extend(["last.txt", "[Image: [image/png]]"]);
    for (expanded, lines) in [(false, collapsed), (true, expected)] {
        let options = ToolRenderResultOptions {
            expanded,
            is_partial: false,
        };
        let component = render_result(&result, &options, &theme, &context).unwrap();
        assert_eq!(rendered_lines(&component), lines);
    }
    let whitespace = listing_result(json!({"content":[{"type":"text","text":"\u{feff} \t\n"}]}));
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let component = render_result(&whitespace, &options, &theme, &context).unwrap();
    assert!(rendered_lines(&component).is_empty());
}

#[test]
fn ls_result_warnings_ignore_zero_and_nan_and_preserve_numeric_spelling_and_order() {
    let (theme, context) = renderer_fixture();
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    for (limit, warning) in [
        (0.0, "[Truncated: 10.0KB limit]"),
        (f64::NAN, "[Truncated: 10.0KB limit]"),
        (2.5, "[Truncated: 2.5 entries limit, 10.0KB limit]"),
        (1e21, "[Truncated: 1e+21 entries limit, 10.0KB limit]"),
    ] {
        let mut result = listing_result(json!({
            "content":[{"type":"text","text":"entry.txt"}],
            "details":{
                "truncation":{
                    "content":"entry.txt", "truncated":true, "truncatedBy":"bytes",
                    "totalLines":2, "totalBytes":12000, "outputLines":1, "outputBytes":9,
                    "lastLinePartial":false, "firstLineExceedsLimit":false,
                    "maxLines":2000, "maxBytes":10240
                }
            }
        }));
        result
            .details
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("entryLimitReached".into(), JsValue::Number(limit));
        let component = render_result(&result, &options, &theme, &context).unwrap();
        assert_eq!(rendered_lines(&component), ["", "entry.txt", warning]);
    }
}

#[test]
fn reports_missing_and_non_directory_paths() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = LsTool::new(temp.path().to_str().expect("utf-8 test path"));
    let missing = temp.path().join("missing");
    let error = execute(&tool, json!({"path": missing.to_str().expect("utf-8 test path")})).expect_err("missing path");
    assert_eq!(
        error,
        format!("Path not found: {}", missing.to_str().expect("utf-8 test path"))
    );
    let file = temp.path().join("file.txt");
    std::fs::write(&file, "x").expect("file");
    let error = execute(&tool, json!({"path": file.to_str().expect("utf-8 test path")})).expect_err("file path");
    assert_eq!(
        error,
        format!("Not a directory: {}", file.to_str().expect("utf-8 test path"))
    );
}

#[test]
fn reports_a_symlink_loop_with_its_cause_instead_of_path_not_found() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = LsTool::new(temp.path().to_str().expect("utf-8 test path"));
    let looped = temp.path().join("loop");
    std::os::unix::fs::symlink("loop", &looped).expect("symlink");
    let path = looped.to_str().expect("utf-8 test path");

    let error = execute(&tool, json!({"path": path}))
        .expect_err("symlink loop")
        .to_utf8_lossy();

    assert!(error.starts_with("ELOOP: "), "{error}");
    assert!(error.ends_with(&format!("stat '{path}'")), "{error}");
}
