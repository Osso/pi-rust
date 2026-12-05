use pi_js_compat::js_json::JsString;

#[test]
fn process_terminal_routes_native_stdin_units_and_paste_without_encoding() {
    use pi_tui::terminal::{ProcessTerminal, TerminalEvent};
    let mut terminal = ProcessTerminal::with_output(Box::new(std::io::sink()));
    terminal.begin_keyboard_protocol_negotiation();
    terminal.feed_stdin(JsString::from_utf16(vec![0xd800, 0xdc00]));
    terminal.feed_stdin(JsString::from("\x1b[200~") + JsString::from_utf16(vec![0xd800]) + "\x1b[201~");
    let inputs: Vec<_> = terminal
        .poll_at(std::time::Instant::now())
        .into_iter()
        .filter_map(|event| match event {
            TerminalEvent::Input(value) => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(
        inputs,
        vec![
            JsString::from_utf16(vec![0xd800, 0xdc00]),
            JsString::from("\x1b[200~") + JsString::from_utf16(vec![0xd800]) + "\x1b[201~"
        ]
    );
}
