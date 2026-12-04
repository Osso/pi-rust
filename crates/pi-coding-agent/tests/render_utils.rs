use pi_agent_core::agent::AgentToolResult;
use pi_ai::types::{ImageContent, TextContent, TextOrImageContent};
use pi_coding_agent::core::tools::render_utils::{
    format_read_line_range, get_text_output, link_path, normalize_display_text, replace_tabs,
    sanitize_tool_display_text, shorten_path, str_value,
};
use pi_coding_agent::utils::paths::shorten_home_path;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_tui::{ImageProtocol, TerminalCapabilities, set_capabilities};
use serde_json::json;

fn text_result(texts: &[&str]) -> AgentToolResult {
    AgentToolResult {
        content: texts
            .iter()
            .map(|text| TextOrImageContent::Text(TextContent::new(*text)))
            .collect(),
        details: None,
        is_error: None,
        terminate: None,
    }
}

#[test]
fn shorten_path_replaces_the_home_prefix() {
    let home = std::env::var("HOME").expect("HOME");
    assert_eq!(
        shorten_path(&pi_js_compat::js_format!("{}/projects/file.txt", home)).unwrap(),
        "~/projects/file.txt"
    );
    assert_eq!(shorten_path(&JsString::from("/tmp/file.txt")).unwrap(), "/tmp/file.txt");
}

#[test]
fn shorten_home_path_only_abbreviates_directory_descendants() {
    let home = JsString::from("/home/alex");
    assert_eq!(shorten_home_path(&home, &home).unwrap(), "~");
    assert_eq!(
        shorten_home_path(&JsString::from("/home/alex/notes.txt"), &home).unwrap(),
        "~/notes.txt"
    );
    assert_eq!(
        shorten_home_path(&JsString::from("/home/alex-other/notes.txt"), &home).unwrap(),
        "/home/alex-other/notes.txt"
    );
    assert_eq!(
        shorten_home_path(&JsString::from("/home/alexander"), &home).unwrap(),
        "/home/alexander"
    );
    assert_eq!(
        shorten_home_path(&JsString::from("src/notes.txt"), &home).unwrap(),
        "src/notes.txt"
    );
    assert_eq!(
        shorten_home_path(&JsString::from("/home/alex/../alex/project"), &home).unwrap(),
        "~/project"
    );
}

#[test]
fn relative_home_is_resolved_from_the_process_directory() {
    let cwd = pi_js_compat::process_cwd::cwd().unwrap();
    let path = cwd.clone() + "/notes.txt";
    let home = JsString::from(".");
    assert_eq!(shorten_home_path(&path, &home).unwrap(), "~/notes.txt");
    assert_eq!(shorten_home_path(&cwd, &home).unwrap(), "~");
    let outside = JsString::from("/relative-home-test/../elsewhere");
    assert_eq!(
        shorten_home_path(&outside, &"relative-home-test".into()).unwrap(),
        outside
    );
    assert_eq!(
        shorten_home_path(&path, &"/".into()).unwrap(),
        JsString::from("~") + &path
    );
}

#[cfg(unix)]
#[test]
fn only_relative_home_needs_a_readable_cwd() {
    const CHILD: &str = "PI_TEST_SHORTEN_HOME_DELETED_CWD";
    if std::env::var_os(CHILD).is_some() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        dir.close().unwrap();
        let cwd_error = pi_js_compat::process_cwd::cwd().unwrap_err();
        use pi_coding_agent::utils::paths::relative_path;
        for identical in ["", "relative", "./relative/"] {
            assert_eq!(relative_path(identical, identical).unwrap(), "");
        }
        let distinct = relative_path("relative", "./relative").unwrap_err();
        assert_eq!(distinct.native_error().unwrap().value(), cwd_error.value());
        let target = JsString::from("/home/alex/file");
        let error = shorten_home_path(&target, &".".into()).unwrap_err();
        assert_eq!(error.value(), cwd_error.value());
        assert_eq!(shorten_home_path(&target, &"/home/alex".into()).unwrap(), "~/file");
        assert_eq!(shorten_home_path(&"relative".into(), &".".into()).unwrap(), "relative");
        // getCwdRelativePath resolves cwd first. The formatter resolves its file argument first.
        use pi_coding_agent::utils::paths::{format_path_relative_to_cwd_or_absolute, get_cwd_relative_path};
        let invalid_url = "file:///bad%2Fname";
        let relative_error = get_cwd_relative_path(invalid_url, "/repo").unwrap_err();
        assert_eq!(relative_error.native_error().unwrap().value(), cwd_error.value());
        let format_error = format_path_relative_to_cwd_or_absolute(invalid_url, "/repo").unwrap_err();
        assert_eq!(
            format_error.native_error().unwrap().value()["code"],
            pi_js_compat::js_json!("ERR_INVALID_FILE_URL_PATH")
        );
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "only_relative_home_needs_a_readable_cwd"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
}

#[test]
fn str_value_maps_types_like_the_source() {
    assert_eq!(
        str_value(Some(&JsValue::from(json!("text").clone()))),
        Some(JsString::from("text".to_owned()))
    );
    assert_eq!(
        str_value(Some(&JsValue::from(json!(null).clone()))),
        Some(JsString::from(String::new()))
    );
    assert_eq!(str_value(None), Some(JsString::from(String::new())));
    assert_eq!(str_value(Some(&JsValue::from(json!(4).clone()))), None);
    assert_eq!(str_value(Some(&JsValue::from(json!(true).clone()))), None);
}

#[test]
fn replace_tabs_and_normalize_display_text() {
    assert_eq!(replace_tabs(&JsString::from("a\tb\t\tc")), "a   b      c");
    assert_eq!(normalize_display_text(&JsString::from("a\r\nb\rc")), "a\nbc");
}

#[test]
fn format_read_line_range_accepts_finite_numeric_strings() {
    assert_eq!(format_read_line_range(None, None), "");
    let offset = JsValue::from(json!("25"));
    let limit = JsValue::from(json!("13"));
    assert_eq!(format_read_line_range(Some(&offset), Some(&limit)), ":25-37");
    assert_eq!(format_read_line_range(None, Some(&limit)), ":1-13");
    let empty = JsValue::from(json!(" "));
    assert_eq!(format_read_line_range(Some(&offset), Some(&empty)), "");
}

#[test]
fn normalize_display_text_removes_ansi_and_c1_controls() {
    assert_eq!(
        normalize_display_text(&JsString::from("a\u{1b}[31mred\u{1b}[0m\u{7f}\u{80}\r\nb")),
        "ared\nb"
    );
}

#[test]
fn display_filters_preserve_raw_units_and_apply_ansi_removal_first() {
    let raw = JsString::from("\x1b]0;title\x07\u{9b}31m")
        + JsString::from_utf16(vec![
            0xd800, 0x00, 0x09, 0x0d, 0x0a, 0x1f, 0x7f, 0x80, 0x9f, 0xa0, 0xfff8, 0xfff9, 0xfffa, 0xfffb, 0xfffc,
            0xdc00,
        ])
        + "\x1b[0m";
    assert_eq!(
        sanitize_tool_display_text(&raw).units(),
        &[0xd800, 0x09, 0x0d, 0x0a, 0xa0, 0xfff8, 0xfffc, 0xdc00]
    );
    assert_eq!(
        normalize_display_text(&raw).units(),
        &[0xd800, 0x09, 0x0a, 0xa0, 0xfff8, 0xfffc, 0xdc00]
    );
}

#[test]
fn get_text_output_joins_blocks_and_strips_terminal_sequences() {
    let result = text_result(&["\u{1b}[31mred\u{1b}[0m\r\n", "second\u{0}line"]);
    assert_eq!(get_text_output(Some(&result), true), "red\n\nsecondline");
    assert_eq!(get_text_output(None, true), "");
}

#[test]
fn capability_dependent_output_matches_the_source() {
    set_capabilities(TerminalCapabilities {
        images: None,
        true_color: true,
        hyperlinks: false,
    });
    let result = AgentToolResult {
        content: vec![
            TextOrImageContent::Image(ImageContent::new(String::new(), "image/png")),
            TextOrImageContent::Text(TextContent::new("before")),
            TextOrImageContent::Image(ImageContent::new(String::new(), "image/unknown")),
            TextOrImageContent::Text(TextContent::new("after")),
        ],
        details: None,
        is_error: None,
        terminate: None,
    };
    let fallback = "before\nafter\n[Image: [image/png]]\n[Image: [image/unknown]]";
    assert_eq!(get_text_output(Some(&result), true), fallback);
    let styled = "\u{1b}[34mfile.txt\u{1b}[0m";
    assert_eq!(
        link_path(
            &JsString::from(styled),
            &JsString::from("file.txt"),
            &JsString::from("/tmp")
        )
        .unwrap(),
        styled
    );

    set_capabilities(TerminalCapabilities {
        images: Some(ImageProtocol::Kitty),
        true_color: true,
        hyperlinks: true,
    });
    assert_eq!(get_text_output(Some(&result), true), "before\nafter");
    assert_eq!(get_text_output(Some(&result), false), fallback);
    assert_eq!(
        link_path(
            &JsString::from(styled),
            &JsString::from("/tmp/file.txt"),
            &JsString::from("/tmp")
        )
        .unwrap(),
        format!("\u{1b}]8;;file:///tmp/file.txt\u{1b}\\{styled}\u{1b}]8;;\u{1b}\\")
    ); // Node `pathToFileURL` (v26) encodes `~`, brackets and spaces in the pathname.
    assert_eq!(
        link_path(
            &JsString::from(styled),
            &JsString::from("/tmp/notes~ [final].txt"),
            &JsString::from("/tmp")
        )
        .unwrap(),
        format!("\u{1b}]8;;file:///tmp/notes%7E%20%5Bfinal%5D.txt\u{1b}\\{styled}\u{1b}]8;;\u{1b}\\")
    );
}
