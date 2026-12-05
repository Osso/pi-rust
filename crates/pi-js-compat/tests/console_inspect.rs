use crate::shared_oracle_0 as oracle;
use pi_js_compat::{
    js_json::{JsObject, JsString, JsValue},
    node_fs::inspect_console_value_with_colors,
    node_tty::{color_depth, should_colorize},
};
use std::collections::BTreeMap;
use std::process::{Command, Stdio};

fn spawn_inspect_oracle() -> oracle::TsOracle {
    oracle::TsOracle::spawn(
        "node-inspect-console-oracle.ts",
        "packages/coding-agent/examples/sdk/02-custom-model.ts",
    )
}

fn console_values() -> Vec<JsValue> {
    vec![
        JsValue::Null,
        JsValue::Bool(true),
        JsValue::Number(123.5),
        JsValue::String(JsString::from_utf16(vec![39, 34, 96, 10, 0xd800, 0xdc00, 0xdc00, 27])),
        pi_js_compat::js_json!([]),
        pi_js_compat::js_json!({}),
        pi_js_compat::js_json!(["browser-local", "search-local", "my-skill"]),
        pi_js_compat::js_json!(["a", "bb", "ccc", "dddd", "eeeee", "ffffff", "ggggggg", "h"]),
        pi_js_compat::js_json!([1, 20, 300, 4000, 5, 60, 700, 8000]),
        pi_js_compat::js_json!(["日本", "日本語", "😀", "λ", "é", "z", "中", "long name"]),
        pi_js_compat::js_json!([{"type":"warning","message":"short","path":"/fixture/SKILL.md","sourceInfo":{"source":"sdk","scope":"temporary","locator":{"path":"/deep","tags":[]}}}]),
        pi_js_compat::js_json!({"quoted key":"value","$tag":true,"nested":{"deeper":{"empty":{},"list":[1,2],"value":{"hidden":true}}}}),
        JsValue::Array(
            (0..105)
                .map(|n| JsValue::String(format!("faux/model-{n}").into()))
                .collect(),
        ),
        JsValue::String("x".repeat(10001).into()),
        JsValue::String(format!("line 1\n{}\nit's \"quoted\"\n", "a".repeat(85)).into()),
        JsValue::String("short\nmultiline".into()),
        pi_js_compat::js_json!({"error":{"message":format!("line 1\n{}", "a".repeat(85))}}),
        pi_js_compat::js_json!(["first\nsecond", format!("{}\nend", "b".repeat(70))]),
        pi_js_compat::js_json!([false, null, 0.5, 1e21, "s"]),
        pi_js_compat::js_json!([
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28
        ]),
        pi_js_compat::js_json!({"a":{"b":{"c":{"d":[1]}}},"list":[[[["deep"]]]]}),
    ]
}

#[test]
fn sdk_console_values_match_node_inspect_without_json_projection() {
    assert_console_values_match(false);
}

#[test]
fn colored_console_values_match_node_inspect_styles_and_layout() {
    assert_console_values_match(true);
}

fn assert_console_values_match(colors: bool) {
    let mut source = spawn_inspect_oracle();
    let mut failures = Vec::new();
    for (index, value) in console_values().into_iter().enumerate() {
        let expected = source.request(&pi_js_compat::js_json!({"value":value,"colors":colors}));
        assert_eq!(expected["ok"], JsValue::Bool(true));
        let actual = JsValue::String(inspect_console_value_with_colors(&value, colors));
        if actual != expected["output"]["text"] {
            failures.push(format!(
                "case={index}: native={actual:?}; source={:?}",
                expected["output"]["text"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn env_cases() -> Vec<Vec<(&'static str, &'static str)>> {
    vec![
        vec![],
        vec![("FORCE_COLOR", "")],
        vec![("FORCE_COLOR", "1")],
        vec![("FORCE_COLOR", "true")],
        vec![("FORCE_COLOR", "2")],
        vec![("FORCE_COLOR", "3")],
        vec![("FORCE_COLOR", "0"), ("TERM", "xterm-256color")],
        vec![("NO_COLOR", "1"), ("TERM", "xterm-256color")],
        vec![("NO_COLOR", ""), ("TERM", "xterm")],
        vec![("NODE_DISABLE_COLORS", "1"), ("COLORTERM", "truecolor")],
        vec![("NODE_DISABLE_COLORS", ""), ("TERM", "linux")],
        vec![("TERM", "dumb"), ("COLORTERM", "truecolor")],
        vec![("TMUX", "/tmp/tmux"), ("TERM", "screen")],
        vec![("TMUX", ""), ("TERM", "screen")],
        vec![("TF_BUILD", ""), ("AGENT_NAME", "")],
        vec![("TF_BUILD", "1")],
        vec![("CI", ""), ("GITHUB_ACTIONS", "")],
        vec![("CI", "1"), ("GITLAB_CI", "1"), ("CIRCLECI", "1")],
        vec![("CI", "1"), ("CI_NAME", "codeship")],
        vec![("CI", "1"), ("TERM", "xterm-256color")],
        vec![("TEAMCITY_VERSION", "9.1.0")],
        vec![("TEAMCITY_VERSION", "9.0.1")],
        vec![("TEAMCITY_VERSION", "9.00.1")],
        vec![("TEAMCITY_VERSION", "10.0")],
        vec![("TEAMCITY_VERSION", "8.1.")],
        vec![("TEAMCITY_VERSION", "")],
        vec![("TERM_PROGRAM", "iTerm.app")],
        vec![("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "2.9")],
        vec![("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "3.4")],
        vec![("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "")],
        vec![("TERM_PROGRAM", "HyperTerm")],
        vec![("TERM_PROGRAM", "MacTerm")],
        vec![("TERM_PROGRAM", "Apple_Terminal"), ("COLORTERM", "truecolor")],
        vec![("TERM_PROGRAM", "vscode"), ("COLORTERM", "24bit")],
        vec![("TERM", "xterm-truecolor")],
        vec![("TERM", "xterm-256color")],
        vec![("TERM", "XTERM-256COLOR")],
        vec![("TERM", "xterm-kitty")],
        vec![("TERM", "Mosh")],
        vec![("TERM", "st")],
        vec![("TERM", "con132x43")],
        vec![("TERM", "conx")],
        vec![("TERM", "vt220")],
        vec![("TERM", "rxvt-unicode")],
        vec![("TERM", "my-ansi")],
        vec![("TERM", "direct-term")],
        vec![("TERM", "unknown")],
        vec![("TERM", "unknown"), ("COLORTERM", "yes")],
        vec![("TERM", ""), ("COLORTERM", "")],
        vec![("COLORTERM", "1")],
    ]
}

fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: BTreeMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |name| map.get(name).cloned()
}

#[test]
fn color_depth_matches_node_tty_write_stream_for_each_environment_branch() {
    let mut source = spawn_inspect_oracle();
    let mut failures = Vec::new();
    for pairs in env_cases() {
        let env: JsObject = pairs
            .iter()
            .map(|(name, value)| (JsString::from(*name), JsValue::String((*value).into())))
            .collect();
        let expected = source.request(&pi_js_compat::js_json!({"env":JsValue::Object(env)}));
        assert_eq!(expected["ok"], JsValue::Bool(true));
        let actual = color_depth(&lookup(&pairs));
        if JsValue::Number(f64::from(actual)) != expected["output"]["depth"] {
            failures.push(format!(
                "{pairs:?}: native={actual}; node={:?}",
                expected["output"]["depth"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The real Node console decides colors from its stdout; compare with a pipe and a pty.
#[test]
fn console_log_colors_follow_node_for_pipe_and_terminal_stdout() {
    let cases: Vec<(bool, Vec<(&str, &str)>)> = vec![
        (false, vec![]),
        (false, vec![("TERM", "xterm-256color")]),
        (false, vec![("FORCE_COLOR", "1")]),
        (false, vec![("FORCE_COLOR", "0")]),
        (true, vec![("TERM", "xterm-256color")]),
        (true, vec![("TERM", "dumb")]),
        (true, vec![("TERM", "xterm"), ("NO_COLOR", "1")]),
        (true, vec![("TERM", "xterm"), ("FORCE_COLOR", "0")]),
        (true, vec![]),
    ];
    for (terminal, pairs) in cases {
        let output = node_console_output(terminal, &pairs);
        assert_eq!(
            output.contains("\u{1b}[32m'a'\u{1b}[39m"),
            should_colorize(terminal, &lookup(&pairs)),
            "terminal={terminal} {pairs:?}: {output:?}"
        );
    }
}

fn node_console_output(terminal: bool, pairs: &[(&str, &str)]) -> String {
    let node = which_node();
    let mut command = Command::new(node);
    command
        .args(["-e", "console.log(['a'])"])
        .env_clear()
        .envs(pairs.iter().copied())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if !terminal {
        let output = command.output().unwrap();
        assert!(output.status.success());
        return String::from_utf8(output.stdout).unwrap();
    }
    let pty = nix::pty::openpty(None, None).unwrap();
    command.stdout(Stdio::from(pty.slave));
    let mut child = command.spawn().unwrap();
    drop(command);
    assert!(child.wait().unwrap().success());
    let mut master = std::fs::File::from(pty.master);
    let mut bytes = vec![0; 4096];
    let read = std::io::Read::read(&mut master, &mut bytes).unwrap();
    String::from_utf8_lossy(&bytes[..read]).into_owned()
}

fn which_node() -> std::path::PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join("node"))
        .find(|candidate| candidate.is_file())
        .expect("node on PATH")
}
