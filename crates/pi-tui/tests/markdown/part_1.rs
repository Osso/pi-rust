//! Markdown mermaid, HTML, and list rendering.

use super::*;

#[test]
fn mermaid_diagram_renders_as_art() {
    let mut md = markdown("```mermaid\nflowchart LR\n  A[Start] --> B[Done]\n```");
    md.set_mermaid_rendering(true, false);
    assert!(plain(&mut md, 80).iter().any(|line| line.contains("───▶")));
}

#[test]
fn mermaid_styles_semantic_spans_inside_code_style() {
    let mut md = Markdown::new(
        "```mermaid\nflowchart LR\n A[Start] --> B[Done]\n```",
        0,
        0,
        Box::new(MermaidTheme),
        None,
        MarkdownOptions::default(),
    );
    md.set_mermaid_rendering(true, false);
    let output = joined(&mut md, 80);
    assert!(output.contains("\x1b[33m"));
    assert!(output.contains("\x1b[90m"));
    assert!(output.contains("\x1b[36m"));
    assert!(output.contains("\x1b[35m"));
}

#[test]
fn mermaid_mode_changes_invalidate_cached_tokens() {
    let mut md = markdown("```mermaid\nflowchart LR\n A[Foo]:::highlight --> B[Bar]\n```");
    assert!(joined(&mut md, 80).contains("```mermaid"));
    md.set_mermaid_rendering(true, true);
    assert!(joined(&mut md, 80).contains("Foo"));
    assert!(!joined(&mut md, 80).contains("```mermaid"));
    md.set_mermaid_rendering(true, false);
    assert!(joined(&mut md, 80).contains("Mermaid diagram not rendered"));
    md.set_mermaid_rendering(false, false);
    assert!(!joined(&mut md, 80).contains("Mermaid diagram not rendered"));
}

#[test]
fn mermaid_preserves_non_scalar_code() {
    let mut text = JsString::from("```mermaid\nflowchart LR\n A[");
    text.push_unit(0xd800);
    text.push_str("] --> B\n```");
    let mut md = Markdown::new(text, 0, 0, Box::new(ChalkTheme), None, MarkdownOptions::default());
    md.set_mermaid_rendering(true, false);
    let output = joined(&mut md, 80);
    assert!(output.units().contains(&0xd800));
    assert!(output.contains("```mermaid"));
}

#[test]
fn hides_html_comments() {
    let _guard = lock();
    let mut markdown = markdown("alpha\n\n<!-- -->\n\nbeta");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line == "alpha"));
    assert!(lines.iter().any(|line| line == "beta"));
    assert!(!lines.iter().any(|line| line.contains("<!--")));
}

#[test]
fn strips_mixed_and_unclosed_html_comments_without_dropping_visible_text() {
    let _guard = lock();
    let mut mixed = markdown("- <!-- start -->visible<!-- end -->\n\n<!-- a -->block text<!-- b -->");
    let lines = plain(&mut mixed, 80);
    assert!(lines.iter().any(|line| line == "- visible"), "{lines:?}");
    assert!(lines.iter().any(|line| line == "block text"), "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("<!--")), "{lines:?}");

    let mut unclosed = markdown("<div>visible<!-- unclosed\nhidden");
    let lines = plain(&mut unclosed, 80);
    assert!(lines.iter().any(|line| line.contains("<div>visible")), "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("hidden")), "{lines:?}");
}

#[test]
fn returns_a_stable_empty_line_for_comment_only_markdown() {
    let _guard = lock();
    let mut markdown = markdown("<!-- hidden -->");
    assert_eq!(render(&mut markdown, 40), vec![JsString::default()]);
    assert_eq!(render(&mut markdown, 40), vec![JsString::default()]);
}

#[test]
fn strips_terminal_controls_but_preserves_sgr_and_content() {
    let _guard = lock();
    let source =
        "hello\x1b[1A\x1b[?25l\x1b]0;owned\x07world \x1b[31mred\x1b[39m\r\n\n<b>\x1b[2Jbold\x1b]52;c;cGk=\x07</b>";
    let mut markdown = markdown(source);
    let output = JsString::join(render(&mut markdown, 80), "\n");

    assert!(!output.contains("\x1b]"), "{output:?}");
    assert!(!output.contains("\x1b[2J"), "{output:?}");
    assert!(!output.contains("\x07"), "{output:?}");
    assert!(!output.contains("\r"), "{output:?}");
    assert!(output.contains("\x1b[31mred\x1b[39m"), "{output:?}");
    assert_eq!(plain(&mut markdown, 80), vec!["helloworld red", "", "<b>bold</b>"]);
}

#[test]
fn expands_tabs_after_removing_c1_terminal_controls() {
    let _guard = lock();
    let mut markdown = markdown("left\tright\u{0085}!");
    assert_eq!(plain(&mut markdown, 40), vec!["left   right!"]);
}

#[test]
fn renders_non_comment_html_as_plain_text() {
    let _guard = lock();
    let mut markdown = markdown("<span>visible</span>");
    assert_eq!(plain(&mut markdown, 80), vec!["<span>visible</span>"]);
}

#[test]
fn renders_simple_nested_list() {
    let _guard = lock();
    let mut markdown = markdown("- Item 1\n  - Nested 1.1\n  - Nested 1.2\n- Item 2");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("- Item 1")));
    assert!(lines.iter().any(|line| line.contains("    - Nested 1.1")));
    assert!(lines.iter().any(|line| line.contains("    - Nested 1.2")));
    assert!(lines.iter().any(|line| line.contains("- Item 2")));
}

#[test]
fn renders_deeply_nested_list() {
    let _guard = lock();
    let mut markdown = markdown("- Level 1\n  - Level 2\n    - Level 3\n      - Level 4");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("- Level 1")));
    assert!(lines.iter().any(|line| line.contains("    - Level 2")));
    assert!(lines.iter().any(|line| line.contains("        - Level 3")));
    assert!(lines.iter().any(|line| line.contains("            - Level 4")));
}

#[test]
fn renders_ordered_nested_list() {
    let _guard = lock();
    let mut markdown = markdown("1. First\n   1. Nested first\n   2. Nested second\n2. Second");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("1. First")));
    assert!(lines.iter().any(|line| line.contains("    1. Nested first")));
    assert!(lines.iter().any(|line| line.contains("    2. Nested second")));
    assert!(lines.iter().any(|line| line.contains("2. Second")));
}

#[test]
fn normalizes_ordered_list_markers_by_default() {
    let _guard = lock();
    let mut markdown = markdown("1. alpha\n1. beta\n1. gamma");
    assert_eq!(plain(&mut markdown, 80), vec!["1. alpha", "2. beta", "3. gamma"]);
}

#[test]
fn preserves_the_source_marker_of_an_empty_ordered_item() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "3) three\n8)",
        0,
        0,
        None,
        MarkdownOptions {
            preserve_ordered_list_markers: true,
            ..MarkdownOptions::default()
        },
    );

    assert_eq!(plain(&mut markdown, 80), vec!["3) three", "8)"]);
}

#[test]
fn keeps_the_parent_bullet_when_a_nested_list_is_the_first_child() {
    let _guard = lock();
    let mut markdown = markdown("- - child\n- sibling");
    assert_eq!(plain(&mut markdown, 80), vec!["-", "    - child", "- sibling"]);
}

#[test]
fn preserves_source_list_markers_when_configured() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "  4. forth\n  3. third\n\n10) ten\n7) seven\n\n+ plus\n* star\n- minus\n+",
        0,
        0,
        None,
        MarkdownOptions {
            preserve_ordered_list_markers: true,
            ..Default::default()
        },
    );
    assert_eq!(
        plain(&mut markdown, 80),
        vec![
            "4. forth", "3. third", "", "10) ten", "7) seven", "", "+ plus", "* star", "- minus", "+",
        ]
    );
}

#[test]
fn renders_mixed_ordered_and_unordered_nested_lists() {
    let _guard = lock();
    let mut markdown =
        markdown("1. Ordered item\n   - Unordered nested\n   - Another nested\n2. Second ordered\n   - More nested");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("1. Ordered item")));
    assert!(lines.iter().any(|line| line.contains("    - Unordered nested")));
    assert!(lines.iter().any(|line| line.contains("2. Second ordered")));
}

#[test]
fn renders_blank_lines_between_loose_list_items() {
    let _guard = lock();
    let mut markdown = markdown(
        "1. Lorem ipsum dolor sit amet.\n\n   Ut enim ad minim veniam.\n\n2. Duis aute irure dolor.\n\n   Excepteur sint occaecat cupidatat.\n\n3. Beep boop",
    );
    assert_eq!(
        plain(&mut markdown, 80),
        vec![
            "1. Lorem ipsum dolor sit amet.",
            "",
            "   Ut enim ad minim veniam.",
            "",
            "2. Duis aute irure dolor.",
            "",
            "   Excepteur sint occaecat cupidatat.",
            "",
            "3. Beep boop",
        ]
    );
}

#[test]
fn renders_empty_item_before_a_blank_line_and_another_item() {
    let _guard = lock();
    let mut markdown = markdown("-\n\n- next");
    assert_eq!(plain(&mut markdown, 20), vec!["-", "", "- next"]);
}

#[test]
fn separates_lists_of_the_same_marker_by_a_horizontal_rule() {
    let _guard = lock();
    let mut markdown = markdown("- first\n- - -\n- second");
    assert_eq!(
        plain(&mut markdown, 10),
        vec!["- first", "", "──────────", "", "- second"]
    );
}

#[test]
fn separates_a_list_from_a_following_heading_or_code_fence() {
    let _guard = lock();
    let mut heading = markdown("- a\n- b\n## Head");
    let mut fence = markdown("- a\n- b\n```\nx\n```");

    assert_eq!(plain(&mut heading, 40), vec!["- a", "- b", "", "Head"]);
    assert_eq!(plain(&mut fence, 40), vec!["- a", "- b", "", "```", "  x", "```"]);
}

#[test]
fn renders_task_list_markers() {
    let _guard = lock();
    let mut markdown = markdown("- [ ] beep\n- [x] boop");
    assert_eq!(plain(&mut markdown, 80), vec!["- [ ] beep", "- [x] boop"]);
}

#[test]
fn maintains_numbering_when_code_blocks_are_not_indented() {
    let _guard = lock();
    let mut markdown = markdown(
        "1. First item\n\n```typescript\n// code block\n```\n\n2. Second item\n\n```typescript\n// another code block\n```\n\n3. Third item",
    );
    let lines: Vec<JsString> = render(&mut markdown, 80)
        .into_iter()
        .map(|line| strip_sgr(&line).trim())
        .collect();
    let numbered: Vec<&JsString> = lines
        .iter()
        .filter(|line| line.units().first().is_some_and(|unit| (48..=57).contains(unit)))
        .collect();
    assert_eq!(numbered.len(), 3, "{numbered:?}");
    assert!(numbered[0].starts_with("1."), "{numbered:?}");
    assert!(numbered[1].starts_with("2."), "{numbered:?}");
    assert!(numbered[2].starts_with("3."), "{numbered:?}");
}

#[test]
fn indents_wrapped_unordered_list_lines() {
    let _guard = lock();
    let mut markdown = markdown("- alpha beta gamma delta epsilon");
    assert_eq!(plain(&mut markdown, 20), vec!["- alpha beta gamma", "  delta epsilon"]);
}

#[test]
fn indents_wrapped_ordered_list_lines() {
    let _guard = lock();
    let mut markdown = markdown("1. alpha beta gamma delta epsilon");
    assert_eq!(
        plain(&mut markdown, 20),
        vec!["1. alpha beta gamma", "   delta epsilon"]
    );
}

#[test]
fn indents_wrapped_ordered_list_lines_with_multi_digit_markers() {
    let _guard = lock();
    let mut markdown = markdown("10. alpha beta gamma delta epsilon");
    assert_eq!(
        plain(&mut markdown, 21),
        vec!["10. alpha beta gamma", "    delta epsilon"]
    );
}

#[test]
fn indents_wrapped_nested_list_lines() {
    let _guard = lock();
    let mut markdown = markdown("- parent\n  - alpha beta gamma delta epsilon");
    assert_eq!(
        plain(&mut markdown, 24),
        vec!["- parent", "    - alpha beta gamma", "      delta epsilon"]
    );
}

#[test]
fn indents_wrapped_nested_list_lines_under_ordered_parents() {
    let _guard = lock();
    let mut markdown = markdown("1. parent\n   - alpha beta gamma delta epsilon");
    assert_eq!(
        plain(&mut markdown, 24),
        vec!["1. parent", "    - alpha beta gamma", "      delta epsilon"]
    );
}

#[test]
fn renders_and_wraps_blockquotes_inside_list_items() {
    let _guard = lock();
    let mut markdown = markdown("- > alpha beta gamma delta epsilon zeta");
    assert_eq!(
        plain(&mut markdown, 24),
        vec!["- │ alpha beta gamma", "  │ delta epsilon zeta"]
    );
}

#[test]
fn renders_and_wraps_code_blocks_inside_list_items() {
    let _guard = lock();
    let mut markdown = markdown("- ```ts\n  alpha beta gamma delta epsilon zeta\n  ```");
    assert_eq!(
        plain(&mut markdown, 24),
        vec!["- ```ts", "    alpha beta gamma", "  delta epsilon zeta", "  ```"]
    );
}
