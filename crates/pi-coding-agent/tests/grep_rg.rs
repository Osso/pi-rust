use std::sync::Arc;

use pi_agent_core::agent::AgentTool;
use pi_coding_agent::core::tools::grep::GrepTool;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsString;

use crate::shared_executable_script as executable_script;

const MODE_VAR: &str = "PI_GREP_TEST_MODE";
const DIR_VAR: &str = "PI_GREP_TEST_DIR";

#[test]
fn grep_uses_real_ripgrep_argv_and_reports_missing_binary() {
    match std::env::var(MODE_VAR).as_deref() {
        Ok("fake") => run_fake_rg(),
        Ok("missing") => run_missing_rg(),
        Ok("config") => run_config_is_ignored(),
        _ => spawn_children(),
    }
}

fn spawn_children() {
    let temp = tempfile::tempdir().expect("temp dir");
    let bin = temp.path().join("bin");
    let empty = temp.path().join("empty");
    std::fs::create_dir(&bin).expect("bin dir");
    std::fs::create_dir(&empty).expect("empty dir");
    let original_path = std::env::var("PATH").expect("PATH");
    let executable = std::env::current_exe().expect("test executable");

    let fake = std::process::Command::new(&executable)
        .args([
            "--exact",
            "grep_uses_real_ripgrep_argv_and_reports_missing_binary",
            "--nocapture",
        ])
        .env(MODE_VAR, "fake")
        .env(DIR_VAR, &bin)
        .env("PATH", format!("{}:{original_path}", bin.display()))
        .status()
        .expect("fake rg child");
    assert!(fake.success(), "fake rg child failed");

    let missing = std::process::Command::new(&executable)
        .args([
            "--exact",
            "grep_uses_real_ripgrep_argv_and_reports_missing_binary",
            "--nocapture",
        ])
        .env(MODE_VAR, "missing")
        .env(DIR_VAR, &empty)
        .env("PATH", empty.display().to_string())
        .env("PI_OFFLINE", "1")
        .status()
        .expect("missing rg child");
    assert!(missing.success(), "missing rg child failed");

    let config = temp.path().join("rg-config");
    std::fs::write(&config, "--fixed-strings\n").expect("rg config");
    let config_child = std::process::Command::new(&executable)
        .args([
            "--exact",
            "grep_uses_real_ripgrep_argv_and_reports_missing_binary",
            "--nocapture",
        ])
        .env(MODE_VAR, "config")
        .env("PATH", original_path)
        .env("RIPGREP_CONFIG_PATH", config)
        .status()
        .expect("rg config child");
    assert!(config_child.success(), "rg config child failed");
}

fn write_fake_rg(directory: &std::path::Path, args_path: &std::path::Path) {
    let path = directory.join("rg");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  printf 'ripgrep 15.2.0\\n'\n  exit 0\nfi\nprintf '%s' \"$*\" > '{}'\nsearched=\"\"\nfor arg in \"$@\"; do searched=\"$arg\"; done\nprintf '{{\"type\":\"match\",\"data\":{{\"path\":{{\"text\":\"%s\"}},\"lines\":{{\"text\":\"match\\\\n\"}},\"line_number\":1}}}}\\n' \"$searched\"\n",
        args_path.display()
    );
    executable_script::write_executable_script(&path, &script);
}

fn run_fake_rg() {
    let bin = std::path::PathBuf::from(std::env::var(DIR_VAR).expect("bin dir"));
    let temp = tempfile::tempdir().expect("temp dir");
    let args_path = temp.path().join("args.txt");
    let searched = temp.path().join("searched.txt");
    std::fs::write(&searched, "match\n").expect("searched file");
    write_fake_rg(&bin, &args_path);

    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let tool = GrepTool::new(temp.path().to_str().expect("utf-8 temp path"));
    let result = runtime
        .block_on(tool.execute(
            "grep-argv".to_owned(),
            json!({"pattern": "match", "path": searched.to_str().expect("utf-8 test path")}),
            None,
            Arc::new(|_result| Ok(())),
            None,
        ))
        .expect("grep result");
    let parts = result
        .content
        .iter()
        .filter_map(|entry| match entry {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>();
    let text = JsString::join(&parts, "\n");
    assert!(text.contains("searched.txt:1: match"), "{text:?}");
    let args = std::fs::read_to_string(&args_path).expect("args file");
    assert!(args.contains("--max-columns 10240"), "{args}");
    assert!(args.contains("--no-config"), "{args}");
    assert!(args.contains("--no-require-git"), "{args}");
    assert!(args.contains("--json"), "{args}");
    assert!(args.contains("--hidden"), "{args}");
    let result = grep_result(
        &tool,
        json!({"pattern":"match","path":searched.to_str().unwrap(),"context":1e20}),
    );
    assert_eq!(grep_text(&result), "searched.txt:1: match");
    let args = std::fs::read_to_string(&args_path).unwrap();
    assert!(args.contains("--context 9007199254740991"), "{args}");
    grep_protocol_fixture(&bin, &temp);
    grep_keeps_errors_on_limit_stop(&bin, &temp);
    grep_abort_running_process(&bin, &temp);
}

fn run_missing_rg() {
    let temp = tempfile::tempdir().expect("temp dir");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let tool = GrepTool::new(temp.path().to_str().expect("utf-8 temp path"));
    let error = runtime
        .block_on(tool.execute(
            "grep-missing".to_owned(),
            json!({"pattern": "match"}),
            None,
            Arc::new(|_result| Ok(())),
            None,
        ))
        .expect_err("missing rg");
    assert_eq!(error.message, "ripgrep (rg) is not available on PATH");
    let worker = run_grep_worker(temp.path(), json!({"pattern": "match"}));
    assert_eq!(worker.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(worker.stderr).unwrap(),
        error.message.to_utf8().unwrap()
    );
}

fn run_config_is_ignored() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("fixture.txt");
    std::fs::write(&file, "aXb\na.b\n").expect("fixture");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let tool = GrepTool::new(temp.path().to_str().expect("utf-8 temp path"));
    let result = runtime
        .block_on(tool.execute(
            "grep-config".to_owned(),
            json!({"pattern": "a.b", "path": file.to_str().expect("utf-8 fixture path")}),
            None,
            Arc::new(|_result| Ok(())),
            None,
        ))
        .expect("grep result");
    let parts = result
        .content
        .iter()
        .filter_map(|entry| match entry {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>();
    let text = JsString::join(parts, "\n");
    assert_eq!(text, "fixture.txt:1: aXb\n  :2: a.b");
}

#[test]
fn grep_globs_distinguish_explicit_files_and_directories() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(temp.path().join("src/nested")).expect("test directories");
    std::fs::write(temp.path().join("src/main.ts"), "needle\n").expect("main file");
    std::fs::write(temp.path().join("src/nested/skip.ts"), "needle\n").expect("nested file");
    let tool = GrepTool::new(temp.path().to_str().expect("utf-8 test path"));
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let cases = [
        ("src", "nested/*.ts", "nested/skip.ts:1: needle"),
        ("src", "!nested/*.ts", "main.ts:1: needle"),
        ("src/main.ts", "!lib/*.ts", "main.ts:1: needle"),
        ("src/main.ts", "!*.ts", "main.ts:1: needle"),
        ("src/main.ts", "*.js", "main.ts:1: needle"),
        ("src/main.ts", "lib/*.ts", "main.ts:1: needle"),
        ("src/main.ts", "!src/*.ts", "No matches found"),
    ];
    for (path, glob, expected) in cases {
        let result = runtime
            .block_on(tool.execute(
                "grep-glob".to_owned(),
                json!({"pattern": "needle", "path": path, "glob": glob}),
                None,
                Arc::new(|_result| Ok(())),
                None,
            ))
            .expect("grep result");
        assert_eq!(
            json!(result.content),
            json!([{"type": "text", "text": expected}]),
            "path {path:?}, glob {glob:?}"
        );
        assert!(result.details.is_none(), "path {path:?}, glob {glob:?}");
    }
}

/// ripgrep type definitions split on `:`, so a filename glob containing a colon used to fail
/// with `rg: invalid definition`. It must match exactly that file name.
#[test]
fn grep_glob_with_a_colon_matches_the_exact_file_name() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(temp.path().join("dir/sub")).expect("test directories");
    std::fs::write(temp.path().join("dir/has:colon.txt"), "needle\n").expect("colon file");
    std::fs::write(temp.path().join("dir/sub/has:colon.txt"), "needle\n").expect("nested colon file");
    std::fs::write(temp.path().join("dir/hasXcolon.txt"), "needle\n").expect("wildcard decoy");
    std::fs::write(temp.path().join("dir/has?colon.txt"), "needle\n").expect("bracket decoy");
    std::fs::write(temp.path().join("dir/normal.txt"), "needle\n").expect("other file");
    let tool = GrepTool::new(temp.path().to_str().expect("utf-8 test path"));
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    for glob in ["has:colon.txt", "has\\:colon.txt", "*:colon.txt", "has[:]colon.txt"] {
        let result = runtime
            .block_on(tool.execute(
                "grep-glob-colon".to_owned(),
                json!({"pattern": "needle", "path": "dir", "glob": glob}),
                None,
                Arc::new(|_result| Ok(())),
                None,
            ))
            .expect("grep result");
        let text = result
            .content
            .iter()
            .filter_map(|entry| match entry {
                pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.to_utf8_lossy()),
                pi_ai::types::TextOrImageContent::Image(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            ["has:colon.txt:1: needle", "sub/has:colon.txt:1: needle"],
            "glob {glob:?}"
        );
    }
}

fn grep_result(tool: &GrepTool, args: json::JsValue) -> pi_agent_core::agent::AgentToolResult {
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(tool.execute("grep-fixture".into(), args, None, Arc::new(|_| Ok(())), None))
        .unwrap()
}

fn grep_text(result: &pi_agent_core::agent::AgentToolResult) -> JsString {
    match &result.content[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.clone(),
        _ => panic!("expected text result"),
    }
}

fn run_grep_worker(workspace: &std::path::Path, mut args: json::JsValue) -> std::process::Output {
    args.as_object_mut()
        .unwrap()
        .insert("workspace".into(), json!(workspace.to_str().unwrap()));
    std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .current_dir(workspace)
        .args(["--internal-bwrap-fs-worker", "grep", &json::stringify_lossless(&args)])
        .output()
        .unwrap()
}

fn grep_worker_result(workspace: &std::path::Path, args: json::JsValue) -> json::JsValue {
    let output = run_grep_worker(workspace, args);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    json::parse_lossless(std::str::from_utf8(&output.stdout).unwrap()).unwrap()
}

#[test]
fn grep_finds_nul_bytes_in_a_binary_file() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("mesh.unit"), b"first\nid\x01\0\0\xffend\n").unwrap();
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    for pattern in [r"(?-u)id\x01\x00\x00\xFF", r"id\x01\x{0}\x{00}", r"id\x01\u0000"] {
        let result = grep_result(&tool, json!({"pattern": pattern, "path": "mesh.unit"}));
        let text = grep_text(&result).to_utf8_lossy();
        assert!(text.starts_with("mesh.unit:2: id\u{1}"), "{pattern}: {text}");
    }
    let absent = grep_result(&tool, json!({"pattern": r"id\x02\x00", "path": "mesh.unit"}));
    assert_eq!(grep_text(&absent), "No matches found");
}

#[test]
fn grep_groups_consecutive_results_for_each_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir(root.join("src")).unwrap();
    for path in ["src/main.rs", "src/lib.rs"] {
        std::fs::write(root.join(path), "before\nhit one\nhit two\nafter\n").unwrap();
    }
    let tool = GrepTool::new(root.to_str().unwrap());
    let result = grep_result(&tool, json!({"pattern":"hit","context":1}));
    let text = grep_text(&result).to_utf8().unwrap();
    let group = |path| format!("{path}-1- before\n  :2: hit one\n  :3: hit two\n  -4- after");
    let main = group("src/main.rs");
    let lib = group("src/lib.rs");
    // ripgrep can return either file first, but each group keeps the same line order.
    assert!(
        text == format!("{main}\n{lib}") || text == format!("{lib}\n{main}"),
        "{text}"
    );
}

#[test]
fn sandboxed_grep_matches_local_ripgrep() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let tool = GrepTool::new(root.to_str().unwrap());
    std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(root.join("ignored.txt"), "hit ignored\n").unwrap();
    std::fs::write(root.join("other.md"), "hit excluded\n").unwrap();
    std::fs::write(root.join("binary.txt"), b"\0hit binary\n").unwrap();
    std::fs::write(root.join("first.txt"), "before\nHIT one\nafter\nhit two\n").unwrap();
    let args = json!({"pattern":"hit", "ignoreCase":true, "glob":"*.txt", "context":1, "limit":1});
    let local = grep_result(&tool, args.clone());
    let worker = grep_worker_result(root, args);
    assert_eq!(worker["text"].as_string(), Some(&grep_text(&local)));
    assert_eq!(worker.get("details"), local.details.as_ref());
    assert!(grep_text(&local).starts_with("first.txt-1- before\n  :2: HIT one\n  -3- after\n\n[1 matches"));

    check_grep_limit_across_files(root, &tool);
}

fn check_grep_limit_across_files(root: &std::path::Path, tool: &GrepTool) {
    std::fs::write(root.join("second.txt"), "hit three\n").unwrap();
    let args = json!({"pattern":"hit", "literal":true, "glob":"*.txt", "limit":2});
    let local = grep_result(tool, args.clone());
    let worker = grep_worker_result(root, args.clone());
    // Parallel rg searches can return the two files in either order.
    let mut actual = worker["text"].as_string().unwrap().split('\n').collect::<Vec<_>>();
    let mut expected = grep_text(&local).split('\n').collect::<Vec<_>>();
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected);
    assert_eq!(actual, ["first.txt:4: hit two", "second.txt:1: hit three"]);
    assert!(worker.get("details").is_none());

    std::fs::write(root.join("third.txt"), "hit four\n").unwrap();
    let limited = grep_worker_result(root, args.clone());
    let text = limited["text"].as_string().unwrap().to_utf8().unwrap();
    let (matches, notice) = text.split_once("\n\n").unwrap();
    assert_eq!(matches.lines().count(), 2);
    assert_eq!(
        notice,
        "[2 matches limit reached. Use limit=4 for more, or refine pattern]"
    );
    assert_eq!(limited.get("details"), grep_result(tool, args).details.as_ref());
}

#[cfg(unix)]
#[test]
fn sandboxed_grep_skips_external_symlinks_and_rejects_named_links() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let outside = temp.path().join("outside");
    std::fs::write(&outside, "needle outside\n").unwrap();
    std::os::unix::fs::symlink(outside, workspace.join("link")).unwrap();
    std::fs::write(workspace.join("inside"), "needle inside\n").unwrap();
    let result = grep_worker_result(&workspace, json!({"pattern":"needle"}));
    assert_eq!(result["text"].as_string().unwrap(), "inside:1: needle inside");
    let named = run_grep_worker(&workspace, json!({"pattern":"needle", "path":"link"}));
    assert_eq!(named.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&named.stderr).contains("symlink escapes workspace"));
}

#[test]
fn grep_fractional_limits_and_trailing_context() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("a.txt");
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    std::fs::write(&file, "hit one\nhit two\nthree\n").unwrap();
    let args = json!({"pattern":"hit","path":"a.txt","limit":1.9,"context":1.9});
    let result = grep_result(&tool, args.clone());
    assert_eq!(grep_text(&result), "a.txt:1: hit one\n  -2- hit two");
    assert_eq!(result.details, None);
    std::fs::write(&file, "hit one\nhit two\nthree\nhit four\n").unwrap();
    let result = grep_result(&tool, args);
    assert_eq!(
        grep_text(&result),
        "a.txt:1: hit one\n  -2- hit two\n\n[1 matches limit reached. Use limit=2 for more, or refine pattern]"
    );
    assert_eq!(result.details, Some(json!({"matchLimitReached":1})));
    let result = grep_result(&tool, json!({"pattern":"hit","path":"a.txt","limit":0,"context":-3}));
    assert_eq!(
        grep_text(&result),
        "a.txt:1: hit one\n\n[1 matches limit reached. Use limit=2 for more, or refine pattern]"
    );
    std::fs::write(&file, "hit\n".repeat(101)).unwrap();
    let result = grep_result(&tool, json!({"pattern":"hit","path":"a.txt"}));
    let expected = (1..=100)
        .map(|n| {
            let label = if n == 1 { "a.txt" } else { "  " };
            format!("{label}:{n}: hit")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        grep_text(&result),
        format!("{expected}\n\n[100 matches limit reached. Use limit=200 for more, or refine pattern]")
    );
    for limit in [f64::INFINITY, f64::NAN] {
        let mut args = json!({"pattern":"hit","path":"a.txt"});
        args.as_object_mut()
            .unwrap()
            .insert("limit".into(), json::JsValue::Number(limit));
        let result = grep_result(&tool, args);
        assert_eq!(grep_text(&result), format!("{expected}\n  :101: hit"));
        assert_eq!(result.details, None);
    }
}

#[test]
fn grep_preserves_literal_backslash_and_normalizes_crlf_and_bare_cr() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("a\\b.txt"), "first\r\nhit\rbare\r\nhit again\n").unwrap();
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    let result = grep_result(&tool, json!({"pattern":"hit"}));
    assert_eq!(grep_text(&result), "a\\b.txt:2: hitbare\n  :3: hit again");
}

#[test]
fn grep_caps_long_lines_and_total_output() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("a.txt");
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    std::fs::write(&file, format!("{}\n", "x".repeat(501))).unwrap();
    let args = json!({"pattern":"x","path":"a.txt","limit":200});
    let result = grep_result(&tool, args.clone());
    assert_eq!(
        grep_text(&result),
        format!(
            "a.txt:1: {}... [truncated]\n\n[Some lines truncated to 500 chars. Use read tool to see full lines]",
            "x".repeat(500)
        )
    );
    assert_eq!(result.details, Some(json!({"linesTruncated":true})));
    std::fs::write(&file, format!("{}\n", "x".repeat(501)).repeat(150)).unwrap();
    let result = grep_result(&tool, args);
    let text = grep_text(&result);
    let details = result.details.unwrap();
    assert_eq!(details["linesTruncated"], json!(true));
    assert_eq!(details["truncation"]["truncatedBy"], json!("bytes"));
    let expected = (1..=19)
        .map(|n| {
            let label = if n == 1 { "a.txt" } else { "  " };
            format!("{label}:{n}: {}... [truncated]", "x".repeat(500))
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        text,
        format!(
            "{expected}\n\n[10.0KB limit reached. Some lines truncated to 500 chars. Use read tool to see full lines]"
        )
    );
}

#[test]
fn grep_shows_late_literal_and_regex_matches_with_context() {
    let temp = tempfile::tempdir().unwrap();
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    let early = format!("{}head terminate", "é😀".repeat(162)); // Exactly 500 UTF-16 units.
    let late = format!(
        "{}{} left terminate right {}",
        "😀".repeat(260),
        "\r".repeat(64),
        "😀".repeat(260)
    );
    std::fs::write(
        temp.path().join("a.txt"),
        format!("{early} {}terminate\r\n{late}\r\nthird terminate\n", "a".repeat(100)),
    )
    .unwrap();

    for (pattern, literal) in [("terminate", true), ("term[a-z]+", false)] {
        let result = grep_result(&tool, json!({"pattern":pattern,"literal":literal,"path":"a.txt"}));
        let text = grep_text(&result).to_utf8().unwrap();
        let (matches, notice) = text.split_once("\n\n").unwrap();
        let mut lines = matches.lines();
        assert_eq!(lines.next().unwrap(), format!("a.txt:1: {early}... [truncated]"));
        let excerpt = grep_line_excerpt(lines.next().unwrap(), "  :2: ");
        assert!(excerpt.contains(" left terminate right "), "{excerpt}");
        assert!(excerpt.starts_with('😀') && excerpt.ends_with('😀'), "{excerpt}");
        assert!(!excerpt.contains('\r'));
        assert_eq!(lines.next().unwrap(), "  :3: third terminate");
        assert_eq!(lines.next(), None);
        assert_eq!(
            notice,
            "[Some lines truncated to 500 chars. Use read tool to see full lines]"
        );
        assert_eq!(result.details, Some(json!({"linesTruncated":true})));
    }

    let limited = grep_result(&tool, json!({"pattern":"terminate","limit":1,"context":1}));
    let text = grep_text(&limited).to_utf8().unwrap();
    let excerpt = grep_line_excerpt(text.lines().nth(1).unwrap(), "  -2- ");
    assert_eq!(excerpt, "😀".repeat(250));
    assert_eq!(
        limited.details,
        Some(json!({"matchLimitReached":1,"linesTruncated":true}))
    );
}

#[test]
fn grep_shows_late_matches_in_omitted_and_non_utf8_lines() {
    let temp = tempfile::tempdir().unwrap();
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    let mut input = format!("{} omitted terminate end\n", "λ".repeat(6000)).into_bytes();
    input.extend([0xff; 700]);
    input.extend_from_slice(b" invalid terminate end\n");
    input.extend([0xff; 11_000]);
    input.extend_from_slice(b" omitted invalid terminate end\r\n");
    std::fs::write(temp.path().join("a.txt"), input).unwrap();
    let result = grep_result(&tool, json!({"pattern":"terminate","literal":true}));
    let text = grep_text(&result).to_utf8().unwrap();
    let mut lines = text.lines();
    assert!(grep_line_excerpt(lines.next().unwrap(), "a.txt:1: ").ends_with(" omitted terminate end"));
    assert!(grep_line_excerpt(lines.next().unwrap(), "  :2: ").ends_with(" invalid terminate end"));
    assert!(grep_line_excerpt(lines.next().unwrap(), "  :3: ").ends_with(" omitted invalid terminate end"));
    assert_eq!(result.details, Some(json!({"linesTruncated":true})));
}

#[test]
fn grep_shows_matches_in_omitted_lines_with_a_bom() {
    let temp = tempfile::tempdir().unwrap();
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    let early = format!("{}terminate", "x".repeat(491)); // Match ends at UTF-16 unit 500.
    let late_end = " near 😀 terminate end";
    let input = format!(
        "{early}{}\r\n{}{}\r\n",
        "y".repeat(11_000),
        "λ".repeat(11_000),
        late_end
    );
    for (name, bom, encode_unit) in [
        (
            "utf16le",
            b"\xff\xfe".as_slice(),
            Some(u16::to_le_bytes as fn(u16) -> [u8; 2]),
        ),
        ("utf16be", b"\xfe\xff".as_slice(), Some(u16::to_be_bytes)),
        ("utf8", b"\xef\xbb\xbf".as_slice(), None),
    ] {
        let mut bytes = bom.to_vec();
        if let Some(encode_unit) = encode_unit {
            bytes.extend(input.encode_utf16().flat_map(encode_unit));
        } else {
            bytes.extend_from_slice(input.as_bytes());
        }
        std::fs::write(temp.path().join(name), bytes).unwrap();
        let result = grep_result(&tool, json!({"pattern":"terminate","literal":true,"path":name}));
        let text = grep_text(&result).to_utf8().unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap(), format!("{name}:1: {early}... [truncated]"));
        let excerpt = grep_line_excerpt(lines.next().unwrap(), "  :2: ");
        assert!(excerpt.ends_with(late_end), "{name}: {excerpt}");
        assert_eq!(result.details, Some(json!({"linesTruncated":true})));
    }
}

#[test]
fn grep_keeps_the_start_of_a_match_wider_than_the_excerpt() {
    let temp = tempfile::tempdir().unwrap();
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    let line = format!("{}[{}]", "a".repeat(499), "b".repeat(600));
    std::fs::write(temp.path().join("a.txt"), line).unwrap();
    let result = grep_result(&tool, json!({"pattern":r"\[b+\]"}));
    let text = grep_text(&result).to_utf8().unwrap();
    let excerpt = grep_line_excerpt(text.lines().next().unwrap(), "a.txt:1: ");
    assert_eq!(excerpt, format!("[{}", "b".repeat(499)));
}

fn grep_line_excerpt<'a>(line: &'a str, label: &str) -> &'a str {
    let excerpt = line
        .strip_prefix(label)
        .unwrap()
        .strip_suffix("... [truncated]")
        .unwrap();
    assert!(excerpt.encode_utf16().count() <= 500, "{excerpt}");
    excerpt
}

fn grep_protocol_fixture(bin: &std::path::Path, temp: &tempfile::TempDir) {
    use pi_ai::request::BoxFuture;
    use pi_coding_agent::core::tools::grep::{GrepOperations, GrepText, GrepToolOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Reads(AtomicUsize);
    impl GrepOperations for Reads {
        fn is_directory<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
            Box::pin(async { Ok(true) })
        }
        fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<GrepText>> {
            Box::pin(async {
                let read = self.0.fetch_add(1, Ordering::SeqCst);
                Ok(GrepText::Text(
                    format!("first\nsecond\nthird-{read}\nfourth-{read}\n").into(),
                ))
            })
        }
    }
    let path = temp.path().join("a.txt");
    let path = path.to_str().unwrap();
    let path_bytes = pi_js_compat::base64::buffer_to_base64(path.as_bytes());
    let events = [
        json!({"type":"context","data":{"path":{"text":path,"bytes":"d3Jvbmc="},"line_number":1,"lines":{"text":"first from rg\n","bytes":"d3Jvbmc="}}}),
        json!({"type":"match","data":{"path":{"bytes":path_bytes},"line_number":2,"lines":{"bytes":"bmVlZGxlCg=="}}}),
        json!({"type":"context","data":{"path":{"text":path},"line_number":3}}),
        json!({"type":"match","data":{"path":{"text":path},"line_number":4,"lines":{}}}),
    ];
    let wire = events
        .iter()
        .map(json::stringify_lossless)
        .collect::<Vec<_>>()
        .join("\n");
    let error = format!("{}{}", "z".repeat(20), "🦀".repeat(80));
    executable_script::write_executable_script(
        &bin.join("rg"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then exit 0; fi\nprintf '%s\\n' '{wire}'\nprintf '%s\\n' '{error}' 'second error' >&2\nexit 2\n"
        ),
    );
    let reads = Arc::new(Reads::default());
    let tool = GrepTool::with_options(
        temp.path().to_str().unwrap(),
        GrepToolOptions {
            operations: Some(reads.clone()),
        },
    );
    let result = grep_result(&tool, json!({"pattern":"needle","context":1}));
    assert_eq!(
        grep_text(&result),
        format!(
            "a.txt-1- first from rg\n  :2: needle\n  -3- third-0\n  :4: fourth-0\n\n[Some paths could not be searched: ...{} (and 1 more)]",
            "🦀".repeat(80)
        )
    );
    assert_eq!(reads.0.load(Ordering::SeqCst), 1);
}

fn grep_keeps_errors_on_limit_stop(bin: &std::path::Path, temp: &tempfile::TempDir) {
    let path = temp.path().join("limit.txt");
    let events = [1, 2].map(|n| json!({"type":"match","data":{"path":{"text":path.to_str().unwrap()},"line_number":n,"lines":{"text":"hit\n"}}}));
    let wire = events
        .iter()
        .map(json::stringify_lossless)
        .collect::<Vec<_>>()
        .join("\n");
    executable_script::write_executable_script(
        &bin.join("rg"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then exit 0; fi\nprintf '%s\\n' 'locked: Permission denied' >&2\nprintf '%s\\n' '{wire}'\nexec sleep 30\n"
        ),
    );
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    let result = grep_result(&tool, json!({"pattern":"hit","limit":1}));
    assert_eq!(
        grep_text(&result),
        "limit.txt:1: hit\n\n[1 matches limit reached. Use limit=2 for more, or refine pattern. Some paths could not be searched: locked: Permission denied]"
    );
}

fn grep_abort_running_process(bin: &std::path::Path, temp: &tempfile::TempDir) {
    use pi_js_compat::abort::AbortController;
    use std::time::Duration;
    let ready = temp.path().join("rg-ready");
    executable_script::write_executable_script(
        &bin.join("rg"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then exit 0; fi\ntouch '{}'\nexec sleep 30\n",
            ready.display()
        ),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let controller = AbortController::new();
        let mut task = tokio::spawn(GrepTool::new(temp.path().to_str().unwrap()).execute(
            "abort".into(),
            json!({"pattern":"x"}),
            Some(controller.signal()),
            Arc::new(|_| Ok(())),
            None,
        ));
        // Hang guard only; a grep that ends before rg starts reports its own result.
        let started = async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            () = started => {}
            finished = &mut task => panic!("grep ended before rg started: {:?}", finished.map(|result| result.map(|_| ()))),
            () = tokio::time::sleep(Duration::from_secs(30)) => panic!("fake rg did not start within 30 s"),
        }
        controller.abort(None);
        let error = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.message, "Operation aborted");
    });
}

/// An abort that arrives before rg starts was lost, and the search ran to its end.
#[tokio::test]
async fn grep_reports_an_abort_that_arrives_while_it_checks_the_path() {
    use pi_ai::request::BoxFuture;
    use pi_coding_agent::core::tools::grep::{GrepOperations, GrepText, GrepToolOptions};
    use pi_js_compat::abort::AbortController;
    struct AbortDuringPathCheck(AbortController);
    impl GrepOperations for AbortDuringPathCheck {
        fn is_directory<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
            self.0.abort(None);
            Box::pin(async { Ok(true) })
        }
        fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<GrepText>> {
            Box::pin(async { Ok(GrepText::Text("hit\n".into())) })
        }
    }
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("a.txt"), "hit\n").unwrap();
    let controller = AbortController::new();
    let signal = controller.signal();
    let tool = GrepTool::with_options(
        temp.path().to_str().unwrap(),
        GrepToolOptions {
            operations: Some(Arc::new(AbortDuringPathCheck(controller))),
        },
    );
    let error = tool
        .execute(
            "abort".into(),
            json!({"pattern":"hit"}),
            Some(signal),
            Arc::new(|_| Ok(())),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.message, "Operation aborted");
}

#[test]
fn grep_invalid_pattern_errors_and_renderer_shows_only_errors() {
    use pi_ai::types::{TextContent, TextOrImageContent};
    use pi_coding_agent::core::extensions::types::{ToolRenderContext, ToolRenderResultOptions, ToolRenderState};
    use pi_coding_agent::core::tools::grep::render_result;
    use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme};
    use pi_coding_agent::utils::ansi::strip_ansi;
    let temp = tempfile::tempdir().unwrap();
    let tool = GrepTool::new(temp.path().to_str().unwrap());
    let error = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(tool.execute(
            "invalid".into(),
            json!({"pattern":"["}),
            None,
            Arc::new(|_| Ok(())),
            None,
        ))
        .unwrap_err();
    assert!(
        error.message.contains("error: unclosed character class"),
        "{:?}",
        error.message
    );
    let colors = REQUIRED_COLORS
        .iter()
        .map(|key| (JsString::from(*key), ColorValue::Text("#abcdef".into())))
        .collect::<Vec<_>>();
    let theme = Arc::new(Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).unwrap());
    pi_coding_agent::modes::interactive::theme::set_theme_instance(theme.clone());
    let mut context = ToolRenderContext {
        args: json!({}),
        tool_call_id: "render".into(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: temp.path().to_str().unwrap().into(),
        execution_started: true,
        args_complete: true,
        is_partial: false,
        expanded: false,
        show_images: false,
        is_error: false,
    };
    let result = pi_agent_core::agent::AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(
            (1..=16).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n"),
        ))],
        details: Some(json!({"matchLimitReached":2,"linesTruncated":true})),
        is_error: None,
        terminate: None,
    };
    let options = ToolRenderResultOptions {
        expanded: false,
        is_partial: false,
    };
    let component = render_result(&result, &options, &theme, &context).unwrap();
    assert!(
        component
            .borrow_mut()
            .render(100)
            .iter()
            .all(|line| strip_ansi(line).trim().is_empty())
    );
    context.is_error = true;
    let component = render_result(&result, &options, &theme, &context).unwrap();
    let lines = component
        .borrow_mut()
        .render(100)
        .iter()
        .map(|line| strip_ansi(line).trim_end())
        .collect::<Vec<_>>();
    assert!(lines.contains(&JsString::from("line 15")));
    assert!(!lines.contains(&JsString::from("line 16")));
    assert!(
        lines
            .iter()
            .any(|line| line.contains("... (1 more lines,") && line.contains("to expand")),
        "{lines:?}"
    );
    assert!(lines.contains(&JsString::from("[Truncated: 2 matches limit, some lines truncated]")));
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let component = render_result(&result, &options, &theme, &context).unwrap();
    let lines = component
        .borrow_mut()
        .render(100)
        .iter()
        .map(|line| strip_ansi(line).trim_end())
        .collect::<Vec<_>>();
    assert!(lines.contains(&JsString::from("line 16")));
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
