use pi_tui::components::input::{Input, InputOptions};
use pi_tui::utils::extract_ansi_code;

#[test]
fn ansi_offsets_are_native_utf16_units() {
    let ansi = extract_ansi_code("😀\x1b[31m", 2).expect("ESC follows two native UTF-16 units");
    assert_eq!(ansi.code, "\x1b[31m");
    assert_eq!(ansi.length, 5);
}

#[test]
fn input_replacement_places_cursor_after_utf16_surrogate_pair() {
    let mut input = Input::new(InputOptions::default());
    input.set_value("hello");
    input.handle_input("\x01");
    input.handle_input("\x1b[C");
    assert_eq!(input.cursor(), 1);
    input.set_value("😀");
    assert_eq!(input.cursor(), 2);
    input.handle_input("x");
    assert_eq!(input.get_value().units(), &[0xd83d, 0xde00, u16::from(b'x')]);
    assert_eq!(input.cursor(), 3);
}
