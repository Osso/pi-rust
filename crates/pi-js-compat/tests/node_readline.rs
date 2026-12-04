use pi_js_compat::node_readline::LineBuffer;

#[test]
fn utf8_and_crlf_survive_separate_input_chunks() {
    let mut lines = LineBuffer::default();
    assert!(!lines.feed(&[0xe2], None));
    assert!(!lines.feed(&[0x82, 0xac, b'\r'], None));
    assert!(!lines.feed(b"\ntail", None));
    assert_eq!(lines.finish(), ["€", "tail"]);
}

#[test]
fn taking_completed_lines_retains_partial_data_and_crlf_state() {
    let mut lines = LineBuffer::default();
    assert!(!lines.feed(b"first\npart", None));
    assert_eq!(lines.take_completed_lines(), ["first"]);
    assert!(lines.take_completed_lines().is_empty());
    assert!(!lines.feed(b"ial\r", None));
    assert_eq!(lines.take_completed_lines(), ["partial"]);
    assert!(!lines.feed(b"\nlast", None));
    assert!(lines.take_completed_lines().is_empty());
    assert_eq!(lines.finish(), ["last"]);
}

#[test]
fn malformed_bytes_and_empty_cr_lines_keep_node_repair_semantics() {
    let mut lines = LineBuffer::default();
    assert!(!lines.feed(&[b'a', 255, b'\r', b'\r'], None));
    assert_eq!(lines.finish(), ["a�", ""]);
}

#[test]
fn initial_crlf_and_mixed_delimiters_preserve_empty_lines() {
    let mut lines = LineBuffer::default();
    assert!(!lines.feed(b"\r\n\nfirst\rsecond\r\n\r", None));
    assert_eq!(lines.take_completed_lines(), ["", "", "first", "second", ""]);
    assert!(!lines.feed(b"", None));
    assert!(!lines.feed(b"\n", None));
    assert!(lines.finish().is_empty());
}

#[test]
fn line_limit_stops_at_delimiter_and_preserves_crlf_state() {
    let mut lines = LineBuffer::default();
    assert!(!lines.feed(b"par", Some(2.0)));
    assert!(lines.feed(b"tial\nsecond\rdiscarded", Some(2.0)));
    assert_eq!(lines.take_completed_lines(), ["partial", "second"]);
    assert!(!lines.feed(b"", Some(1.0)));
    assert!(!lines.feed(b"\nlast", Some(1.0)));
    assert!(lines.take_completed_lines().is_empty());
    assert_eq!(lines.finish(), ["last"]);
}

#[test]
fn zero_line_limit_is_checked_only_after_a_completed_line() {
    let mut lines = LineBuffer::default();
    assert!(!lines.feed(b"", Some(0.0)));
    assert!(!lines.feed(b"partial", Some(0.0)));
    assert!(lines.feed(b"\nignored", Some(0.0)));
    assert_eq!(lines.finish(), ["partial"]);
}
