//! Markdown escapes, block spacing, blockquotes, headings, links, and caching.

use super::*;

#[test]
fn normalizes_escaped_punctuation_by_default() {
    let _guard = lock();
    let mut markdown = markdown("\"\\\"");
    assert_eq!(plain(&mut markdown, 80), vec!["\"\""]);
}

#[test]
fn preserves_source_backslash_escapes_when_configured() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "\"\\\"",
        0,
        0,
        None,
        MarkdownOptions {
            preserve_backslash_escapes: true,
            ..Default::default()
        },
    );
    assert_eq!(plain(&mut markdown, 80), vec!["\"\\\""]);
}

#[test]
fn preserves_gray_italic_styling_after_inline_code() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "This is thinking with `inline code` and more text after",
        1,
        0,
        Some(DefaultTextStyle {
            color: Some(color_style(GRAY)),
            italic: true,
            ..Default::default()
        }),
        MarkdownOptions::default(),
    );
    let output = joined(&mut markdown, 80);
    assert!(output.contains("inline code"));
    assert!(output.contains("\u{1b}[90m"));
    assert!(output.contains("\u{1b}[3m"));
    assert!(output.contains("\u{1b}[33m"));
}

#[test]
fn preserves_gray_italic_styling_after_bold_text() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "This is thinking with **bold text** and more after",
        1,
        0,
        Some(DefaultTextStyle {
            color: Some(color_style(GRAY)),
            italic: true,
            ..Default::default()
        }),
        MarkdownOptions::default(),
    );
    let output = joined(&mut markdown, 80);
    assert!(output.contains("bold text"));
    assert!(output.contains("\u{1b}[90m"));
    assert!(output.contains("\u{1b}[3m"));
    assert!(output.contains("\u{1b}[1m"));
}

#[test]
fn does_not_leak_styles_into_following_lines_in_tui() {
    let _guard = lock();
    let markdown = markdown_with(
        "This is thinking with `inline code`",
        1,
        0,
        Some(DefaultTextStyle {
            color: Some(color_style(GRAY)),
            italic: true,
            ..Default::default()
        }),
        MarkdownOptions::default(),
    );
    let line_count = Rc::new(RefCell::new(0usize));
    let wrapper = MarkdownWithInput {
        markdown,
        line_count: line_count.clone(),
    };

    let (terminal, handle) = concrete(80, 6);
    let tui = TUI::new(handle);
    tui.add_child(component(wrapper));
    tui.start().expect("tui starts");
    tui.flush_pending().unwrap();
    terminal.borrow_mut().flush();

    assert!(*line_count.borrow() > 0);
    let input_row = *line_count.borrow();
    assert!(!terminal.borrow().cell_italic(input_row, 0));
    tui.stop().unwrap();
}

#[test]
fn has_only_one_blank_line_between_code_block_and_paragraph() {
    let _guard = lock();
    let mut markdown = markdown("hello world\n\n```js\nconst hello = \"world\";\n```\n\nagain, hello world");
    let lines = plain(&mut markdown, 80);
    let closing = lines.iter().position(|line| line == "```").expect("closing");
    let empty_line_count = lines[closing + 1..]
        .iter()
        .position(|line| !line.is_empty())
        .expect("following paragraph");
    assert_eq!(empty_line_count, 1);
}

#[test]
fn normalizes_paragraph_and_code_block_spacing_to_one_blank_line() {
    let _guard = lock();
    let cases = [
        "hello this is text\n```\ncode block\n```\nmore text",
        "hello this is text\n\n```\ncode block\n```\n\nmore text",
    ];
    let expected = vec!["hello this is text", "", "```", "  code block", "```", "", "more text"];
    for text in cases {
        let mut markdown = markdown(text);
        assert_eq!(plain(&mut markdown, 80), expected, "{text:?}");
    }
}

#[test]
fn does_not_add_trailing_blank_line_when_code_block_is_last_block() {
    let _guard = lock();
    for text in [
        "```js\nconst hello = 'world';\n```",
        "hello world\n\n```js\nconst hello = 'world';\n```",
    ] {
        let mut markdown = markdown(text);
        let lines = plain(&mut markdown, 80);
        assert_ne!(lines.last().cloned(), Some(JsString::default()), "{text:?}");
    }
}

#[test]
fn has_only_one_blank_line_between_divider_and_paragraph() {
    let _guard = lock();
    let mut markdown = markdown("hello world\n\n---\n\nagain, hello world");
    let lines = plain(&mut markdown, 80);
    let divider = lines.iter().position(|line| line.contains('─')).expect("divider");
    let empty_line_count = lines[divider + 1..]
        .iter()
        .position(|line| !line.is_empty())
        .expect("following paragraph");
    assert_eq!(empty_line_count, 1);
}

#[test]
fn does_not_add_trailing_blank_line_when_divider_is_last_block() {
    let _guard = lock();
    let mut markdown = markdown("---");
    let lines = plain(&mut markdown, 80);
    assert_ne!(lines.last().cloned(), Some(JsString::default()));
}

#[test]
fn has_only_one_blank_line_between_heading_and_paragraph() {
    let _guard = lock();
    let mut markdown = markdown("# Hello\n\nThis is a paragraph");
    let lines = plain(&mut markdown, 80);
    let heading = lines.iter().position(|line| line.contains("Hello")).expect("heading");
    let empty_line_count = lines[heading + 1..]
        .iter()
        .position(|line| !line.is_empty())
        .expect("following paragraph");
    assert_eq!(empty_line_count, 1);
}

#[test]
fn does_not_add_trailing_blank_line_when_heading_is_last_block() {
    let _guard = lock();
    let mut markdown = markdown("# Hello");
    let lines = plain(&mut markdown, 80);
    assert_ne!(lines.last().cloned(), Some(JsString::default()));
}

#[test]
fn has_only_one_blank_line_between_blockquote_and_paragraph() {
    let _guard = lock();
    let mut markdown = markdown("hello world\n\n> This is a quote\n\nagain, hello world");
    let lines = plain(&mut markdown, 80);
    let quote = lines
        .iter()
        .position(|line| line.contains("This is a quote"))
        .expect("quote");
    let empty_line_count = lines[quote + 1..]
        .iter()
        .position(|line| !line.is_empty())
        .expect("following paragraph");
    assert_eq!(empty_line_count, 1);
}

#[test]
fn does_not_add_trailing_blank_line_when_blockquote_is_last_block() {
    let _guard = lock();
    let mut markdown = markdown("> This is a quote");
    let lines = plain(&mut markdown, 80);
    assert_ne!(lines.last().cloned(), Some(JsString::default()));
}

#[test]
fn applies_consistent_styling_to_lazy_continuation_blockquote() {
    let _guard = lock();
    let mut markdown = markdown_with(
        ">Foo\nbar",
        0,
        0,
        Some(DefaultTextStyle {
            color: Some(color_style(MAGENTA)),
            ..Default::default()
        }),
        MarkdownOptions::default(),
    );
    let lines = render(&mut markdown, 80);
    let plain_lines: Vec<JsString> = lines.iter().map(strip_sgr).collect();
    let quoted = plain_lines.iter().filter(|line| line.starts_with("│ ")).count();
    assert_eq!(quoted, 2, "{plain_lines:?}");
    let foo = lines.iter().find(|line| line.contains("Foo")).expect("Foo");
    let bar = lines.iter().find(|line| line.contains("bar")).expect("bar");
    assert!(foo.contains("\u{1b}[3m"), "{foo:?}");
    assert!(bar.contains("\u{1b}[3m"), "{bar:?}");
    assert!(!foo.contains("\u{1b}[35m"), "{foo:?}");
    assert!(!bar.contains("\u{1b}[35m"), "{bar:?}");
}

#[test]
fn applies_consistent_styling_to_explicit_multiline_blockquote() {
    let _guard = lock();
    let mut markdown = markdown_with(
        ">Foo\n>bar",
        0,
        0,
        Some(DefaultTextStyle {
            color: Some(color_style(CYAN)),
            ..Default::default()
        }),
        MarkdownOptions::default(),
    );
    let lines = render(&mut markdown, 80);
    let plain_lines: Vec<JsString> = lines.iter().map(strip_sgr).collect();
    let quoted = plain_lines.iter().filter(|line| line.starts_with("│ ")).count();
    assert_eq!(quoted, 2, "{plain_lines:?}");
    let foo = lines.iter().find(|line| line.contains("Foo")).expect("Foo");
    let bar = lines.iter().find(|line| line.contains("bar")).expect("bar");
    assert!(foo.contains("\u{1b}[3m"), "{foo:?}");
    assert!(bar.contains("\u{1b}[3m"), "{bar:?}");
    assert!(!foo.contains("\u{1b}[36m"), "{foo:?}");
    assert!(!bar.contains("\u{1b}[36m"), "{bar:?}");
}

#[test]
fn omits_blockquote_borders_when_the_viewport_cannot_fit_them() {
    let _guard = lock();
    let mut markdown = markdown("> x");
    assert_eq!(plain(&mut markdown, 2), vec!["x"]);
}

#[test]
fn renders_deeply_nested_blockquotes_without_exploding() {
    let _guard = lock();
    let source = ">".repeat(60) + "x";
    let mut markdown = markdown_with(&source, 1, 0, None, MarkdownOptions::default());
    let lines = plain(&mut markdown, 80);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].ends_with('x'), "{lines:?}");
}

#[test]
fn renders_list_content_inside_blockquotes() {
    let _guard = lock();
    let mut markdown = markdown("> 1. bla bla\n> - nested bullet");
    let lines = plain(&mut markdown, 80);
    let quoted: Vec<&JsString> = lines.iter().filter(|line| line.starts_with("│ ")).collect();
    assert!(quoted.iter().any(|line| line.contains("1. bla bla")), "{quoted:?}");
    assert!(quoted.iter().any(|line| line.contains("- nested bullet")), "{quoted:?}");
}

#[test]
fn keeps_marker_and_text_colors_distinct_in_quoted_lists() {
    let _guard = lock();
    let mut md = Markdown::new(
        "> - alpha beta gamma delta epsilon\n> 1. one two",
        0,
        0,
        Box::new(QuotedListTheme),
        None,
        MarkdownOptions::default(),
    );
    // Exact lines from the pinned TS renderer: marker color 33, quote text color 42.
    assert_eq!(
        render(&mut md, 22),
        vec![
            concat!(
                "\x1b[2m│ \x1b[22m\x1b[38;5;42m\x1b[3m",
                "\x1b[38;5;33m- \x1b[39m\x1b[38;5;42m\x1b[3malpha beta gamma\x1b[23m\x1b[39m  "
            ),
            "\x1b[2m│ \x1b[22m\x1b[38;5;42m\x1b[3m  delta epsilon\x1b[23m\x1b[39m     ",
            concat!(
                "\x1b[2m│ \x1b[22m\x1b[38;5;42m\x1b[3m",
                "\x1b[38;5;33m1. \x1b[39m\x1b[38;5;42m\x1b[3mone two\x1b[23m\x1b[39m          "
            ),
        ]
    );
}

#[test]
fn wraps_long_blockquote_lines_and_adds_border_to_each() {
    let _guard = lock();
    let long_text = "This is a very long blockquote line that should wrap to multiple lines when rendered";
    let mut markdown = markdown(&format!("> {long_text}"));
    let lines = plain(&mut markdown, 30);
    let content: Vec<&JsString> = lines.iter().filter(|line| !line.is_empty()).collect();
    assert!(content.len() > 1, "{content:?}");
    for line in &content {
        assert!(line.starts_with("│ "), "{line:?}");
    }
    let all_text = JsString::join(content, " ");
    assert!(all_text.contains("very long"));
    assert!(all_text.contains("blockquote"));
    assert!(all_text.contains("multiple"));
}

#[test]
fn properly_indents_wrapped_blockquote_lines_with_styling() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "> This is styled text that is long enough to wrap",
        0,
        0,
        Some(DefaultTextStyle {
            color: Some(color_style(YELLOW)),
            italic: true,
            ..Default::default()
        }),
        MarkdownOptions::default(),
    );
    let lines = render(&mut markdown, 25);
    let plain_lines: Vec<JsString> = lines.iter().map(|line| strip_sgr(line).trim_end()).collect();
    for line in plain_lines.iter().filter(|line| !line.is_empty()) {
        assert!(line.starts_with("│ "), "{line:?}");
    }
    let output = JsString::join(&lines, "\n");
    assert!(output.contains("\u{1b}[3m"));
    assert!(!output.contains("\u{1b}[33m"));
}

#[test]
fn renders_inline_formatting_inside_blockquotes_and_reapplies_quote_styling() {
    let _guard = lock();
    let mut markdown = markdown("> Quote with **bold** and `code`");
    let lines = render(&mut markdown, 80);
    let plain_lines: Vec<JsString> = lines.iter().map(strip_sgr).collect();
    assert!(plain_lines.iter().any(|line| line.starts_with("│ ")));
    let all_plain = JsString::join(&plain_lines, " ");
    assert!(all_plain.contains("Quote with"));
    assert!(all_plain.contains("bold"));
    assert!(all_plain.contains("code"));
    let output = JsString::join(&lines, "\n");
    assert!(output.contains("\u{1b}[1m"));
    assert!(output.contains("\u{1b}[33m"));
    assert!(output.contains("\u{1b}[3m"));
}

#[test]
fn preserves_heading_styling_after_inline_code() {
    let _guard = lock();
    let mut markdown = markdown("### Why `sourceInfo` should not be optional");
    let output = joined(&mut markdown, 80);
    assert!(output.contains("\u{1b}[33m"));
    let after_code = output.find("should not be optional").expect("text after code");
    let preceding = output.slice(after_code.saturating_sub(40), after_code);
    assert!(preceding.contains("\u{1b}[1m"), "{preceding:?}");
    assert!(preceding.contains("\u{1b}[36m"), "{preceding:?}");
}

#[test]
fn preserves_heading_styling_after_inline_code_for_h1() {
    let _guard = lock();
    let mut markdown = markdown("# Title with `code` inside");
    let output = joined(&mut markdown, 80);
    let after_code = output.find("inside").expect("text after code");
    let preceding = output.slice(after_code.saturating_sub(40), after_code);
    assert!(preceding.contains("\u{1b}[1m"), "{preceding:?}");
    assert!(preceding.contains("\u{1b}[36m"), "{preceding:?}");
    assert!(preceding.contains("\u{1b}[4m"), "{preceding:?}");
}

#[test]
fn does_not_leak_h1_underline_into_padding() {
    let _guard = lock();
    let markdown = markdown("# Important distinction from `open()`");
    let (terminal, handle) = concrete(80, 4);
    let tui = TUI::new(handle);
    tui.add_child(component(markdown));
    tui.start().expect("tui starts");
    tui.flush_pending().unwrap();
    terminal.borrow_mut().flush();

    let first_row = terminal.borrow().viewport()[0].clone();
    let content_width = first_row.trim_end().len();
    assert!(content_width > 0);
    for column in content_width..80 {
        assert!(
            !terminal.borrow().cell_underline(0, column),
            "underline at column {column}"
        );
    }
    tui.stop().unwrap();
}

#[test]
fn preserves_heading_styling_after_bold_text() {
    let _guard = lock();
    let mut markdown = markdown("## Heading with **bold** and more");
    let output = joined(&mut markdown, 80);
    let after_bold = output.find("and more").expect("text after bold");
    let preceding = output.slice(after_bold.saturating_sub(40), after_bold);
    assert!(preceding.contains("\u{1b}[1m"), "{preceding:?}");
    assert!(preceding.contains("\u{1b}[36m"), "{preceding:?}");
}

#[test]
fn renders_strikethrough() {
    let _guard = lock();
    let mut markdown = markdown("Use ~~strikethrough~~ here");
    let lines = render(&mut markdown, 80);
    let output = JsString::join(&lines, "\n");
    let plain_text = JsString::join(lines.iter().map(strip_sgr), " ");
    assert!(output.contains("\u{1b}[9m"));
    assert!(plain_text.contains("strikethrough"));
    assert!(!plain_text.contains("~~strikethrough~~"));
}

#[test]
fn keeps_single_tilde_as_plain_text() {
    let _guard = lock();
    let mut markdown = markdown("Use ~strikethrough~ literally");
    let lines = render(&mut markdown, 80);
    let output = JsString::join(&lines, "\n");
    let plain_text = JsString::join(lines.iter().map(strip_sgr), " ");
    assert!(plain_text.contains("~strikethrough~"));
    assert!(!output.contains("\u{1b}[9m"));
}

#[test]
fn does_not_duplicate_url_for_autolinked_emails() {
    let _guard = lock();
    without_hyperlinks();
    let mut markdown = markdown("Contact user@example.com for help");
    let plain_text = JsString::join(plain(&mut markdown, 80), " ");
    reset_capabilities_cache();
    assert!(plain_text.contains("user@example.com"));
    assert!(!plain_text.contains("mailto:"));
}

#[test]
fn does_not_duplicate_url_for_bare_urls() {
    let _guard = lock();
    without_hyperlinks();
    let mut markdown = markdown("Visit https://example.com for more");
    let plain_text = JsString::join(plain(&mut markdown, 80), " ");
    reset_capabilities_cache();
    assert_eq!(
        plain_text
            .units()
            .windows("https://example.com".len())
            .filter(|window| window.iter().copied().eq("https://example.com".encode_utf16()))
            .count(),
        1
    );
}

#[test]
fn shows_url_in_parentheses_when_hyperlinks_are_not_supported() {
    let _guard = lock();
    without_hyperlinks();
    let mut markdown = markdown("[click here](https://example.com)");
    let plain_text = JsString::join(plain(&mut markdown, 80), " ");
    reset_capabilities_cache();
    assert!(plain_text.contains("click here"));
    assert!(plain_text.contains("(https://example.com)"));
}

#[test]
fn shows_mailto_url_in_parentheses_when_hyperlinks_are_not_supported() {
    let _guard = lock();
    without_hyperlinks();
    let mut markdown = markdown("[Email me](mailto:test@example.com)");
    let plain_text = JsString::join(plain(&mut markdown, 80), " ");
    reset_capabilities_cache();
    assert!(plain_text.contains("Email me"));
    assert!(plain_text.contains("(mailto:test@example.com)"));
}

#[test]
fn emits_osc8_hyperlink_when_supported() {
    let _guard = lock();
    with_hyperlinks();
    let mut markdown = markdown("[click here](https://example.com)");
    let output = JsString::join(render(&mut markdown, 80), "");
    reset_capabilities_cache();
    assert!(output.contains("\u{1b}]8;;https://example.com\u{1b}\\"));
    assert!(output.contains("\u{1b}]8;;\u{1b}\\"));
    let without_osc = strip_osc8(&output);
    assert!(without_osc.contains("click here"));
    assert!(!without_osc.contains("(https://example.com)"));
}

#[test]
fn uses_osc8_for_mailto_links_when_supported() {
    let _guard = lock();
    with_hyperlinks();
    let mut markdown = markdown("[Email me](mailto:test@example.com)");
    let output = JsString::join(render(&mut markdown, 80), "");
    reset_capabilities_cache();
    assert!(output.contains("\u{1b}]8;;mailto:test@example.com\u{1b}\\"));
    assert!(output.contains("\u{1b}]8;;\u{1b}\\"));
}

#[test]
fn uses_osc8_for_bare_urls_when_supported() {
    let _guard = lock();
    with_hyperlinks();
    let mut markdown = markdown("Visit https://example.com for more");
    let output = JsString::join(render(&mut markdown, 80), "");
    reset_capabilities_cache();
    assert!(output.contains("\u{1b}]8;;https://example.com\u{1b}\\"));
    assert!(!strip_osc8(&output).contains("(https://example.com)"));
}

#[test]
fn renders_content_with_html_like_tags_as_text() {
    let _guard = lock();
    let mut markdown = markdown("This is text with <thinking>hidden content</thinking> that should be visible");
    let plain_text = JsString::join(plain(&mut markdown, 80), " ");
    assert!(
        plain_text.contains("hidden content") || plain_text.contains("<thinking>"),
        "{plain_text:?}"
    );
}

#[test]
fn renders_html_tags_in_code_blocks() {
    let _guard = lock();
    let mut markdown = markdown("```html\n<div>Some HTML</div>\n```");
    let output = JsString::join(plain(&mut markdown, 80), "\n");
    assert!(output.contains("<div>"));
    assert!(output.contains("</div>"));
}

#[test]
fn stabilizes_partial_closing_fence_rendering() {
    let _guard = lock();
    let cases = [
        ("```ts\nconst x = 1;\n``", vec!["```ts", "  const x = 1;", "```"]),
        (
            "```md\nnot a closing fence:\n``\n```",
            vec!["```md", "  not a closing fence:", "  ``", "```"],
        ),
        ("```ts\n``", vec!["```ts", "", "```"]),
        ("````\n```", vec!["```", "", "```"]),
        ("~~~~~\n~~~~", vec!["```", "", "```"]),
        (
            "```md\nnot a closing fence:\n``\n```\n\nafter",
            vec!["```md", "  not a closing fence:", "  ``", "```", "", "after"],
        ),
    ];
    for (input, expected) in cases {
        let mut markdown = markdown(input);
        assert_eq!(plain(&mut markdown, 80), expected, "{input:?}");
    }

    let mut indented_partial = markdown("intro\n\n  ```ts\n  x\n  ``");
    let mut indented_complete = markdown("intro\n\n  ```ts\n  x\n  ```");
    assert_eq!(render(&mut indented_partial, 80), render(&mut indented_complete, 80));

    let mut partial = markdown("```ts\nconst x = 1;\n``");
    let mut complete = markdown("```ts\nconst x = 1;\n```");
    assert_eq!(render(&mut partial, 80).len(), render(&mut complete, 80).len());
}

#[test]
fn identical_text_keeps_render_cache_but_append_and_resize_refresh_it() {
    let color = Rc::new(std::cell::Cell::new(44));
    let background = color.clone();
    let style = DefaultTextStyle {
        bg_color: Some(Box::new(move |text| {
            JsString::from(format!("\x1b[{}m", background.get())) + text + "\x1b[49m"
        })),
        ..DefaultTextStyle::default()
    };
    let mut md = markdown_with("first", 0, 0, Some(style), MarkdownOptions::default());
    let mut lines = md.render(8);
    assert_eq!(lines, ["\x1b[44mfirst   \x1b[49m"]);
    lines.clear();

    color.set(45);
    md.set_text("first");
    assert_eq!(md.render(8), ["\x1b[44mfirst   \x1b[49m"]);
    md.set_text("first!");
    assert_eq!(md.render(8), ["\x1b[45mfirst!  \x1b[49m"]);
    color.set(46);
    assert_eq!(md.render(9), ["\x1b[46mfirst!   \x1b[49m"]);
}

#[test]
fn incremental_text_change_updates_rendered_output() {
    let _guard = lock();
    let mut markdown = markdown("first paragraph");
    assert_eq!(plain(&mut markdown, 40), vec!["first paragraph"]);

    markdown.set_text("second paragraph");
    assert_eq!(plain(&mut markdown, 40), vec!["second paragraph"]);
}

#[test]
fn styled_words_wrap_without_leading_spaces_or_styles_in_background_padding() {
    let _guard = lock();
    let background = color_style(BG_BLUE);
    let style = DefaultTextStyle {
        bg_color: Some(background),
        ..DefaultTextStyle::default()
    };
    let mut markdown = markdown_with(
        "aaaa **bold** next ~~strk~~ more words",
        1,
        0,
        Some(style),
        MarkdownOptions::default(),
    );

    assert_eq!(
        render(&mut markdown, 11),
        vec![
            JsString::from("\x1b[44m aaaa \x1b[1mbold\x1b[22m \x1b[49m"),
            JsString::from("\x1b[44m next \x1b[9mstrk\x1b[29m \x1b[49m"),
            JsString::from("\x1b[44m more      \x1b[49m"),
            JsString::from("\x1b[44m words     \x1b[49m"),
        ]
    );
}

#[test]
fn theme_is_used_for_all_default_styles() {
    let _guard = lock();
    // Guard against accidentally wiring the wrong theme method.
    let theme = ChalkTheme;
    assert_eq!(theme.bold(&"x".into()), apply_chalk(&[markdown_theme::BOLD], "x"));
    assert_eq!(theme.hr(&"x".into()), apply_chalk(&[markdown_theme::DIM], "x"));
    assert_eq!(theme.code(&"x".into()), apply_chalk(&[YELLOW], "x"));
    assert_eq!(
        theme.quote_border(&"x".into()),
        apply_chalk(&[markdown_theme::DIM], "x")
    );
    assert_eq!(theme.list_bullet(&"x".into()), apply_chalk(&[CYAN], "x"));
    assert_eq!(
        theme.code_block(&"x".into()),
        apply_chalk(&[markdown_theme::GREEN], "x")
    );
    assert_eq!(
        theme.code_block_border(&"x".into()),
        apply_chalk(&[markdown_theme::DIM], "x")
    );
    assert_eq!(theme.link_url(&"x".into()), apply_chalk(&[markdown_theme::DIM], "x"));
    assert_eq!(
        theme.underline(&"x".into()),
        apply_chalk(&[markdown_theme::UNDERLINE], "x")
    );
    assert_eq!(
        theme.strikethrough(&"x".into()),
        apply_chalk(&[markdown_theme::STRIKETHROUGH], "x")
    );
    assert_eq!(theme.italic(&"x".into()), apply_chalk(&[markdown_theme::ITALIC], "x"));
    assert_eq!(
        theme.heading(&"x".into()),
        apply_chalk(&[markdown_theme::BOLD, CYAN], "x")
    );
}
