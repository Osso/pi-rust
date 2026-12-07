//! Kitty keyboard protocol and modifyOtherKeys negotiation: buffering split protocol replies, flushing them as input after a timeout, and enabling the chosen protocol.

use super::*;

impl ProcessTerminal {
    pub(super) fn handle_data_sequence(&mut self, sequence: &JsString) {
        match self.read_keyboard_protocol_negotiation_sequence(sequence) {
            KeyboardProtocolRead::Pending => {
                self.schedule_keyboard_protocol_buffer_flush();
                return;
            }
            KeyboardProtocolRead::Sequence(negotiation) => {
                if self.handle_keyboard_protocol_negotiation_sequence(negotiation) {
                    return;
                }
            }
            KeyboardProtocolRead::None => {}
        }
        self.forward_input_sequence(sequence);
    }

    fn read_keyboard_protocol_negotiation_sequence(&mut self, sequence: &JsString) -> KeyboardProtocolRead {
        if !self.keyboard_protocol_negotiation_buffer.is_empty() {
            let buffered = self.keyboard_protocol_negotiation_buffer.clone() + sequence;
            if let Some(negotiation) = parse_keyboard_protocol_negotiation_sequence(&buffered) {
                self.clear_keyboard_protocol_negotiation_buffer();
                return KeyboardProtocolRead::Sequence(Some(negotiation));
            }
            if is_keyboard_protocol_negotiation_sequence_prefix(&buffered) {
                self.set_keyboard_protocol_negotiation_buffer(buffered);
                return KeyboardProtocolRead::Pending;
            }
            self.flush_keyboard_protocol_negotiation_buffer_as_input();
        }

        if let Some(negotiation) = parse_keyboard_protocol_negotiation_sequence(sequence) {
            return KeyboardProtocolRead::Sequence(Some(negotiation));
        }
        if is_keyboard_protocol_negotiation_sequence_prefix(sequence) {
            self.set_keyboard_protocol_negotiation_buffer(sequence.clone());
            return KeyboardProtocolRead::Pending;
        }
        KeyboardProtocolRead::None
    }

    fn set_keyboard_protocol_negotiation_buffer(&mut self, sequence: JsString) {
        self.clear_keyboard_protocol_negotiation_flush_deadline();
        self.keyboard_protocol_negotiation_buffer = sequence;
    }

    pub(super) fn clear_keyboard_protocol_negotiation_buffer(&mut self) {
        self.clear_keyboard_protocol_negotiation_flush_deadline();
        self.keyboard_protocol_negotiation_buffer = JsString::default();
    }

    fn flush_keyboard_protocol_negotiation_buffer_as_input(&mut self) {
        if self.keyboard_protocol_negotiation_buffer.is_empty() {
            return;
        }
        let sequence = std::mem::take(&mut self.keyboard_protocol_negotiation_buffer);
        self.clear_keyboard_protocol_negotiation_flush_deadline();
        self.forward_input_sequence(&sequence);
    }

    fn schedule_keyboard_protocol_buffer_flush(&mut self) {
        if self.keyboard_protocol_negotiation_buffer.is_empty() || self.keyboard_protocol_flush_deadline.is_some() {
            return;
        }
        self.keyboard_protocol_flush_deadline = Some(self.clock_now + KEYBOARD_PROTOCOL_RESPONSE_FRAGMENT_TIMEOUT);
    }

    fn clear_keyboard_protocol_negotiation_flush_deadline(&mut self) {
        self.keyboard_protocol_flush_deadline = None;
    }

    pub(super) fn flush_keyboard_protocol_buffer_if_due(&mut self, now: Instant) {
        let Some(deadline) = self.keyboard_protocol_flush_deadline else {
            return;
        };
        if now < deadline {
            return;
        }
        self.flush_keyboard_protocol_negotiation_buffer_as_input();
    }

    pub(super) fn forward_input_sequence(&mut self, sequence: &JsString) {
        let is_apple_terminal =
            sequence == "\r" && is_apple_terminal_session(std::env::consts::OS, environment("TERM_PROGRAM").as_deref());
        let input = normalize_apple_terminal_input(
            sequence,
            is_apple_terminal,
            is_apple_terminal && is_native_modifier_pressed(ModifierKey::Shift),
        );
        self.pending_events.push(TerminalEvent::Input(input));
    }

    fn handle_keyboard_protocol_negotiation_sequence(
        &mut self,
        negotiation: Option<KeyboardProtocolNegotiationSequence>,
    ) -> bool {
        let Some(negotiation) = negotiation else {
            return false;
        };
        self.clear_keyboard_protocol_negotiation_buffer();
        match negotiation {
            KeyboardProtocolNegotiationSequence::KittyFlags { flags } => {
                if flags != 0.0 {
                    self.disable_modify_other_keys();
                    if !self.kitty_protocol_active {
                        self.kitty_protocol_active = true;
                        crate::keys::set_kitty_protocol_active(true);
                    }
                } else {
                    self.enable_modify_other_keys();
                }
                true
            }
            KeyboardProtocolNegotiationSequence::DeviceAttributes => {
                if !self.kitty_protocol_active {
                    self.enable_modify_other_keys();
                }
                true
            }
        }
    }

    fn enable_modify_other_keys(&mut self) {
        if self.kitty_protocol_active || self.modify_other_keys_active {
            return;
        }
        self.write("\x1b[>4;2m");
        self.modify_other_keys_active = true;
        self.publish_terminal_restore();
    }

    pub(super) fn disable_modify_other_keys(&mut self) {
        if !self.modify_other_keys_active {
            return;
        }
        self.write("\x1b[>4;0m");
        self.modify_other_keys_active = false;
        self.publish_terminal_restore();
    }
}
