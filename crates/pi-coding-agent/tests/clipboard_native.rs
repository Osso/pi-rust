use pi_coding_agent::utils::clipboard_native::display_available;

#[test]
fn requires_a_display_on_linux() {
    assert!(display_available(false, None, None));
    assert!(!display_available(true, None, None));
    assert!(display_available(true, Some(":0"), None));
    assert!(display_available(true, None, Some("wayland-0")));
    assert!(!display_available(true, Some(""), Some("")));
}
