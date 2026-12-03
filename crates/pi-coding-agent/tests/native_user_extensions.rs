use crate::shared_extensions as support;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::tools::file_mutation_queue::with_file_mutation_queue;
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_json::JsString;
use pi_js_compat::{js_json, js_json::JsValue};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::sync::oneshot;

struct RegexFixture {
    temp: tempfile::TempDir,
    tool: ToolDefinition,
    context: ExtensionContext,
}

impl RegexFixture {
    async fn new() -> Self {
        let home = std::env::var_os("PI_TEST_REGEX_REPLACE_HOME").expect("run via isolated fixture parent");
        assert_eq!(std::env::var_os("HOME"), Some(home.clone()));
        assert!(
            !std::path::Path::new(&home)
                .join(".local/bin/regex-replace-json")
                .exists()
        );
        let temp = tempfile::tempdir().unwrap();
        Self::load(temp).await
    }

    async fn load(temp: tempfile::TempDir) -> Self {
        std::fs::create_dir_all(temp.path().join("extensions")).unwrap();
        std::fs::write(temp.path().join("package.json"), r#"{"name":"regex-replace-pi-tool"}"#).unwrap();
        std::fs::write(temp.path().join("extensions/regex-replace.ts"), "").unwrap();
        let cwd = temp.path().to_str().unwrap();
        let mut registry = ExtensionRegistry::new();
        pi_coding_agent_extensions::native_user_extensions::register(&mut registry);
        let runtime = support::runtime();
        let result = registry
            .load_extensions(
                &[JsString::from("extensions/regex-replace.ts")],
                &JsString::from(cwd),
                None,
                Some(runtime.clone()),
            )
            .await
            .unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.extensions.len(), 1);
        assert_eq!(result.extensions[0].read().path, "extensions/regex-replace.ts");
        let tool = result.extensions[0].read().tools["regex_replace"].definition.clone();
        let runner = support::runner_for(result.extensions, cwd, runtime, support::model_registry().await);
        Self {
            temp,
            tool,
            context: runner.create_context(),
        }
    }

    fn params(&self, dry_run: bool) -> JsValue {
        js_json!({"files":"@*.txt", "pattern":"old", "replacement":"new", "expectedMatches":3, "dryRun":dry_run})
    }

    fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        std::fs::write(self.temp.path().join(path), bytes).unwrap();
    }

    fn read(&self, path: &str) -> Vec<u8> {
        std::fs::read(self.temp.path().join(path)).unwrap()
    }

    fn seed_targets(&self) {
        self.write("a.txt", b"old old\n");
        self.write("z.txt", b"old\nkeep\n");
    }

    fn assert_original_targets(&self) {
        assert_eq!(self.read("a.txt"), b"old old\n");
        assert_eq!(self.read("z.txt"), b"old\nkeep\n");
    }

    async fn execute(
        &self,
        params: JsValue,
        signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> Result<pi_agent_core::AgentToolResult, HandlerError> {
        (self.tool.execute)("test-call".to_owned(), params, signal, None, Some(self.context.clone())).await
    }
}

// Run real-engine tests with an empty HOME without mutating the shared test process.
#[test]
fn regex_replace_without_helper() {
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "native_user_extensions::native_regex_replace_",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("HOME", home.path())
        .env("PI_TEST_REGEX_REPLACE_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn result_text(result: &pi_agent_core::AgentToolResult) -> String {
    let pi_ai::types::TextOrImageContent::Text(text) = &result.content[0] else {
        panic!("text result")
    };
    pi_js_compat::js_json::encode_node_utf8(&text.text)
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_real_engine() {
    let fixture = RegexFixture::new().await;
    fixture.seed_targets();

    let preview = fixture.execute(fixture.params(true), None).await.unwrap();
    fixture.assert_original_targets();
    let details = preview.details.as_ref().unwrap();
    let diff = "--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-old old\n+new new\n\n--- z.txt\n+++ z.txt\n@@ -1,2 +1,2 @@\n-old\n+new\n keep\n";
    assert_eq!(
        details,
        &js_json!({"dryRun":true,"totalReplacements":3,"filesModified":2,"diff":diff})
    );
    let preview_text = result_text(&preview);
    let (summary, output_diff) = preview_text.split_once("\n\n").unwrap();
    let hash = summary
        .strip_prefix("Previewed 3 replacements in 2 files. Plan: ")
        .unwrap();
    assert_eq!(hash, "70c69470e7f5ebd74927eb05ad1f277087d3827d6c757f243e871d548226a71d");
    assert_eq!(output_diff, diff);

    let applied = fixture.execute(fixture.params(false), None).await.unwrap();
    assert_eq!(
        applied.details,
        Some(js_json!({"dryRun":false,"totalReplacements":3,"filesModified":2,"diff":diff}))
    );
    assert_eq!(
        result_text(&applied),
        format!("Applied 3 replacements in 2 files. Plan: {hash}\n\n{diff}")
    );
    assert_eq!(fixture.read("a.txt"), b"new new\n");
    assert_eq!(fixture.read("z.txt"), b"new\nkeep\n");
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_globs_ignores_and_capture_replacement() {
    let fixture = RegexFixture::new().await;
    std::fs::create_dir(fixture.temp.path().join(".git")).unwrap();
    std::fs::create_dir(fixture.temp.path().join("nested")).unwrap();
    fixture.write(".gitignore", "ignored.txt\n");
    fixture.write("a.txt", "old:12\n");
    fixture.write("nested/b.txt", "old:34\n");
    fixture.write("nested/ignored.txt", "old:56\n");
    fixture.write("other.rs", "old:78\n");
    let params = js_json!({
        "files":"@**/*.txt", "pattern":"old:([0-9]+)", "replacement":"$1\\t$literal:$0",
        "expectedMatches":2, "maxFiles":2, "maxTotalBytes":14, "maxMatches":2
    });
    let applied = fixture.execute(params, None).await.unwrap();
    assert_eq!(applied.details.unwrap()["totalReplacements"], js_json!(2));
    assert_eq!(fixture.read("a.txt"), b"12\t$literal:old:12\n");
    assert_eq!(fixture.read("nested/b.txt"), b"34\t$literal:old:34\n");
    assert_eq!(fixture.read("nested/ignored.txt"), b"old:56\n");
    assert_eq!(fixture.read("other.rs"), b"old:78\n");
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_rejects_counts_limits_and_invalid_patterns_without_writes() {
    let fixture = RegexFixture::new().await;
    fixture.seed_targets();
    for (key, value, expected) in [
        ("expectedMatches", js_json!(2), "expected 2 matches, found 3"),
        ("maxFiles", js_json!(1), "matched files exceed max_files limit of 1"),
        (
            "maxTotalBytes",
            js_json!(15),
            "matched files exceed max_total_bytes limit of 15",
        ),
        ("maxMatches", js_json!(2), "matches exceed max_matches limit of 2"),
        ("files", js_json!("*.md"), "expected 3 matches, found 0"),
        ("files", js_json!("["), "Invalid glob pattern:"),
        ("pattern", js_json!("("), "Invalid regex pattern"),
    ] {
        let mut params = fixture.params(false);
        params[key] = value;
        let error = fixture.execute(params, None).await.unwrap_err();
        assert!(error.caught_message().starts_with(expected), "{key}: {error:?}");
        fixture.assert_original_targets();
    }
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_precancelled_signal_leaves_files_unchanged() {
    let fixture = RegexFixture::new().await;
    fixture.seed_targets();
    let error = fixture
        .execute(fixture.params(false), Some(AbortSignal::abort(None)))
        .await
        .unwrap_err();
    assert_eq!(error.caught_message(), "Regex replacement cancelled before planning");
    fixture.assert_original_targets();
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_renderers_keep_call_summary_diff_and_error_text() {
    use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme, ThemeColor};
    use pi_coding_agent::utils::ansi::strip_ansi;
    let fixture = RegexFixture::new().await;
    let colors = REQUIRED_COLORS
        .iter()
        .enumerate()
        .map(|(index, key)| {
            (
                JsString::from(*key),
                ColorValue::Text(format!("#{:06x}", index * 100).into()),
            )
        })
        .collect::<Vec<_>>();
    let theme = Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).unwrap();
    let context = ToolRenderContext {
        args: fixture.params(true),
        tool_call_id: "render".to_owned(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: JsString::from(fixture.temp.path().to_str().unwrap()),
        execution_started: false,
        args_complete: true,
        is_partial: false,
        expanded: true,
        show_images: false,
        is_error: false,
    };
    let call = fixture.tool.render_call.as_ref().unwrap();
    for (dry_run, mode) in [(true, "preview"), (false, "apply")] {
        let component = call(&fixture.params(dry_run), &theme, &context).unwrap();
        let lines = component.borrow_mut().render(200);
        assert_eq!(
            strip_ansi(&lines[0]).trim_end(),
            format!("regex_replace @*.txt /old/ expected=3 {mode}")
        );
    }
    let render = fixture.tool.render_result.as_ref().unwrap();
    let mut result = pi_agent_core::AgentToolResult {
        content: Vec::new(),
        details: Some(
            js_json!({"dryRun":false,"totalReplacements":1,"filesModified":1,"diff":"--- old\n+++ new\n-old\n+new\n context"}),
        ),
        is_error: None,
        terminate: None,
    };
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let component = render(&result, &options, &theme, &context).unwrap();
    let lines = component.borrow_mut().render(200);
    let plain = lines
        .iter()
        .map(|line| strip_ansi(line).trim_end().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        plain,
        [
            "Applied 1 replacement in 1 file",
            "--- old",
            "+++ new",
            "-old",
            "+new",
            " context"
        ]
    );
    assert!(lines[1].contains(theme.fg(ThemeColor::Dim, "--- old")));
    assert!(lines[3].contains(theme.fg(ThemeColor::Error, "-old")));
    assert!(lines[4].contains(theme.fg(ThemeColor::Success, "+new")));
    let component = render(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &context,
    )
    .unwrap();
    assert_eq!(component.borrow_mut().render(200).len(), 1);
    result.details = None;
    for (partial, expected) in [
        (false, "Invalid replacement details"),
        (true, "Planning regex replacement..."),
    ] {
        let component = render(
            &result,
            &ToolRenderResultOptions {
                expanded: true,
                is_partial: partial,
            },
            &theme,
            &context,
        )
        .unwrap();
        assert_eq!(strip_ansi(&component.borrow_mut().render(200)[0]).trim_end(), expected);
    }
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_schema_and_prompt_contract() {
    let fixture = RegexFixture::new().await;
    assert_eq!(fixture.tool.name, "regex_replace");
    assert_eq!(fixture.tool.label, "Regex Replace");
    assert_eq!(
        fixture.tool.description,
        "Safely replace a Rust regex across gitignore-aware files with an exact expected match count, dry-run diffs, stale-plan protection, and bounded scope."
    );
    assert_eq!(fixture.tool.approval_required, Some(true));
    assert_eq!(
        fixture.tool.prompt_snippet,
        Some(JsString::from(
            "Regex replace across files with exact expected match counts and unified diffs"
        ))
    );
    assert_eq!(fixture.tool.prompt_guidelines, Some(vec![
        "Use regex_replace for multi-file regex changes; use edit for exact single-file text replacements.".into(),
        "Call regex_replace with dryRun=true first when the expected match count is uncertain.".into(),
        "Do not pass maxFiles, maxTotalBytes, or maxMatches unless the user explicitly requests a non-default limit.".into(),
    ]));
    assert_eq!(
        fixture.tool.parameters,
        json!({
            "type":"object", "additionalProperties":false, "required":["files","pattern","replacement","expectedMatches"],
            "properties": {
                "files":{"type":"string","description":"Gitignore-aware glob relative to the current working directory"},
                "pattern":{"type":"string","description":"Pattern using Rust regex syntax"},
                "replacement":{"type":"string","description":"Replacement using $1, $2, and $0 capture references"},
                "expectedMatches":{"type":"integer","minimum":1,"description":"Exact number of matches required"},
                "dryRun":{"type":"boolean","description":"Preview without writing (default: false)"},
                "maxFiles":{"type":"integer","minimum":1,"description":"Maximum matched files (default: 100)"},
                "maxTotalBytes":{"type":"integer","minimum":1,"description":"Maximum total input bytes (default: 10 MiB)"},
                "maxMatches":{"type":"integer","minimum":1,"description":"Maximum replacements (default: 10000)"}
            }
        })
    );
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_bounds_output_and_render_details() {
    let fixture = RegexFixture::new().await;
    let original = "old \"quote\" and unicode é\n".repeat(1500);
    fixture.write("a.txt", &original);
    let mut params = fixture.params(true);
    params["expectedMatches"] = js_json!(1500);
    let result = fixture.execute(params, None).await.unwrap();
    let text = result_text(&result);
    assert!(text.starts_with("Previewed 1500 replacements in 1 file. Plan: "));
    assert!(text.contains("-old \"quote\" and unicode é\n"));
    assert!(text.contains("[Diff truncated: "));
    assert!(text.ends_with("]"));
    assert!(text.len() < 8500);
    let details = result.details.unwrap();
    assert!(pi_js_compat::js_json::stringify_lossless(&details).len() <= 8192);
    assert!(
        details["diff"]
            .as_string()
            .unwrap()
            .ends_with("\n[Diff truncated in tool details.]")
    );
    assert_eq!(fixture.read("a.txt"), original.as_bytes());
}

// Hold the second target while waiting until a mutation of the first target must queue
// behind regex_replace. This observes the apply barrier after planning, without a helper.
async fn wait_for_apply_barrier(fixture: &RegexFixture) {
    let target = JsString::from(fixture.temp.path().join("a.txt").to_str().unwrap());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let probe = with_file_mutation_queue(&target, || async {});
            match tokio::time::timeout(Duration::from_millis(200), probe).await {
                Ok(result) => result.unwrap(),
                Err(_) => break,
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("regex replacement did not acquire the first target's queue");
}

struct QueuedApply {
    release: oneshot::Sender<()>,
    holder: tokio::task::JoinHandle<()>,
    apply: tokio::task::JoinHandle<Result<pi_agent_core::AgentToolResult, HandlerError>>,
}

impl QueuedApply {
    async fn start(fixture: &RegexFixture, signal: Option<AbortSignal>, change: Option<&'static str>) -> Self {
        let path = fixture.temp.path().join("z.txt");
        let target = JsString::from(path.to_str().unwrap());
        let (held_tx, held_rx) = oneshot::channel();
        let (release, release_rx) = oneshot::channel();
        let holder = tokio::spawn(async move {
            with_file_mutation_queue(&target, || async move {
                held_tx.send(()).unwrap();
                release_rx.await.unwrap();
                if let Some(change) = change {
                    std::fs::write(path, change).unwrap();
                }
            })
            .await
            .unwrap();
        });
        held_rx.await.unwrap();
        let tool = fixture.tool.clone();
        let context = fixture.context.clone();
        let params = fixture.params(false);
        let apply =
            tokio::spawn(async move { (tool.execute)("apply".to_owned(), params, signal, None, Some(context)).await });
        wait_for_apply_barrier(fixture).await;
        assert!(!apply.is_finished());
        fixture.assert_original_targets();
        Self { release, holder, apply }
    }

    async fn finish(self) -> Result<pi_agent_core::AgentToolResult, HandlerError> {
        self.release.send(()).unwrap();
        self.holder.await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), self.apply)
            .await
            .unwrap()
            .unwrap()
    }
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_file_queue_and_operation_mutex_preserve_order() {
    let fixture = RegexFixture::new().await;
    fixture.seed_targets();
    let controller = AbortController::new();
    let queued = QueuedApply::start(&fixture, Some(controller.signal()), None).await;
    let mut params = fixture.params(true);
    params["pattern"] = js_json!("new");
    params["replacement"] = js_json!("final");
    let preview = fixture.execute(params, None);
    tokio::pin!(preview);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut preview)
            .await
            .is_err()
    );
    fixture.assert_original_targets();

    // Once planning has completed, late abort must not interrupt apply.
    controller.abort(None);
    queued.finish().await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), &mut preview)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.details.unwrap()["totalReplacements"], js_json!(3));
    assert_eq!(fixture.read("a.txt"), b"new new\n");
    assert_eq!(fixture.read("z.txt"), b"new\nkeep\n");
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_abort_while_waiting_to_plan_prevents_mutation() {
    let fixture = RegexFixture::new().await;
    fixture.seed_targets();
    let queued = QueuedApply::start(&fixture, None, None).await;
    let controller = AbortController::new();
    let mut params = fixture.params(false);
    params["pattern"] = js_json!("new");
    params["replacement"] = js_json!("cancelled");
    let second = fixture.execute(params, Some(controller.signal()));
    tokio::pin!(second);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut second)
            .await
            .is_err()
    );
    controller.abort(None);
    queued.finish().await.unwrap();
    let error = tokio::time::timeout(Duration::from_secs(10), &mut second)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.caught_message(), "Regex replacement cancelled during planning");
    assert_eq!(fixture.read("a.txt"), b"new new\n");
    assert_eq!(fixture.read("z.txt"), b"new\nkeep\n");
}

#[tokio::test]
#[ignore = "isolated HOME child"]
async fn native_regex_replace_stale_plan_rejects_same_count_change_before_writing() {
    let fixture = RegexFixture::new().await;
    fixture.seed_targets();
    let queued = QueuedApply::start(&fixture, None, Some("old\nchanged by earlier mutation\n")).await;
    let error = queued.finish().await.unwrap_err();
    assert!(
        error.caught_message().starts_with("replacement plan changed:"),
        "{error:?}"
    );
    assert_eq!(fixture.read("a.txt"), b"old old\n");
    assert_eq!(fixture.read("z.txt"), b"old\nchanged by earlier mutation\n");

    let result = fixture.execute(fixture.params(false), None).await.unwrap();
    assert_eq!(result.details.unwrap()["totalReplacements"], js_json!(3));
    assert_eq!(fixture.read("a.txt"), b"new new\n");
    assert_eq!(fixture.read("z.txt"), b"new\nchanged by earlier mutation\n");
}
