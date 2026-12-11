//! Markdown table rendering.

use super::*;

#[test]
fn renders_simple_table() {
    let _guard = lock();
    let mut markdown = markdown("| Name | Age |\n| --- | --- |\n| Alice | 30 |\n| Bob | 25 |");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("Name")));
    assert!(lines.iter().any(|line| line.contains("Age")));
    assert!(lines.iter().any(|line| line.contains("Alice")));
    assert!(lines.iter().any(|line| line.contains("Bob")));
    assert!(lines.iter().any(|line| line.contains("│")));
    assert!(lines.iter().any(|line| line.contains("─")));
}

#[test]
fn renders_row_dividers_between_data_rows() {
    let _guard = lock();
    let mut markdown = markdown("| Name | Age |\n| --- | --- |\n| Alice | 30 |\n| Bob | 25 |");
    let lines = plain(&mut markdown, 80);
    let dividers = lines.iter().filter(|line| line.contains("┼")).count();
    assert_eq!(dividers, 2);
}

#[test]
fn keeps_column_width_at_least_the_longest_word() {
    let _guard = lock();
    let longest_word = "superlongword";
    let mut markdown = markdown(&format!(
        "| Column One | Column Two |\n| --- | --- |\n| {longest_word} short | otherword |\n| small | tiny |"
    ));
    let lines = plain(&mut markdown, 32);
    let data_line = lines.iter().find(|line| line.contains(longest_word)).expect("data row");
    let segments: Vec<JsString> = data_line.split('│').collect();
    let first_segment = &segments[1];
    let first_column_width = first_segment.len() - 2;
    assert!(
        first_column_width >= longest_word.len(),
        "{first_column_width} < {}",
        longest_word.len()
    );
}

#[test]
fn renders_table_with_alignment() {
    let _guard = lock();
    let mut markdown =
        markdown("| Left | Center | Right |\n| :--- | :---: | ---: |\n| A | B | C |\n| Long text | Middle | End |");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("Left")));
    assert!(lines.iter().any(|line| line.contains("Center")));
    assert!(lines.iter().any(|line| line.contains("Right")));
    assert!(lines.iter().any(|line| line.contains("Long text")));
}

#[test]
fn table_cells_follow_left_center_and_right_alignment() {
    let _guard = lock();
    let mut markdown = markdown("| Left | Center | Right |\n| :--- | :---: | ---: |\n| A | B | C |");
    let lines = plain(&mut markdown, 80);
    assert!(lines.contains(&"│ A    │   B    │     C │".into()), "{lines:?}");
}

#[test]
fn handles_tables_with_varying_column_widths() {
    let _guard = lock();
    let mut markdown = markdown(
        "| Short | Very long column header |\n| --- | --- |\n| A | This is a much longer cell content |\n| B | Short |",
    );
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("Very long column header")));
    assert!(
        lines
            .iter()
            .any(|line| line.contains("This is a much longer cell content"))
    );
}

#[test]
fn keeps_wide_character_columns_visible_when_a_long_cell_wraps() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "| File | 状 |\n| --- | ---: |\n| very-long-fixture-filename.txt | 済 |",
        1,
        0,
        None,
        MarkdownOptions::default(),
    );
    let lines = plain(&mut markdown, 36);

    for line in &lines {
        assert!(visible_width(line) <= 36, "line exceeds width: {line:?}");
    }
    assert!(lines.iter().any(|line| line.ends_with("│ 状 │")), "{lines:?}");
    assert!(lines.iter().any(|line| line.ends_with("│ 済 │")), "{lines:?}");
}

#[test]
fn preserves_all_cells_when_wide_table_columns_cannot_fit() {
    let _guard = lock();
    let mut markdown = markdown(
        "| A | B | C | D | E | F | G | H | I |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n| 東 | 京 | 大 | 阪 | 名 | 古 | 屋 | 山 | 口 |",
    );
    for width in [40, 46, 80, 120] {
        let lines = plain(&mut markdown, width);
        for line in &lines {
            assert!(visible_width(line) <= width, "line exceeds {width} cells: {line:?}");
        }
        let output = JsString::join(&lines, "\n");
        for value in "東京大阪名古屋山口".chars() {
            assert!(output.contains(value), "missing {value} at width {width}: {output:?}");
        }
        if width >= 46 {
            assert!(
                lines.contains(&"│ 東 │ 京 │ 大 │ 阪 │ 名 │ 古 │ 屋 │ 山 │ 口 │".into()),
                "{lines:?}"
            );
        }
    }
}

#[test]
fn wrapped_table_code_does_not_color_the_next_cell() {
    let _guard = lock();
    let mut markdown = markdown("| Code | Note |\n| --- | --- |\n| `abcdefghijklmnopqrstuv` | ok |");
    let output = JsString::join(render(&mut markdown, 24), "\n");
    let ok_position = output.find("ok").expect("plain cell");
    let before_plain_cell = output.slice(0, ok_position).to_utf8().expect("valid output");
    let code_start = before_plain_cell.rfind("\x1b[33m").expect("inline code color");
    let code_reset = before_plain_cell
        .rfind("\x1b[22;23;24;25;27;28;29;39m")
        .unwrap_or_else(|| panic!("inline code color reset missing from {output:?}"));

    assert!(code_reset > code_start, "{before_plain_cell:?}");
}

#[test]
fn wraps_table_links_without_leaking_link_style_into_borders_or_plain_cells() {
    let _guard = lock();
    let source =
        "| Link | Plain |\n| --- | --- |\n| [**one two three four five six**](https://example.com) | normal text |";
    let mut markdown = markdown(source);
    let output = JsString::join(render(&mut markdown, 24), "\n");
    let plain_position = output.find("norm").expect("plain cell");
    let before_plain_cell = output.slice(0, plain_position).to_utf8().expect("valid output");
    let link_start = before_plain_cell.rfind("\x1b[34m").expect("link color");
    let link_reset = before_plain_cell
        .rfind("\x1b[22;23;24;25;27;28;29;39m")
        .unwrap_or_else(|| panic!("link color reset missing from {output:?}"));

    assert!(link_reset > link_start, "{before_plain_cell:?}");
}

#[test]
fn wraps_links_in_blockquote_tables_and_restores_quote_style() {
    let _guard = lock();
    let source =
        "> | Link | Plain |\n> | --- | --- |\n> | [one two three four five six](https://example.com) | normal text |";
    let mut markdown = markdown(source);
    let output = JsString::join(render(&mut markdown, 28), "\n");
    let plain_position = output.find("norm").expect("plain cell");
    let before_plain_cell = output.slice(0, plain_position).to_utf8().expect("valid output");
    let quote_style = before_plain_cell.rfind("\x1b[3m").expect("quote style");
    let border = before_plain_cell.rfind("│ ").expect("table border");

    let quote_reset = before_plain_cell.rfind("\x1b[23m").unwrap_or(0);
    assert!(quote_style < border, "{before_plain_cell:?}");
    assert!(quote_style > quote_reset, "{output:?}");
}

#[test]
fn keeps_empty_table_columns_within_the_available_width() {
    let _guard = lock();
    let mut markdown = markdown("| | A |\n| --- | --- |\n| | BC |");
    let lines = plain(&mut markdown, 9);

    for line in &lines {
        assert!(visible_width(line) <= 9, "line exceeds width: {line:?}");
        if !line.is_empty() {
            assert!(
                ["│", "├", "┌", "└"].iter().any(|prefix| line.starts_with(*prefix)),
                "{line:?}"
            );
            assert!(
                ["│", "┤", "┐", "┘"].iter().any(|suffix| line.ends_with(*suffix)),
                "{line:?}"
            );
        }
    }
}

#[test]
fn wraps_table_cells_when_table_exceeds_available_width() {
    let _guard = lock();
    let mut markdown = markdown(
        "| Command | Description | Example |\n| --- | --- | --- |\n| npm install | Install all dependencies | npm install |\n| npm run build | Build the project | npm run build |",
    );
    let lines = plain(&mut markdown, 50);
    for line in &lines {
        assert!(
            char::decode_utf16(line.units().iter().copied()).count() <= 50,
            "line exceeds width: {line:?}"
        );
    }
    let all_text = JsString::join(&lines, " ");
    assert!(all_text.contains("Command"));
    assert!(all_text.contains("Description"));
    assert!(all_text.contains("npm install"));
    assert!(all_text.contains("Install"));
}

#[test]
fn wraps_long_cell_content_to_multiple_lines() {
    let _guard = lock();
    let mut markdown = markdown("| Header |\n| --- |\n| This is a very long cell content that should wrap |");
    let lines = plain(&mut markdown, 25);
    let data_rows = lines
        .iter()
        .filter(|line| line.starts_with('│') && !line.contains('─'))
        .count();
    assert!(data_rows > 2, "{data_rows}");
    let all_text = JsString::join(&lines, " ");
    assert!(all_text.contains("very long"));
    assert!(all_text.contains("cell content"));
    assert!(all_text.contains("should wrap"));
}

#[test]
fn wraps_long_unbroken_tokens_inside_table_cells() {
    let _guard = lock();
    set_capabilities(TerminalCapabilities {
        images: None,
        true_color: false,
        hyperlinks: false,
    });
    let url = "https://example.com/this/is/a/very/long/url/that/should/wrap";
    let mut markdown = markdown(&format!("| Value |\n| --- |\n| prefix {url} |"));
    let width = 30;
    let lines = plain(&mut markdown, width);
    reset_capabilities_cache();
    for line in &lines {
        assert!(
            char::decode_utf16(line.units().iter().copied()).count() <= width,
            "line exceeds width: {line:?}"
        );
    }
    let table_lines: Vec<&JsString> = lines.iter().filter(|line| line.starts_with('│')).collect();
    assert!(!table_lines.is_empty());
    for line in table_lines {
        assert_eq!(
            line.units().iter().filter(|unit| **unit == 0x2502).count(),
            2,
            "{line:?}"
        );
    }
    let joined = JsString::join(&lines, "");
    let extracted = JsString::from_utf16(
        joined
            .units()
            .iter()
            .copied()
            .filter(|unit| {
                ![0x2502, 0x251c, 0x2524, 0x2500].contains(unit) && !pi_js_compat::string::is_js_whitespace_unit(*unit)
            })
            .collect(),
    );
    assert!(extracted.contains("prefix"));
    assert!(extracted.contains(url));
}

#[test]
fn wraps_styled_inline_code_inside_table_cells_without_breaking_borders() {
    let _guard = lock();
    let mut markdown = markdown("| Code |\n| --- |\n| `averyveryveryverylongidentifier` |");
    let width = 20;
    let lines = render(&mut markdown, width);
    assert!(JsString::join(&lines, "\n").contains("\u{1b}[33m"));
    let plain_lines: Vec<JsString> = lines.iter().map(|line| strip_sgr(line).trim_end()).collect();
    for line in &plain_lines {
        assert!(
            char::decode_utf16(line.units().iter().copied()).count() <= width,
            "line exceeds width: {line:?}"
        );
    }
    for line in plain_lines.iter().filter(|line| line.starts_with('│')) {
        assert_eq!(
            line.units().iter().filter(|unit| **unit == 0x2502).count(),
            2,
            "{line:?}"
        );
    }
}

#[test]
fn handles_extremely_narrow_width_gracefully() {
    let _guard = lock();
    let mut markdown = markdown("| A | B | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |");
    let lines = plain(&mut markdown, 15);
    assert!(!lines.is_empty());
    for line in &lines {
        assert!(
            char::decode_utf16(line.units().iter().copied()).count() <= 15,
            "line exceeds width: {line:?}"
        );
    }
}

#[test]
fn renders_table_correctly_when_it_fits_naturally() {
    let _guard = lock();
    let mut markdown = markdown("| A | B |\n| --- | --- |\n| 1 | 2 |");
    let lines = plain(&mut markdown, 80);
    let header = lines
        .iter()
        .find(|line| line.contains('A') && line.contains('B'))
        .expect("header row");
    assert!(header.contains('│'));
    assert!(lines.iter().any(|line| line.contains('├') && line.contains('┼')));
    assert!(lines.iter().any(|line| line.contains('1') && line.contains('2')));
}

#[test]
fn shrinks_horizontal_padding_to_fit_narrow_markdown_widths() {
    let _guard = lock();
    let mut markdown = markdown_with("x", 5, 0, None, MarkdownOptions::default());
    let lines = plain(&mut markdown, 4);
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|line| visible_width(line) <= 4), "{lines:?}");
    assert!(JsString::join(&lines, " ").contains('x'));
}

#[test]
fn respects_padding_x_when_calculating_table_width() {
    let _guard = lock();
    let mut markdown = markdown_with(
        "| Column One | Column Two |\n| --- | --- |\n| Data 1 | Data 2 |",
        2,
        0,
        None,
        MarkdownOptions::default(),
    );
    let lines = plain(&mut markdown, 40);
    for line in &lines {
        assert!(
            char::decode_utf16(line.units().iter().copied()).count() <= 40,
            "line exceeds width: {line:?}"
        );
    }
    let table_row = lines.iter().find(|line| line.contains('│')).expect("table row");
    assert!(table_row.starts_with("  "));
}

#[test]
fn does_not_add_trailing_blank_line_when_table_is_last_block() {
    let _guard = lock();
    let mut markdown = markdown("| Name |\n| --- |\n| Alice |");
    let lines = plain(&mut markdown, 80);
    assert_ne!(lines.last().cloned(), Some(JsString::default()));
}

#[test]
fn renders_lists_and_tables_together() {
    let _guard = lock();
    let mut markdown =
        markdown("# Test Document\n\n- Item 1\n  - Nested item\n- Item 2\n\n| Col1 | Col2 |\n| --- | --- |\n| A | B |");
    let lines = plain(&mut markdown, 80);
    assert!(lines.iter().any(|line| line.contains("Test Document")));
    assert!(lines.iter().any(|line| line.contains("- Item 1")));
    assert!(lines.iter().any(|line| line.contains("    - Nested item")));
    assert!(lines.iter().any(|line| line.contains("Col1")));
    assert!(lines.iter().any(|line| line.contains('│')));
}
