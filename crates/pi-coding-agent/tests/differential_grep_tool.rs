use crate::shared_oracle as oracle;

use std::sync::Arc;

use pi_agent_core::agent::AgentTool;
use pi_coding_agent::core::tools::grep::GrepTool;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsValue as Value, encode_node_utf8};

fn sort_glob_result_lines(result: &Value) -> Value {
    let mut sorted = result.clone();
    let Some(text) = result
        .get("value")
        .and_then(|value| value.get("content"))
        .and_then(Value::as_array)
        .and_then(|content| content.first())
        .and_then(|item| item.get("text"))
        .and_then(Value::as_string)
    else {
        return sorted;
    };
    let output = encode_node_utf8(text);
    let (body, notice) = output
        .split_once("\n\n[")
        .map_or((output.as_str(), None), |(body, notice)| (body, Some(notice)));
    let mut lines = body.lines().collect::<Vec<_>>();
    lines.sort_unstable();
    let mut normalized = lines.join("\n");
    if let Some(notice) = notice {
        normalized.push_str("\n\n[");
        normalized.push_str(notice);
    }
    let Some(value) = sorted.get_mut("value") else {
        return sorted;
    };
    let Some(content) = value.get_mut("content").and_then(Value::as_array_mut) else {
        return sorted;
    };
    let Some(item) = content.first_mut().and_then(Value::as_object_mut) else {
        return sorted;
    };
    item.insert("text".into(), json!(normalized));
    sorted
}

#[test]
fn coding_agent_grep_tool_matches_the_pinned_typescript_source() {
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    std::fs::write(
        temp.path().join("a.txt"),
        "alpha-match\nsecond line\nalpha-match again\n",
    )
    .expect("a.txt");
    std::fs::write(temp.path().join("b.md"), "beta-match in markdown\n").expect("b.md");
    std::fs::write(temp.path().join("ignored.txt"), "ignored-match\n").expect("ignored");
    std::fs::write(temp.path().join(".hidden.txt"), "hidden-match\n").expect("hidden");
    std::fs::write(temp.path().join(".gitignore"), "ignored.txt\nignored.ts\nbuild/\n").expect("gitignore");
    std::fs::create_dir(temp.path().join("sub")).expect("sub dir");
    std::fs::write(temp.path().join("sub/c.txt"), "SUB-MATCH in sub\n").expect("c.txt");
    let long_line = format!("long-match {}\n", "x".repeat(600));
    std::fs::write(temp.path().join("long.txt"), long_line).expect("long.txt");
    std::fs::write(temp.path().join("invalid-utf8.txt"), b"needle ok\nneedle \xff\n").expect("invalid UTF-8");
    std::fs::write(temp.path().join("bare-cr.txt"), "progress\rreplacement\nneedle\nlast\n").expect("bare CR");
    std::fs::write(temp.path().join("crlf.txt"), "before\r\nneedle\r\nlast\r\n").expect("CRLF");
    std::fs::write(temp.path().join("overlap.txt"), "needle line\nother\nneedle again\n").expect("overlap");
    std::fs::write(temp.path().join("trailing.txt"), "match a\nmatch b\nx\nmatch c\n").expect("trailing context");
    std::fs::write(temp.path().join("context.txt"), "needle one\nneedle two\n").expect("trailing-context-only match");
    std::fs::write(temp.path().join("exact-limit.txt"), "match one\nother\nmatch two\n").expect("exact limit");
    std::fs::write(
        temp.path().join("omitted.txt"),
        format!("{}needle\n", "x".repeat(12_000)),
    )
    .expect("omitted line");
    std::fs::create_dir_all(temp.path().join("src/deep")).expect("src dirs");
    std::fs::write(temp.path().join("src/kept.ts"), "needle\n").expect("glob match");
    std::fs::write(temp.path().join("src/top.ts"), "needle\n").expect("top-level glob");
    std::fs::write(temp.path().join("src/ignored.ts"), "needle\n").expect("ignored glob match");
    std::fs::write(temp.path().join("src/deep/nested.ts"), "needle\n").expect("nested glob match");
    std::fs::write(temp.path().join("src/skipped.js"), "needle\n").expect("glob exclusion");
    std::fs::write(temp.path().join("kept.ts"), "needle\n").expect("top-level kept file");
    std::fs::write(temp.path().join("ignored.ts"), "needle\n").expect("top-level ignored file");
    std::fs::create_dir(temp.path().join("build")).expect("ignored build dir");
    std::fs::write(temp.path().join("build/out.ts"), "needle\n").expect("ignored build output");
    std::fs::write(temp.path().join("top.ts"), "needle\n").expect("top-level glob");
    std::fs::create_dir(temp.path().join("#notes")).expect("hash-prefixed directory");
    std::fs::write(temp.path().join("#notes/kept.ts"), "needle\n").expect("hash-prefixed glob match");
    let git_root = temp.path().join("git-root");
    std::fs::create_dir_all(git_root.join(".git")).expect("git marker");
    std::fs::create_dir_all(git_root.join("src/deep")).expect("git source dirs");
    std::fs::write(git_root.join(".gitignore"), "ignored.txt\nignored.ts\nbuild/\n").expect("git ignore");
    std::fs::write(git_root.join("ignored.txt"), "needle\n").expect("git ignored text");
    std::fs::write(git_root.join("kept.txt"), "needle\n").expect("git kept text");
    std::fs::write(git_root.join("ignored.ts"), "needle\n").expect("git ignored ts");
    std::fs::write(git_root.join("kept.ts"), "needle\n").expect("git kept ts");
    std::fs::write(git_root.join("src/top.ts"), "needle\n").expect("git top ts");
    std::fs::write(git_root.join("src/ignored.ts"), "needle\n").expect("git ignored nested ts");
    std::fs::write(git_root.join("src/deep/nested.ts"), "needle\n").expect("git nested ts");
    std::fs::create_dir(git_root.join("build")).expect("git ignored build dir");
    std::fs::write(git_root.join("build/out.ts"), "needle\n").expect("git ignored build output");
    std::fs::create_dir(temp.path().join("..cfg")).expect("dot-dot-prefixed dir");
    std::fs::write(temp.path().join("..cfg/x.txt"), "needle\n").expect("dot-dot-prefixed file");

    #[cfg(unix)]
    {
        let backslash_root = temp.path().join("backslash-root");
        std::fs::create_dir_all(backslash_root.join("src")).expect("backslash source directory");
        std::fs::write(backslash_root.join("src").join("a\\b.ts"), "needle\n").expect("backslash filename");
    }

    let mut cases = vec![
        json!({"pattern": "hidden-match"}),
        json!({"pattern": "ignored-match"}),
        json!({"pattern": "beta-match", "glob": "*.md"}),
        json!({"pattern": "sub-match", "ignoreCase": true, "path": "sub"}),
        json!({"pattern": "alpha-match", "literal": true, "path": "a.txt"}),
        json!({"pattern": "alpha-match", "context": 1, "path": "a.txt"}),
        json!({"pattern": "alpha-match", "limit": 1, "path": "a.txt"}),
        json!({"pattern": "alpha-match", "path": "a.txt"}),
        json!({"pattern": "long-match", "path": "long.txt"}),
        json!({"pattern": "absent-pattern"}),
        json!({"pattern": "alpha-match", "path": "missing"}),
        json!({"pattern": "-match", "path": "a.txt"}),
        json!({"pattern": "beta-match", "glob": "*.txt"}),
        json!({"pattern": "alpha-match", "path": "a.txt", "limit": 1.9, "context": 1}),
        json!({"pattern": "match", "path": "exact-limit.txt", "limit": 2}),
        json!({"pattern": "match", "path": "trailing.txt", "limit": 1, "context": 1}),
        json!({"pattern": "needle", "path": "context.txt", "limit": 1, "context": 1}),
        json!({"pattern": "needle", "path": "overlap.txt", "context": 1}),
        json!({"pattern": "needle", "path": "bare-cr.txt", "context": 1}),
        json!({"pattern": "needle", "path": "crlf.txt", "context": 1}),
        json!({"pattern": "needle", "path": "invalid-utf8.txt"}),
        json!({"pattern": "needle", "path": "omitted.txt"}),
        json!({"pattern": "needle", "glob": "./src/*.ts"}),
        json!({"pattern": "needle", "glob": "#notes/*.ts"}),
        json!({"pattern": "needle", "glob": "./#notes/*.ts"}),
        json!({"pattern": "needle", "glob": "!./src/**"}),
        json!({"pattern": "needle", "glob": "*.ts"}),
        json!({"pattern": "needle", "glob": "src/*.ts"}),
        json!({"pattern": "needle", "glob": "src/**/*.ts"}),
        json!({"pattern": "needle", "glob": "{src/*.ts,kept.ts}"}),
        json!({"pattern": "needle", "glob": "src/{deep/*.ts,top.ts}"}),
        json!({"pattern": "needle", "glob": "!*.ts"}),
        json!({"pattern": "needle", "glob": "!./*.txt"}),
        json!({"pattern": "needle", "path": "git-root", "glob": "**/*.ts"}),
        json!({"pattern": "needle", "path": "git-root", "glob": "src/*.ts"}),
        json!({"pattern": "needle", "path": "git-root", "glob": "src/**/*.ts"}),
        json!({"pattern": "needle", "path": "git-root", "glob": "{src/deep/*.ts,*.txt}"}),
        json!({"pattern": "needle", "path": "git-root", "glob": "./*.ts"}),
        json!({"pattern": "needle", "path": "git-root", "glob": "!./*.txt"}),
        json!({"pattern": "needle", "path": "..cfg"}),
    ];
    #[cfg(unix)]
    cases.extend([
        json!({"pattern": "needle", "path": "backslash-root"}),
        json!({"pattern": "needle", "path": "backslash-root", "glob": "src/*.ts"}),
    ]);

    let mut oracle = oracle::TsOracle::spawn(
        "coding-agent-grep-tool-oracle.ts",
        "packages/coding-agent/src/core/tools/grep.ts",
    );
    let expected = oracle.request(&json!({
        "id": 27_500,
        "operation": "coding_agent_grep_tool",
        "cwd": cwd,
        "cases": cases,
    }));
    assert_eq!(expected["ok"], Value::Bool(true), "{expected:?}");

    let tool = GrepTool::new(&cwd);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let expected_results = expected["output"].as_array().expect("oracle output array");
    assert_eq!(expected_results.len(), cases.len());
    for (index, (params, expected)) in cases.iter().zip(expected_results).enumerate() {
        let actual = match runtime.block_on(tool.execute(
            "grep-differential".to_owned(),
            params.clone(),
            None,
            Arc::new(|_result| Ok(())),
            None,
        )) {
            Ok(result) => json!({"ok": true, "value": result}),
            Err(error) => json!({"ok": false, "error": error.message}),
        };
        let expected = if params.get("glob").is_some() {
            sort_glob_result_lines(expected)
        } else {
            expected.clone()
        };
        let actual = if params.get("glob").is_some() {
            sort_glob_result_lines(&actual)
        } else {
            actual
        };
        assert_eq!(actual, expected, "case {index}");
    }
}
