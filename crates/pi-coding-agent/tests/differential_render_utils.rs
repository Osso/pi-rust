use crate::shared_oracle as oracle;

use pi_agent_core::agent::AgentToolResult;
use pi_ai::types::{ImageContent, TextContent, TextOrImageContent};
use pi_coding_agent::core::tools::render_utils::{
    get_text_output, invalid_arg_text, normalize_display_text, render_tool_path, replace_tabs, shorten_path, str_value,
};
use pi_coding_agent::format_read_line_range;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use serde_json::{Value, json};

fn dark_theme() -> std::sync::Arc<pi_coding_agent::modes::interactive::theme::Theme> {
    use pi_coding_agent::modes::interactive::theme::{ColorMode, load_theme_from_path, set_theme_instance};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    let theme = std::sync::Arc::new(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
            Some(ColorMode::Truecolor),
        )
        .expect("built-in dark theme"),
    );
    set_theme_instance(std::sync::Arc::clone(&theme));
    theme
}

#[test]
fn coding_agent_render_utils_matches_the_pinned_typescript_source() {
    let home = std::env::var("HOME").expect("HOME");
    let theme = dark_theme();
    let mut cases = text_and_path_render_cases(&home);
    cases.extend(hidden_image_cases());
    for request in [
        json!({"kind":"lineRange", "offset":25, "limit":13}),
        json!({"kind":"lineRange", "offset":"25", "limit":"13"}),
        json!({"kind":"lineRange", "offset":null, "limit":"13"}),
        json!({"kind":"lineRange", "offset":"25", "limit":null}),
        json!({"kind":"lineRange"}),
        json!({"kind":"lineRange", "offset":"abc", "limit":13}),
        json!({"kind":"lineRange", "offset":25, "limit":""}),
        json!({"kind":"lineRange", "offset":"", "limit":13}),
        json!({"kind":"lineRange", "offset":" \t\r\n", "limit":13}),
        json!({"kind":"lineRange", "offset":25, "limit":"\u{feff}\u{a0}"}),
        json!({"kind":"lineRange", "offset":"\u{feff}25\u{a0}", "limit":13}),
        json!({"kind":"lineRange", "offset":"\u{85}", "limit":13}),
        json!({"kind":"lineRange", "offset":25, "limit":"\u{85}13"}),
        json!({"kind":"lineRange", "offset":"0x19", "limit":"0b1101"}),
        json!({"kind":"lineRange", "offset":"\u{feff}0o31 ", "limit":13}),
        json!({"kind":"lineRange", "offset":"+0x19", "limit":13}),
        json!({"kind":"lineRange", "offset":"0", "limit":"0b0"}),
        json!({"kind":"lineRange", "offset":" \t-0\u{feff}", "limit":13}),
        json!({"kind":"lineRange", "offset":"0.0", "limit":"1e-400"}),
        json!({"kind":"lineRange", "offset":25, "limit":"Infinity"}),
        json!({"kind":"lineRange", "offset":"<img src=x onerror=\\\"alert(1)\\\">", "limit":13}),
    ] {
        let offset = request.get("offset").cloned().map(JsValue::from);
        let limit = request.get("limit").cloned().map(JsValue::from);
        let value = format_read_line_range(offset.as_ref(), limit.as_ref());
        cases.push((request, json!({"ok": true, "value": value})));
    }
    cases.push((
        json!({"kind": "invalidArg"}),
        json!({"ok": true, "value": invalid_arg_text(&theme)}),
    ));
    for (path, empty_fallback) in [
        (None, None),
        (Some(""), Some(".")),
        (Some(""), None),
        (Some("src/file.txt"), None),
        (Some("/tmp/file.txt"), None),
    ] {
        let mut request = json!({"kind": "toolPath", "path": path, "cwd": "/tmp"});
        if let Some(empty_fallback) = empty_fallback {
            request["emptyFallback"] = json!(empty_fallback);
        }
        cases.push((
            request,
            json!({"ok": true, "value": render_tool_path(path.map(JsString::from).as_ref(), &theme, &JsString::from("/tmp"), empty_fallback).expect("fixture path renders")}),
        ));
    }

    let mut oracle = oracle::TsOracle::spawn_with_environment(
        "coding-agent-render-utils-oracle.ts",
        "packages/coding-agent/src/core/tools/render-utils.ts",
        &[("COLORTERM", std::ffi::OsString::from("truecolor"))],
    );
    let expected = oracle.request(&json!({
        "id": 27_100,
        "operation": "coding_agent_render_utils",
        "cases": cases.iter().map(|(request, _)| request).collect::<Vec<_>>(),
    }));
    assert_eq!(expected["ok"], Value::Bool(true), "{expected}");
    let expected_results = expected["output"].as_array().expect("oracle output array");
    assert_eq!(expected_results.len(), cases.len());
    for (index, ((_, actual), expected)) in cases.iter().zip(expected_results).enumerate() {
        assert_eq!(actual, expected, "case {index}");
    }
}

fn text_and_path_render_cases(home: &str) -> Vec<(Value, Value)> {
    let mut cases = Vec::new();
    for path in [
        format!("{home}/projects/file.txt"),
        home.to_owned(),
        "/tmp/file.txt".to_owned(),
        "relative/path".to_owned(),
        String::new(),
    ] {
        cases.push((json!({"kind": "shorten", "path": path}), path_result(&path)));
    }
    for value in [
        json!("text"),
        json!(""),
        json!(null),
        json!(4),
        json!(true),
        json!({"a": 1}),
        json!([1, 2]),
    ] {
        let expected = str_value(Some(&JsValue::from(value.clone())));
        cases.push((
            json!({"kind": "str", "value": value}),
            json!({"ok": true, "value": expected}),
        ));
    }
    for text in ["a\tb", "\t\t", "no tabs", "a\tb\tc"] {
        cases.push((
            json!({"kind": "tabs", "text": text}),
            json!({"ok": true, "value": replace_tabs(&JsString::from(text))}),
        ));
    }
    for text in ["a\r\nb", "a\rb\rc", "plain", "a\u{1b}[31mred\u{1b}[0m\u{7f}\u{80}\r\nb"] {
        cases.push((
            json!({"kind": "display", "text": text}),
            json!({"ok": true, "value": normalize_display_text(&JsString::from(text))}),
        ));
    }
    for texts in [
        vec!["one"],
        vec!["one", "two"],
        vec!["\u{1b}[31mred\u{1b}[0m\r\n", "x\u{0}y"],
        vec!["text\u{7f}\u{80}\u{9f}end"],
        // An OSC would be stripped across even a newline if blocks were joined first.
        // Per-block sanitation instead yields "before]\n0;titleafter\n\nlast".
        vec!["before\u{1b}]", "0;title\u{7}after", "\u{0}\u{7f}\u{80}\r", "last"],
    ] {
        let content = texts
            .iter()
            .map(|text| json!({"type": "text", "text": text}))
            .collect::<Vec<_>>();
        let result = AgentToolResult {
            content: texts
                .iter()
                .map(|text| TextOrImageContent::Text(TextContent::new(*text)))
                .collect(),
            details: None,
            is_error: None,
            terminate: None,
        };
        cases.push((
            json!({"kind": "textOutput", "content": content, "showImages": true}),
            json!({"ok": true, "value": get_text_output(Some(&result), true)}),
        ));
    }
    cases
}

fn hidden_image_cases() -> Vec<(Value, Value)> {
    let image = TextOrImageContent::Image(ImageContent::new(String::new(), "image/png"));
    let text = |value: &str| TextOrImageContent::Text(TextContent::new(value));
    [
        vec![image.clone(), text("first"), image.clone(), text("second")],
        vec![text(""), image.clone()],
        vec![text(""), image, text("")],
    ]
    .into_iter()
    .map(|content| {
        let request = json!({"kind":"textOutput", "content":content, "showImages":false});
        let result = AgentToolResult {
            content,
            details: None,
            is_error: None,
            terminate: None,
        };
        (
            request,
            json!({"ok":true, "value":get_text_output(Some(&result), false)}),
        )
    })
    .collect()
}

fn path_result(path: &str) -> Value {
    json!({"ok": true, "value": shorten_path(&JsString::from(path)).expect("fixture home resolves")})
}
