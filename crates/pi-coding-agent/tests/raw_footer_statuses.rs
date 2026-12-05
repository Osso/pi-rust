#[test]
fn footer_status_trimming_does_not_treat_next_line_control_as_js_whitespace() {
    assert_eq!(
        pi_coding_agent::utils::footer_status::sanitize_footer_status_text("\u{85}"),
        "\u{85}"
    );
}
