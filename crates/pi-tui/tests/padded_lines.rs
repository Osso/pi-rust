//! Concrete rows from the Text and Markdown renderers at 59bd7eefb.

#[path = "support/markdown_theme.rs"]
mod markdown_theme;

use pi_js_compat::js_json::JsString;
use pi_tui::{Component, Markdown, Text};

fn assert_padded_rows(render: impl Fn(JsString, usize, usize) -> Vec<JsString>, styled: &str) {
    for (input, padding, width, expected) in [
        ("界", 1, 3, vec![" 界"]),
        ("界", 1, 1, vec![" "]),
        ("界", 1, 4, vec![" 界 "]),
        ("🙂", 1, 3, vec![" 🙂"]),
        ("👨‍👩‍👧‍👦", 1, 3, vec![" 👨‍👩‍👧‍👦"]),
        ("ab", 1, 3, vec![" a ", " b "]),
        ("ab\n\n界", 1, 3, vec![" ab", "   ", " 界"]),
        ("a  界  b", 1, 3, vec![" a ", " 界", " b "]),
        ("ab界z", 2, 5, vec!["  ab ", "  界 ", "  z  "]),
        (styled, 1, 3, vec![" \x1b[1ma ", " \x1b[1m界", " \x1b[1mb\x1b[22m "]),
    ] {
        assert_eq!(
            render(input.into(), padding, width),
            expected,
            "{input:?} at width {width}"
        );
    }
    let raw = JsString::from_utf16(vec![0xd800, 0x754c, 0xdc00]);
    assert_eq!(render(raw.clone(), 1, 3), [JsString::from(" ") + raw]);
}

#[test]
fn text_fits_padding_to_rendered_cells() {
    assert_padded_rows(
        |text, padding, width| Text::new(text, padding, 0).render(width),
        "\x1b[1ma界b\x1b[22m",
    );
}

#[test]
fn markdown_fits_padding_to_visible_tokens_only() {
    let render = |text, padding, width| {
        Markdown::new(
            text,
            padding,
            0,
            Box::new(markdown_theme::ChalkTheme),
            None,
            Default::default(),
        )
        .render(width)
    };
    assert_padded_rows(render, "**a界b**");
    assert_eq!(render("ab<!-- 界 -->".into(), 1, 3), [" a ", " b "]);
}
