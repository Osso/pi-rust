use crate::shared_oracle as oracle;

use std::sync::Arc;

use pi_agent_core::agent::AgentTool;
use pi_coding_agent::core::tools::read::ReadTool;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;

#[test]
fn coding_agent_read_tool_matches_the_pinned_typescript_source() {
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    let fit = temp.path().join("fit.txt");
    std::fs::write(&fit, "Hello, world!\nLine 2\nLine 3").expect("fit fixture");
    let numbered = temp.path().join("numbered.txt");
    std::fs::write(
        &numbered,
        (0..100)
            .map(|index| format!("Line {}", index + 1))
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .expect("numbered fixture");
    let many_lines = temp.path().join("many-lines.txt");
    std::fs::write(&many_lines, vec!["x"; 2500].join("\n")).expect("line fixture");
    let many_bytes = temp.path().join("many-bytes.txt");
    std::fs::write(
        &many_bytes,
        (0..500)
            .map(|index| format!("Line {}: {}", index + 1, "x".repeat(200)))
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .expect("byte fixture");
    let short = temp.path().join("short.txt");
    std::fs::write(&short, "Line 1\nLine 2\nLine 3").expect("short fixture");

    let long_line = temp.path().join("long-line.txt");
    std::fs::write(&long_line, "x".repeat(11_000)).unwrap();
    let blanks = temp.path().join("blanks.txt");
    std::fs::write(&blanks, "é\r\n\n🙂\n\n").unwrap();
    let streamed = temp.path().join("streamed.txt");
    let mut bytes = b"\xef\xbb\xbfhead\n".to_vec();
    bytes.resize(65_534, b'x');
    bytes.push(b'\n');
    // The emoji starts in the final byte of the first 64 KiB chunk. EOF cuts the next scalar short.
    bytes.extend_from_slice("🙂".as_bytes());
    bytes.extend_from_slice(&[0xe2, 0x82]);
    std::fs::write(&streamed, bytes).unwrap();
    let capped_page = temp.path().join("capped-page.txt");
    std::fs::write(&capped_page, format!("skip\n{}\nlast\n", "éx\n".repeat(3000))).unwrap();
    let cases = vec![
        json!({"path":capped_page.to_str().unwrap(),"offset":2}),
        json!({"path":capped_page.to_str().unwrap(),"offset":3001,"limit":2}),
        json!({"path":streamed.to_str().unwrap(),"limit":1}),
        json!({"path":streamed.to_str().unwrap(),"offset":3,"limit":1}),
        json!({"path":blanks.to_str().unwrap()}),
        json!({"path":blanks.to_str().unwrap(),"offset":2,"limit":1}),
        json!({"path":blanks.to_str().unwrap(),"offset":3,"limit":2}),
        json!({"path":blanks.to_str().unwrap(),"offset":4,"limit":0}),
        json!({"path": fit.to_str().expect("utf-8 test path")}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "offset": 51}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "limit": 10}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "offset": 41, "limit": 20}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "offset": 100}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "offset": 101}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "offset": 1.5, "limit": 2}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "offset": 2.5, "limit": 2.5}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "limit": -1}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "limit": 1.9}),
        json!({"path": numbered.to_str().expect("utf-8 test path"), "offset": 1.5, "limit": 0}),
        json!({"path": many_lines.to_str().expect("utf-8 test path")}),
        json!({"path": many_bytes.to_str().expect("utf-8 test path")}),
        json!({"path": many_lines.to_str().expect("utf-8 test path"), "limit": 5000}),
        json!({"path": short.to_str().expect("utf-8 test path"), "offset": 100}),
        json!({"path": temp.path().join("missing.txt").to_str().expect("utf-8 test path")}),
        json!({"path": long_line.to_str().unwrap(), "offset": 1.5}),
        json!({"path": numbered.to_str().unwrap(), "offset": 1e30}),
    ];

    let mut oracle = oracle::TsOracle::spawn(
        "coding-agent-read-tool-oracle.ts",
        "packages/coding-agent/src/core/tools/read.ts",
    );
    let expected = oracle.request(&json!({
        "id": 27_200,
        "operation": "coding_agent_read_tool",
        "cwd": cwd,
        "cases": cases,
    }));
    assert_eq!(expected["ok"], Value::Bool(true), "{expected:?}");

    let tool = ReadTool::new(&cwd);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let expected_results = expected["output"].as_array().expect("oracle output array");
    assert_eq!(expected_results.len(), cases.len());
    for (index, (params, expected)) in cases.iter().zip(expected_results).enumerate() {
        let actual = match runtime.block_on(tool.execute(
            "read-differential".to_owned(),
            params.clone(),
            None,
            Arc::new(|_result| Ok(())),
            None,
        )) {
            Ok(result) => json!({"ok": true, "value": result}),
            Err(error) => json!({"ok": false, "error": error.message}),
        };
        assert_eq!(&actual, expected, "case {index}");
    }
}
