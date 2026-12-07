use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::ls::LsTool;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

use crate::shared_executable_script as executable_script;

const MODE_VAR: &str = "PI_LS_RTK_MODE";
const DIR_VAR: &str = "PI_LS_RTK_DIR";

fn execute(tool: &LsTool, params: JsValue) -> Result<AgentToolResult, JsString> {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute("call".to_owned(), params, None, Arc::new(|_result| Ok(())), None))
        .map_err(|error| error.message)
}

fn text(result: &AgentToolResult) -> JsString {
    JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    )
}

fn fake_rtk(directory: &std::path::Path, body: &str) {
    let path = directory.join("rtk");
    executable_script::write_executable_script(&path, &format!("#!/bin/sh\n{body}\n"));
}

#[test]
fn rtk_fast_path_limit_errors_and_fallback() {
    match std::env::var(MODE_VAR).as_deref() {
        Ok("rtk") => run_rtk_cases(),
        Ok("fallback") => run_fallback_case(),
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

    let rtk = std::process::Command::new(&executable)
        .args(["--exact", "rtk_fast_path_limit_errors_and_fallback", "--nocapture"])
        .env(MODE_VAR, "rtk")
        .env(DIR_VAR, &bin)
        .env("PATH", format!("{}:{original_path}", bin.display()))
        .status()
        .expect("rtk child");
    assert!(rtk.success(), "rtk child failed");

    let fallback = std::process::Command::new(&executable)
        .args(["--exact", "rtk_fast_path_limit_errors_and_fallback", "--nocapture"])
        .env(MODE_VAR, "fallback")
        .env(DIR_VAR, &empty)
        .env("PATH", empty.display().to_string())
        .status()
        .expect("fallback child");
    assert!(fallback.success(), "fallback child failed");
}

fn run_rtk_cases() {
    let bin = std::path::PathBuf::from(std::env::var(DIR_VAR).expect("rtk dir"));
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = LsTool::new(temp.path().to_str().expect("utf-8 temp path"));

    fake_rtk(&bin, "printf 'alpha.txt\\nbeta/\\n'");
    let result = execute(&tool, json!({})).expect("rtk result");
    assert_eq!(text(&result), "alpha.txt\nbeta/");

    let result = execute(&tool, json!({"limit": 1})).expect("rtk limit result");
    assert_eq!(
        text(&result),
        "alpha.txt\n\n[1 entries limit reached. Use limit=2 for more]"
    );

    for (script, expected) in [
        ("printf '  alpha\\n\\nbeta\u{feff}'", "  alpha\nbeta"),
        ("printf 'alpha\\nbeta\\n'; printf 'diagnostic' >&2", "alpha\nbeta"),
        ("printf ' \\t\\n\u{feff}'; printf 'diagnostic' >&2", "(empty directory)"),
    ] {
        fake_rtk(&bin, script);
        assert_eq!(text(&execute(&tool, json!({})).unwrap()), expected);
    }

    for (script, expected) in [
        ("exit 3", "Command failed: rtk ls list\n"),
        ("printf ' fallback \\n'; printf ' \\n\u{feff}' >&2; exit 3", "fallback"),
        ("printf '\u{85}'; exit 3", "\u{85}"),
        (
            "printf ' ignored \\n'; printf ' diagnostic \\n' >&2; exit 3",
            "diagnostic",
        ),
        ("printf ' out \\n'; printf '\\n' >&2; exit 3", "out"),
    ] {
        fake_rtk(&bin, script);
        assert_eq!(execute(&tool, json!({"path":"list"})).unwrap_err(), expected);
    }

    let entries = (0..120)
        .map(|index| format!("{index:03}-{}\n", "x".repeat(200)))
        .collect::<String>();
    fake_rtk(&bin, &format!("printf '%s' '{entries}'"));
    let result = execute(&tool, json!({"limit":1})).unwrap();
    assert_eq!(
        text(&result),
        format!(
            "000-{}\n\n[1 entries limit reached. Use limit=2 for more]",
            "x".repeat(200)
        )
    );
}

#[test]
fn normalizes_numeric_limits_for_local_and_rtk_listings() {
    if let Ok(mode @ ("numeric-local" | "numeric-rtk")) = std::env::var(MODE_VAR).as_deref() {
        assert_numeric_listings(mode == "numeric-rtk");
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let empty = temp.path().join("empty");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&empty).unwrap();
    fake_rtk(&bin, &format!("printf '%s\\n' '{}'", numbered_entries(501)));
    let outputs = [("numeric-local", empty), ("numeric-rtk", bin)].map(|(mode, path)| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "normalizes_numeric_limits_for_local_and_rtk_listings",
                "--nocapture",
            ])
            .env(MODE_VAR, mode)
            .env("PATH", path)
            .output()
            .unwrap()
    });
    let [local, rtk] = outputs;
    assert!(
        local.status.success() && rtk.status.success(),
        "local: {}\nRTK: {}",
        String::from_utf8_lossy(&local.stderr),
        String::from_utf8_lossy(&rtk.stderr),
    );
}

fn numbered_entries(count: usize) -> String {
    (0..count)
        .map(|index| format!("e{index:03}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_numeric_listings(rtk: bool) {
    let directory = tempfile::tempdir().unwrap();
    if !rtk {
        for name in numbered_entries(501).lines() {
            std::fs::write(directory.path().join(name), "").unwrap();
        }
    }
    let tool = LsTool::new(directory.path().to_str().unwrap());
    let default_output = numbered_entries(500) + "\n\n[500 entries limit reached. Use limit=1000 for more]";
    let single = "e000\n\n[1 entries limit reached. Use limit=2 for more]";
    let two = "e000\ne001\n\n[2 entries limit reached. Use limit=4 for more]";
    let all = numbered_entries(501);
    let nan_output = if rtk { "(empty directory)" } else { &all };
    let number = |limit| {
        let mut params = json!({});
        params
            .as_object_mut()
            .unwrap()
            .insert("limit".into(), JsValue::Number(limit));
        params
    };
    for (params, expected, details) in [
        (
            json!({}),
            default_output.as_str(),
            Some(json!({"entryLimitReached":500})),
        ),
        (
            json!({"limit":null}),
            &default_output,
            Some(json!({"entryLimitReached":500})),
        ),
        (json!({"limit":0}), single, Some(json!({"entryLimitReached":1}))),
        (json!({"limit":-4}), single, Some(json!({"entryLimitReached":1}))),
        (json!({"limit":2.9}), two, Some(json!({"entryLimitReached":2}))),
        (number(f64::NEG_INFINITY), single, Some(json!({"entryLimitReached":1}))),
        (json!({"limit":501}), all.as_str(), None),
        (number(f64::INFINITY), &all, None),
        (number(f64::NAN), nan_output, None),
    ] {
        let result = execute(&tool, params.clone()).unwrap();
        assert_eq!(text(&result).to_utf8_lossy(), expected, "{params:?}");
        assert_eq!(result.details, details, "{params:?}");
    }
}

#[test]
fn reports_an_rtk_nul_argument_before_a_nul_working_directory() {
    let tool = LsTool::new("bad\0cwd");
    assert_eq!(
        execute(&tool, json!({"path":"bad\0entry"})).unwrap_err(),
        "The argument 'args[1]' must be a string without null bytes. Received 'bad\\x00entry'"
    );
    assert_eq!(
        execute(&tool, json!({"path":"valid"})).unwrap_err(),
        "The property 'options.cwd' must be a string, Uint8Array, or URL without null bytes. Received 'bad\\x00cwd'"
    );
}

fn run_fallback_case() {
    let temp = tempfile::tempdir().expect("temp dir");
    let empty = std::path::PathBuf::from(std::env::var(DIR_VAR).expect("empty dir"));
    std::fs::create_dir(temp.path().join("sub")).expect("sub dir");
    std::fs::write(temp.path().join("real.txt"), "x").expect("real file");
    let tool = LsTool::new(temp.path().to_str().expect("utf-8 temp path"));
    let result = execute(&tool, json!({})).expect("fallback result");
    assert_eq!(text(&result), "real.txt\nsub/");
    assert!(empty.is_dir());
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
