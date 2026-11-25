use pi_tui::components::input::{Input, InputOptions};
use pi_tui::utils::extract_ansi_code;

#[test]
fn ansi_offsets_are_native_utf16_units() {
    let ansi = extract_ansi_code("😀\x1b[31m", 2).expect("ESC follows two native UTF-16 units");
    assert_eq!(ansi.code, "\x1b[31m");
    assert_eq!(ansi.length, 5);
}

#[test]
fn input_replacement_clamps_cursor_to_grapheme_start() {
    let mut input = Input::new(InputOptions::default());
    input.handle_input("a");
    input.set_value("😀");
    assert_eq!(input.cursor(), 0);
    input.handle_input("x");
    assert_eq!(input.get_value().units(), &[u16::from(b'x'), 0xd83d, 0xde00]);
    assert_eq!(input.cursor(), 1);
}
