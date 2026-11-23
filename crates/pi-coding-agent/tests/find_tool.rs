use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::find::{FindOperations, FindTool, FindToolOptions};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

fn execute(tool: &FindTool, params: JsValue) -> Result<AgentToolResult, JsString> {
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
fn includes_hidden_files_and_respects_gitignore() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join(".hidden.txt"), "x").expect("hidden");
    std::fs::write(temp.path().join("ignored.txt"), "x").expect("ignored");
    std::fs::write(temp.path().join(".gitignore"), "ignored.txt\n").expect("gitignore");
    std::fs::create_dir(temp.path().join(".git")).expect("git dir");
    std::fs::write(temp.path().join(".git/secret.txt"), "x").expect("git internals");
    let tool = FindTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(&tool, json!({"pattern": "*hidden*"})).expect("hidden find");
    assert_eq!(text(&result), ".hidden.txt");
    let result = execute(&tool, json!({"pattern": "ignored.txt"})).expect("ignored find");
    assert_eq!(text(&result), "No files found matching pattern");
    let result = execute(&tool, json!({"pattern": "secret.txt"})).expect("git internals find");
    assert_eq!(text(&result), "No files found matching pattern");
}

#[test]
fn limit_schema_requires_a_positive_number() {
    let tool = FindTool::new("/repo");
    assert_eq!(
        tool.parameters()["properties"]["limit"]["minimum"],
        serde_json::json!(1)
    );
}

#[test]
fn reports_result_limits_and_flag_like_patterns() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("-dash.txt"), "x").expect("dash file");
    std::fs::write(temp.path().join("-dash-two.txt"), "x").expect("second dash file");
    let tool = FindTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(&tool, json!({"pattern": "-dash.txt"})).expect("dash find");
    assert_eq!(text(&result), "-dash.txt");

    let exact_limit = execute(&tool, json!({"pattern": "-dash.txt", "limit": 1})).expect("exact limit");
    assert_eq!(text(&exact_limit), "-dash.txt");
    assert!(exact_limit.details.is_none());

    let over_limit = execute(&tool, json!({"pattern": "-dash*", "limit": 1})).expect("over limit");
    let output = text(&over_limit).to_utf8().expect("UTF-8 test output");
    let listed = output.split("\n\n[").next().expect("listed results");
    assert_eq!(listed.lines().count(), 1);
    assert!(output.contains("[1 results limit reached. Use limit=2 for more, or refine pattern]"));
    assert_eq!(over_limit.details.expect("details")["resultLimitReached"], json!(1));
}

struct GlobOperations {
    results: Vec<JsString>,
    exists: bool,
}

impl FindOperations for GlobOperations {
    fn exists<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
        Box::pin(async move { Ok(self.exists) })
    }

    fn supports_glob(&self) -> bool {
        true
    }

    fn glob<'a>(
        &'a self,
        _pattern: &'a JsString,
        _cwd: &'a JsString,
        ignore: &'a [JsString],
        _limit: f64,
    ) -> BoxFuture<'a, std::io::Result<Vec<JsString>>> {
        assert_eq!(
            ignore,
            [JsString::from("**/node_modules/**"), JsString::from("**/.git/**")]
        );
        Box::pin(async move { Ok(self.results.clone()) })
    }
}

#[test]
fn custom_glob_operations_relativize_absolute_results() {
    let temp = tempfile::tempdir().expect("temp dir");
    let search = temp.path().join("search");
    std::fs::create_dir(&search).expect("search dir");
    let absolute = search.join("nested/file.txt");
    let operations = Arc::new(GlobOperations {
        results: vec![
            JsString::from(absolute.to_str().expect("utf-8 test path")),
            JsString::from(search.join("relative.txt").to_str().expect("utf-8 test path")),
        ],
        exists: true,
    });
    let tool = FindTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        FindToolOptions {
            operations: Some(operations),
        },
    );
    let result = execute(&tool, json!({"pattern": "*.txt", "path": "search"})).expect("custom glob");
    assert_eq!(text(&result), "nested/file.txt\nrelative.txt");
}

#[test]
fn custom_glob_operations_report_missing_paths() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = FindTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        FindToolOptions {
            operations: Some(Arc::new(GlobOperations {
                results: Vec::new(),
                exists: false,
            })),
        },
    );
    let missing = temp.path().join("missing");
    let error = execute(
        &tool,
        json!({"pattern": "*.txt", "path": missing.to_str().expect("utf-8 test path")}),
    )
    .expect_err("missing path");
    assert_eq!(
        error,
        format!("Path not found: {}", missing.to_str().expect("utf-8 test path"))
    );
}
