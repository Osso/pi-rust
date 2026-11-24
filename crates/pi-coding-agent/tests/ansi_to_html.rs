use pi_coding_agent::core::export_html::ansi_to_html::{ansi_lines_to_html, ansi_to_html, strip_ansi_escapes};
use pi_js_compat::js_json::JsString;

#[test]
fn lines_are_wrapped_without_inserting_whitespace() {
    assert_eq!(
        ansi_lines_to_html(&[JsString::from("one"), JsString::from("two")]),
        "<div class=\"ansi-line\">one</div><div class=\"ansi-line\">two</div>"
    );
}

#[test]
fn empty_lines_render_a_nbsp() {
    assert_eq!(
        ansi_lines_to_html(&[JsString::from("")]),
        "<div class=\"ansi-line\">&nbsp;</div>"
    );
}

#[test]
fn standard_colors_and_resets_become_inline_styles() {
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[31mone\u{1b}[0m")),
        "<span style=\"color:#800000\">one</span>"
    );
    assert_eq!(
        ansi_to_html(&JsString::from(
            "\u{1b}[1;3;4;2mbold\u{1b}[22mundim\u{1b}[23mnoitalic\u{1b}[24m"
        )),
        "<span style=\"font-weight:bold;opacity:0.6;font-style:italic;text-decoration:underline\">bold</span>\
         <span style=\"font-style:italic;text-decoration:underline\">undim</span>\
         <span style=\"text-decoration:underline\">noitalic</span>"
    );
}

#[test]
fn bright_and_background_colors_use_the_palette() {
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[97;41mX\u{1b}[39;49mY")),
        "<span style=\"color:#ffffff;background-color:#800000\">X</span>Y"
    );
}

#[test]
fn extended_colors_support_256_palette_and_rgb() {
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[38;5;196ma\u{1b}[48;2;1;2;3mb")),
        "<span style=\"color:#ff0000\">a</span><span style=\"color:#ff0000;background-color:rgb(1,2,3)\">b</span>"
    );
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[38;5;16mc")),
        "<span style=\"color:#000000\">c</span>"
    );
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[38;5;232md")),
        "<span style=\"color:#080808\">d</span>"
    );
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[38;5;255me")),
        "<span style=\"color:#eeeeee\">e</span>"
    );
}

#[test]
fn text_is_html_escaped() {
    assert_eq!(
        ansi_to_html(&JsString::from("<a href=\"x\">&'</a>")),
        "&lt;a href=&quot;x&quot;&gt;&amp;&#039;&lt;/a&gt;"
    );
}

#[test]
fn empty_params_reset_and_unknown_codes_are_ignored() {
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[31ma\u{1b}[mb")),
        "<span style=\"color:#800000\">a</span>b"
    );
    assert_eq!(ansi_to_html(&JsString::from("\u{1b}[99;5mplain")), "plain");
    assert_eq!(ansi_to_html(&JsString::from("\u{1b}[38;5ma")), "a");
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[38;2;1;2ma")),
        "<span style=\"font-weight:bold;opacity:0.6\">a</span>"
    );
}

#[test]
fn styles_accumulate_and_close_at_the_next_sequence() {
    assert_eq!(
        ansi_to_html(&JsString::from("\u{1b}[1ma\u{1b}[31mb")),
        "<span style=\"font-weight:bold\">a</span><span style=\"color:#800000;font-weight:bold\">b</span>"
    );
}

#[test]
fn osc_8_links_keep_html_safe_urls_and_nest_styles_inside_anchors() {
    let input =
        JsString::from("see \u{1b}]8;;https://example.com/a?b=1&c=2\u{1b}\\\u{1b}[4mdocs\u{1b}[24m\u{1b}]8;;\u{1b}\\.");
    assert_eq!(
        ansi_to_html(&input),
        "see <a href=\"https://example.com/a?b=1&amp;c=2\"><span style=\"text-decoration:underline\">docs</span></a>."
    );

    assert_eq!(
        ansi_to_html(&JsString::from(
            "\u{1b}[31mred \u{1b}]8;;https://example.com\u{1b}\\link",
        )),
        "<span style=\"color:#800000\">red </span><a href=\"https://example.com\"><span style=\"color:#800000\">link</span></a>"
    );
    assert_eq!(
        ansi_to_html(&JsString::from(
            "\u{1b}]8;;mailto:me@example.com\u{7}mail\u{1b}]8;;\u{7}"
        )),
        "<a href=\"mailto:me@example.com\">mail</a>"
    );
}

#[test]
fn unsafe_osc_8_links_and_non_sgr_escapes_are_removed() {
    for url in ["javascript:alert(1)", "java\u{1}script:alert(1)"] {
        let input = JsString::from(format!("\u{1b}]8;;{url}\u{1b}\\x\u{1b}]8;;\u{1b}\\"));
        assert_eq!(ansi_to_html(&input), "x");
    }

    let input = JsString::from("\u{1b}]0;title\u{7}a\u{1b}[2Kb\u{1b}]133;A\u{1b}\\c\u{1b}_pi:c\u{7}d\u{1b}e");
    assert_eq!(ansi_to_html(&input), "abcde");
    assert_eq!(strip_ansi_escapes(&input), "abcde");
}
