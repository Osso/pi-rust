//! Decode control-key sequences that some terminals place inside bracketed pastes.

use pi_js_compat::js_json::JsString;

/// Return whether a UTF-16 unit is a C0, DEL, or C1 terminal control.
pub(crate) fn is_terminal_control_unit(unit: u16) -> bool {
    unit < 32 || unit == 0x7f || (0x80..=0x9f).contains(&unit)
}

/// Convert CSI-u Ctrl+letter encodings back to their control units inside pasted text.
pub fn decode_pasted_control_keys(text: &JsString) -> JsString {
    let units = text.units();
    let mut output = Vec::with_capacity(units.len());
    let mut index = 0;

    while index < units.len() {
        if let Some((end, control)) = decode_control_sequence(units, index) {
            output.push(control);
            index = end;
        } else {
            output.push(units[index]);
            index += 1;
        }
    }

    JsString::from_utf16(output)
}

fn decode_control_sequence(units: &[u16], start: usize) -> Option<(usize, u16)> {
    if units.get(start..start + 2)? != [0x1b, u16::from(b'[')] {
        return None;
    }

    let digit_start = start + 2;
    let mut end = digit_start;
    while units
        .get(end)
        .is_some_and(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(unit))
    {
        end += 1;
    }
    if end == digit_start || units.get(end..end + 3)? != [u16::from(b';'), u16::from(b'5'), u16::from(b'u')] {
        return None;
    }

    let code = units[digit_start..end]
        .iter()
        .map(|unit| char::from_u32(u32::from(*unit)))
        .collect::<Option<String>>()?
        .parse::<u32>()
        .ok()?;
    let control = match code {
        97..=122 => code - 96,
        65..=90 => code - 64,
        _ => return None,
    };
    Some((end + 3, control as u16))
}
