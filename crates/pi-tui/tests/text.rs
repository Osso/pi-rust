use pi_js_compat::js_json::JsString;
use std::cell::Cell;
use std::rc::Rc;

use pi_tui::components::text::{StyleFn, Text};
use pi_tui::tui::Component;
use pi_tui::utils::visible_width;

#[test]
fn shrinks_horizontal_padding_at_narrow_widths() {
    let mut text = Text::new("hello", 2, 1);
    for width in 1..=5 {
        for line in text.render(width) {
            assert!(visible_width(&line) <= width, "width {width}: {line:?}");
        }
    }
    assert_eq!(Text::new("hello", 2, 0).render(9), vec!["  hello  ".to_string()]);
}

#[test]
fn renders_wide_graphemes_within_narrow_padded_widths() {
    let cases = ["界", "a界b", "🙂", "👨‍👩‍👧‍👦"];
    for text in cases {
        for width in 1..=4 {
            let mut component = Text::new(text, 1, 0);
            for line in component.render(width) {
                assert!(visible_width(&line) <= width, "{text:?} at width {width}: {line:?}");
            }
        }
    }
}

#[test]
fn renders_nothing_for_empty_or_whitespace_text() {
    let mut empty = Text::default();
    assert!(empty.render(10).is_empty());

    let mut whitespace = Text::new(" \t\n\u{feff}\u{00a0}", 1, 1);
    assert!(whitespace.render(10).is_empty());
    assert!(whitespace.render(10).is_empty());

    // NEL is Unicode whitespace but not ECMAScript whitespace.
    whitespace.set_text("\u{0085}");
    assert!(!whitespace.render(10).is_empty());
    whitespace.set_text("");
    assert!(whitespace.render(10).is_empty());
}

#[test]
fn pads_content_lines_and_vertical_padding_to_width() {
    let mut text = Text::new("Hello", 1, 1);
    let lines = text.render(10);

    assert_eq!(lines.len(), 3);
    for line in &lines {
        assert_eq!(visible_width(line), 10);
    }
    assert_eq!(lines[1], " Hello    ");
}

#[test]
fn wraps_words_and_expands_tabs() {
    let mut text = Text::new("alpha\tbeta gamma", 0, 0);
    let lines = text.render(12);

    assert_eq!(lines[0], "alpha   beta");
    assert_eq!(lines[1], "gamma       ");
}

#[test]
fn applies_background_to_content_and_padding_lines() {
    let background = Rc::new(|line: &JsString| JsString::from("[") + line + "]");
    let mut text = Text::with_background("hi", 1, 1, background);
    let lines = text.render(6);

    assert_eq!(
        lines,
        vec!["[      ]".to_string(), "[ hi   ]".to_string(), "[      ]".to_string()]
    );
}

#[test]
fn caches_render_until_text_or_width_changes() {
    let calls = Rc::new(Cell::new(0));
    let counter = Rc::clone(&calls);
    let background = Rc::new(move |line: &JsString| {
        counter.set(counter.get() + 1);
        line.clone()
    });
    let mut text = Text::with_background("one", 0, 0, background);
    let mut lines = text.render(10);
    assert_eq!(lines, vec!["one       ".to_string()]);
    assert_eq!(calls.get(), 1);
    lines.clear();
    assert_eq!(text.render(10), vec!["one       ".to_string()]);
    assert_eq!(calls.get(), 1);

    text.set_text("one");
    assert_eq!(text.render(10), vec!["one       ".to_string()]);
    assert_eq!(calls.get(), 2);
    text.set_text("two");
    assert_eq!(text.render(10), vec!["two       ".to_string()]);
    assert_eq!(calls.get(), 3);
    assert_eq!(text.render(4), vec!["two ".to_string()]);
    assert_eq!(calls.get(), 4);
    assert_eq!(text.render(10), vec!["two       ".to_string()]);
    assert_eq!(calls.get(), 5);

    text.invalidate();
    assert_eq!(text.render(10), vec!["two       ".to_string()]);
    assert_eq!(calls.get(), 6);
}

#[test]
fn padding_change_invalidates_cache_only_when_changed() {
    let calls = Rc::new(Cell::new(0));
    let counter = Rc::clone(&calls);
    let background = Rc::new(move |line: &JsString| {
        counter.set(counter.get() + 1);
        line.clone()
    });
    let mut text = Text::with_background("hi", 0, 0, background);
    assert_eq!(text.render(6), vec!["hi    ".to_string()]);
    assert_eq!(calls.get(), 1);

    text.set_padding(0, 0);
    assert_eq!(text.render(6), vec!["hi    ".to_string()]);
    assert_eq!(calls.get(), 1);
    text.set_padding(1, 1);
    assert_eq!(text.render(6), vec!["      ", " hi   ", "      "]);
    assert_eq!(calls.get(), 3);
    assert_eq!(text.render(6), vec!["      ", " hi   ", "      "]);
    assert_eq!(calls.get(), 3);
}

#[test]
fn background_change_invalidates_cache() {
    let calls = Rc::new(Cell::new(0));
    let counter = Rc::clone(&calls);
    let mut text = Text::new("x", 0, 0);
    assert_eq!(text.render(3), vec!["x  ".to_string()]);

    let background: StyleFn = Rc::new(move |line: &JsString| {
        counter.set(counter.get() + 1);
        JsString::from("(") + line + ")"
    });
    text.set_custom_bg_fn(Some(background.clone()));
    assert_eq!(text.render(3), vec!["(x  )".to_string()]);
    assert_eq!(calls.get(), 1);
    assert_eq!(text.render(3), vec!["(x  )".to_string()]);
    assert_eq!(calls.get(), 1);

    text.set_custom_bg_fn(Some(background));
    assert_eq!(text.render(3), vec!["(x  )".to_string()]);
    assert_eq!(calls.get(), 2);
    text.set_custom_bg_fn(None);
    assert_eq!(text.render(3), vec!["x  ".to_string()]);
    assert_eq!(calls.get(), 2);
}
