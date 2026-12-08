use pi_js_compat::js_json::JsString;
use pi_tui::utils::{visible_width, wrap_text_with_ansi};

#[test]
fn carries_style_into_a_long_word_but_preserves_an_explicit_blank_row() {
    assert_eq!(
        wrap_text_with_ansi("\x1b[31mcat hello\x1b[0m", 3),
        ["\x1b[31mcat", "\x1b[31mhel", "\x1b[31mlo\x1b[0m"]
    );
    assert_eq!(
        wrap_text_with_ansi("\x1b[31mcat\n\nhello\x1b[0m", 3),
        ["\x1b[31mcat", "\x1b[31m", "\x1b[31mhel", "\x1b[31mlo\x1b[0m"]
    );
}

#[test]
fn carries_link_into_a_long_word_without_an_empty_link_row() {
    for terminator in ["\x07", "\x1b\\"] {
        let open = format!("\x1b]8;;https://example.test{terminator}");
        let close = format!("\x1b]8;;{terminator}");
        let input = format!("{open}cat hello{close}");
        let expected = ["cat", "hel", "lo"].map(|part| format!("{open}{part}{close}"));
        assert_eq!(wrap_text_with_ansi(input, 3), expected.map(JsString::from));
    }
}

#[test]
fn keeps_a_semantic_marker_and_raw_utf16_on_the_first_word_fragment() {
    let marker = JsString::from("\x1b]133;A\x07");
    let surrogate = JsString::from_utf16(vec![0xd800]);
    let input = marker.clone() + "    he" + &surrogate + "lo";
    assert_eq!(
        wrap_text_with_ansi(input, 3),
        [marker + "he" + &surrogate + "l", JsString::from("o")]
    );
}

/// QA r74: an indented code line with one long word rendered its indentation as a blank row.
#[test]
fn keeps_indentation_in_front_of_a_long_word_instead_of_a_blank_row() {
    assert_eq!(wrap_text_with_ansi("    0123456789", 8), ["    0123", "456789"]);
    assert_eq!(
        wrap_text_with_ansi("  \x1b[36m    abcdefghij\x1b[39m", 8),
        ["  \x1b[36m    ab", "\x1b[36mcdefghij\x1b[39m"]
    );
    assert_eq!(wrap_text_with_ansi("ab 0123456789", 8), ["ab", "01234567", "89"]);
}

#[test]
fn omits_a_grapheme_that_is_wider_than_the_line() {
    assert_eq!(wrap_text_with_ansi("界", 1), vec![""]);
    assert_eq!(wrap_text_with_ansi("a界b", 1), vec!["a", "b"]);
    assert_eq!(wrap_text_with_ansi("a界b", 2), vec!["a", "界", "b"]);
}

#[test]
fn splits_lf_crlf_and_cr_lines_while_preserving_active_style() {
    assert_eq!(
        wrap_text_with_ansi("first\nsecond\r\nthird\rfourth", 80),
        vec!["first", "second", "third", "fourth"]
    );
    assert_eq!(
        wrap_text_with_ansi("\x1b[4mabc\ndef\x1b[24m", 10),
        vec!["\x1b[4mabc\x1b[24m", "\x1b[4mdef\x1b[24m"]
    );
}

#[test]
fn keeps_style_closures_on_the_line_that_drops_a_wrapping_space() {
    assert_eq!(
        wrap_text_with_ansi("aaaa \x1b[1mbold\x1b[22m next word", 9),
        vec!["aaaa \x1b[1mbold\x1b[22m", "next word"]
    );
    assert_eq!(
        wrap_text_with_ansi("aaaa\x1b[31m bbbb", 4),
        vec!["aaaa\x1b[31m", "\x1b[31mbbbb"]
    );
}

#[test]
fn trims_wrapping_spaces_before_line_end_resets() {
    assert_eq!(
        wrap_text_with_ansi("aaa\x1b[9m    abcdefghij\x1b[29m", 9),
        vec!["aaa\x1b[9m\x1b[29m", "\x1b[9mabcdefghi\x1b[29m", "\x1b[9mj\x1b[29m"]
    );
}

#[test]
fn restores_strikethrough_without_losing_background_color() {
    assert_eq!(
        wrap_text_with_ansi("\x1b[41;9mstrike me\x1b[0m", 6),
        vec!["\x1b[41;9mstrike\x1b[29m", "\x1b[9;41mme\x1b[0m"]
    );
}

#[test]
fn wrapped_hyperlinks_close_and_reopen_with_their_original_terminator() {
    let url = "https://example.test";
    let open = format!("\x1b]8;;{url}\x1b\\");
    let close = "\x1b]8;;\x1b\\";
    let input = format!("{open}0123456789{close}");
    let lines = wrap_text_with_ansi(input, 6);

    assert!(lines.len() > 1);
    for line in &lines[..lines.len() - 1] {
        assert!(line.ends_with(close), "{line:?}");
    }
    assert!(lines.iter().skip(1).all(|line| line.contains(&open)));

    let bel_open = format!("\x1b]8;;https://example.test/{}\x07", "a".repeat(32));
    let bel_input = format!("{bel_open}https://example.test/{}\x1b]8;;\x07", "a".repeat(32));
    let bel_lines = wrap_text_with_ansi(bel_input, 20);
    assert!(bel_lines.len() > 1);
    for line in &bel_lines {
        assert!(line.contains(&bel_open), "{line:?}");
        assert!(!line.contains("\x1b\\"));
    }
    assert!(
        bel_lines[..bel_lines.len() - 1]
            .iter()
            .all(|line| line.ends_with("\x1b]8;;\x07"))
    );
}

#[test]
fn styled_whitespace_never_exceeds_the_line_width() {
    for text in [
        format!("\x1b[41m{}\x1b[0m", " ".repeat(20)),
        format!("ab\x1b[41m{}\x1b[49mcd", " ".repeat(20)),
        format!("\x1b[33m{}x\x1b[39m", " ".repeat(20)),
    ] {
        assert!(
            wrap_text_with_ansi(text, 10)
                .iter()
                .all(|line| visible_width(line) <= 10)
        );
    }
}
