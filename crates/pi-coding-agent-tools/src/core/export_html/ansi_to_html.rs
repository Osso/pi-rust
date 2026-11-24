//! Converts terminal ANSI SGR styling to inline-styled HTML.

use pi_js_compat::js_json::JsString;
use pi_js_compat::number::js_number_to_string;

const ANSI_COLORS: [&str; 16] = [
    "#000000", "#800000", "#008000", "#808000", "#000080", "#800080", "#008080", "#c0c0c0", "#808080", "#ff0000",
    "#00ff00", "#ffff00", "#0000ff", "#ff00ff", "#00ffff", "#ffffff",
];

const ESCAPE: u16 = 0x1b;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct TextStyle {
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
}

impl TextStyle {
    fn is_empty(&self) -> bool {
        self.fg.is_none() && self.bg.is_none() && !self.bold && !self.dim && !self.italic && !self.underline
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn to_inline_css(&self) -> String {
        let mut parts = Vec::new();
        if let Some(fg) = &self.fg {
            parts.push(format!("color:{fg}"));
        }
        if let Some(bg) = &self.bg {
            parts.push(format!("background-color:{bg}"));
        }
        if self.bold {
            parts.push("font-weight:bold".to_owned());
        }
        if self.dim {
            parts.push("opacity:0.6".to_owned());
        }
        if self.italic {
            parts.push("font-style:italic".to_owned());
        }
        if self.underline {
            parts.push("text-decoration:underline".to_owned());
        }
        parts.join(";")
    }
}

/// Converts ANSI-escaped text to HTML with inline styles and safe OSC 8 links.
pub fn ansi_to_html(text: &JsString) -> JsString {
    let units = text.units();
    let mut style = TextStyle::default();
    let mut result = JsString::default();
    let mut last_index = 0;
    let mut in_span = false;
    let mut in_link = false;

    for sequence in escape_sequences(units) {
        push_visible_text(&mut result, &units[last_index..sequence.start]);
        match sequence.kind {
            EscapeKind::Sgr {
                params_start,
                params_end,
            } => render_sgr_escape(&mut result, &mut style, &mut in_span, &units[params_start..params_end]),
            EscapeKind::Osc {
                payload_start,
                payload_end,
            } => render_osc_escape(
                &mut result,
                &style,
                &mut in_span,
                &mut in_link,
                &units[payload_start..payload_end],
            ),
            EscapeKind::Other => {}
        }
        last_index = sequence.end;
    }

    push_visible_text(&mut result, &units[last_index..]);
    close_span(&mut result, &mut in_span);
    close_link(&mut result, &mut in_link);
    result
}

fn render_sgr_escape(output: &mut JsString, style: &mut TextStyle, in_span: &mut bool, params: &[u16]) {
    close_span(output, in_span);
    apply_sgr(&parse_params(params), style);
    open_span(output, style, in_span);
}

fn render_osc_escape(
    output: &mut JsString,
    style: &TextStyle,
    in_span: &mut bool,
    in_link: &mut bool,
    payload: &[u16],
) {
    let Some(target) = read_hyperlink_target(payload) else {
        return;
    };
    close_span(output, in_span);
    close_link(output, in_link);
    if !target.is_empty() {
        output.push_str("<a href=\"");
        push_escaped(output, target.units());
        output.push_str("\">");
        *in_link = true;
    }
    open_span(output, style, in_span);
}

/// Converts ANSI-escaped lines to `<div class="ansi-line">` elements without extra whitespace.
pub fn ansi_lines_to_html(lines: &[JsString]) -> JsString {
    let mut result = JsString::default();
    for line in lines {
        let html = ansi_to_html(line);
        result.push_str("<div class=\"ansi-line\">");
        if html.is_empty() {
            result.push_str("&nbsp;");
        } else {
            result.push_str(html);
        }
        result.push_str("</div>");
    }
    result
}

/// Removes ANSI control sequences supported by the HTML converter and stray ESC units.
pub fn strip_ansi_escapes(text: &JsString) -> JsString {
    let units = text.units();
    let mut result = JsString::default();
    let mut last_index = 0;
    for sequence in escape_sequences(units) {
        push_without_escape(&mut result, &units[last_index..sequence.start]);
        last_index = sequence.end;
    }
    push_without_escape(&mut result, &units[last_index..]);
    result
}

#[derive(Clone, Copy)]
struct EscapeSequence {
    start: usize,
    end: usize,
    kind: EscapeKind,
}

#[derive(Clone, Copy)]
enum EscapeKind {
    Sgr { params_start: usize, params_end: usize },
    Osc { payload_start: usize, payload_end: usize },
    Other,
}

fn escape_sequences(units: &[u16]) -> Vec<EscapeSequence> {
    let mut sequences = Vec::new();
    let mut index = 0;
    while index < units.len() {
        if units[index] != ESCAPE {
            index += 1;
            continue;
        }
        let Some(sequence) = parse_escape_sequence(units, index) else {
            index += 1;
            continue;
        };
        index = sequence.end;
        sequences.push(sequence);
    }
    sequences
}

fn parse_escape_sequence(units: &[u16], start: usize) -> Option<EscapeSequence> {
    match units.get(start + 1).copied()? {
        unit if unit == u16::from(b'[') => parse_csi(units, start),
        unit if unit == u16::from(b']') => parse_string_control(units, start, false),
        unit if unit == u16::from(b'_') => parse_string_control(units, start, true),
        _ => None,
    }
}

fn parse_csi(units: &[u16], start: usize) -> Option<EscapeSequence> {
    let params_start = start + 2;
    let mut params_end = params_start;
    while units.get(params_end).is_some_and(is_sgr_param_unit) {
        params_end += 1;
    }
    if units.get(params_end) == Some(&u16::from(b'm')) {
        return Some(EscapeSequence {
            start,
            end: params_end + 1,
            kind: EscapeKind::Sgr {
                params_start,
                params_end,
            },
        });
    }

    let mut cursor = params_start;
    while units.get(cursor).is_some_and(|unit| (0x30..=0x3f).contains(unit)) {
        cursor += 1;
    }
    while units.get(cursor).is_some_and(|unit| (0x20..=0x2f).contains(unit)) {
        cursor += 1;
    }
    units
        .get(cursor)
        .is_some_and(|unit| (0x40..=0x7e).contains(unit))
        .then_some(EscapeSequence {
            start,
            end: cursor + 1,
            kind: EscapeKind::Other,
        })
}

fn parse_string_control(units: &[u16], start: usize, apc: bool) -> Option<EscapeSequence> {
    let payload_start = start + 2;
    let mut cursor = payload_start;
    while let Some(unit) = units.get(cursor).copied() {
        if unit == 0x07 {
            return Some(EscapeSequence {
                start,
                end: cursor + 1,
                kind: string_control_kind(apc, payload_start, cursor),
            });
        }
        if unit == ESCAPE {
            if units.get(cursor + 1) == Some(&u16::from(b'\\')) {
                return Some(EscapeSequence {
                    start,
                    end: cursor + 2,
                    kind: string_control_kind(apc, payload_start, cursor),
                });
            }
            return None;
        }
        cursor += 1;
    }
    None
}

fn string_control_kind(apc: bool, payload_start: usize, payload_end: usize) -> EscapeKind {
    if apc {
        EscapeKind::Other
    } else {
        EscapeKind::Osc {
            payload_start,
            payload_end,
        }
    }
}

fn is_sgr_param_unit(unit: &u16) -> bool {
    *unit == u16::from(b';') || (u16::from(b'0')..=u16::from(b'9')).contains(unit)
}

fn read_hyperlink_target(payload: &[u16]) -> Option<JsString> {
    if payload.len() < 2 || payload[0] != u16::from(b'8') || payload[1] != u16::from(b';') {
        return None;
    }
    let parameter_end = payload[2..].iter().position(|unit| *unit == u16::from(b';'))? + 2;
    let raw_url = JsString::from_utf16(payload[parameter_end + 1..].to_vec()).trim();
    let url = JsString::from_utf16(
        raw_url
            .units()
            .iter()
            .copied()
            .filter(|unit| !(0x00..=0x1f).contains(unit) && *unit != 0x7f)
            .collect(),
    );
    let safe_scheme = ["http:", "https:", "mailto:"].iter().any(|scheme| {
        url.units().get(..scheme.len()).is_some_and(|prefix| {
            prefix
                .iter()
                .zip(scheme.bytes())
                .all(|(unit, byte)| *unit == u16::from(byte) || *unit == u16::from(byte.to_ascii_uppercase()))
        })
    });
    Some(if safe_scheme { url } else { JsString::default() })
}

fn close_span(output: &mut JsString, in_span: &mut bool) {
    if *in_span {
        output.push_str("</span>");
        *in_span = false;
    }
}

fn open_span(output: &mut JsString, style: &TextStyle, in_span: &mut bool) {
    if !style.is_empty() {
        output.push_str("<span style=\"");
        output.push_str(style.to_inline_css());
        output.push_str("\">");
        *in_span = true;
    }
}

fn close_link(output: &mut JsString, in_link: &mut bool) {
    if *in_link {
        output.push_str("</a>");
        *in_link = false;
    }
}

fn push_visible_text(output: &mut JsString, units: &[u16]) {
    for unit in units.iter().copied().filter(|unit| *unit != ESCAPE) {
        push_escaped(output, &[unit]);
    }
}

fn push_without_escape(output: &mut JsString, units: &[u16]) {
    for unit in units.iter().copied().filter(|unit| *unit != ESCAPE) {
        output.push_unit(unit);
    }
}

/// `params` holds only ASCII digits and `;` (see `escape_sequences`).
fn parse_params(params: &[u16]) -> Vec<f64> {
    if params.is_empty() {
        return vec![0.0];
    }
    let params: String = params.iter().map(|unit| char::from(*unit as u8)).collect();
    params.split(';').map(parse_leading_integer).collect()
}

/// `parseInt(part, 10) || 0`: non-numeric and zero values both become zero.
fn parse_leading_integer(part: &str) -> f64 {
    if part.is_empty() {
        return 0.0;
    }
    match part.parse::<f64>() {
        Ok(value) if value != 0.0 => value,
        _ => 0.0,
    }
}

fn apply_sgr(params: &[f64], style: &mut TextStyle) {
    let mut index = 0;
    while index < params.len() {
        let code = params[index];
        let extended_256 = params.get(index + 1) == Some(&5.0) && params.len() > index + 2;
        let extended_rgb = params.get(index + 1) == Some(&2.0) && params.len() > index + 4;
        if code == 0.0 {
            style.reset();
        } else if code == 1.0 {
            style.bold = true;
        } else if code == 2.0 {
            style.dim = true;
        } else if code == 3.0 {
            style.italic = true;
        } else if code == 4.0 {
            style.underline = true;
        } else if code == 22.0 {
            style.bold = false;
            style.dim = false;
        } else if code == 23.0 {
            style.italic = false;
        } else if code == 24.0 {
            style.underline = false;
        } else if (30.0..=37.0).contains(&code) {
            style.fg = Some(ANSI_COLORS[(code - 30.0) as usize].to_owned());
        } else if code == 38.0 {
            if extended_256 {
                style.fg = Some(color256_to_hex(params[index + 2]));
                index += 2;
            } else if extended_rgb {
                style.fg = Some(rgb_css(params[index + 2], params[index + 3], params[index + 4]));
                index += 4;
            }
        } else if code == 39.0 {
            style.fg = None;
        } else if (40.0..=47.0).contains(&code) {
            style.bg = Some(ANSI_COLORS[(code - 40.0) as usize].to_owned());
        } else if code == 48.0 {
            if extended_256 {
                style.bg = Some(color256_to_hex(params[index + 2]));
                index += 2;
            } else if extended_rgb {
                style.bg = Some(rgb_css(params[index + 2], params[index + 3], params[index + 4]));
                index += 4;
            }
        } else if code == 49.0 {
            style.bg = None;
        } else if (90.0..=97.0).contains(&code) {
            style.fg = Some(ANSI_COLORS[(code - 90.0 + 8.0) as usize].to_owned());
        } else if (100.0..=107.0).contains(&code) {
            style.bg = Some(ANSI_COLORS[(code - 100.0 + 8.0) as usize].to_owned());
        }
        index += 1;
    }
}

fn rgb_css(red: f64, green: f64, blue: f64) -> String {
    format!(
        "rgb({},{},{})",
        js_number_to_string(red),
        js_number_to_string(green),
        js_number_to_string(blue)
    )
}

fn color256_to_hex(index: f64) -> String {
    if index < 16.0 {
        return ANSI_COLORS[index as usize].to_owned();
    }

    if index < 232.0 {
        let cube_index = index - 16.0;
        let red = (cube_index / 36.0).floor();
        let green = ((cube_index % 36.0) / 6.0).floor();
        let blue = cube_index % 6.0;
        return format!("#{}{}{}", hex_component(red), hex_component(green), hex_component(blue));
    }

    let gray = 8.0 + (index - 232.0) * 10.0;
    let gray_hex = pad_start_hex(gray);
    format!("#{gray_hex}{gray_hex}{gray_hex}")
}

fn hex_component(value: f64) -> String {
    let component = if value == 0.0 { 0.0 } else { 55.0 + value * 40.0 };
    pad_start_hex(component)
}

fn pad_start_hex(value: f64) -> String {
    let hex = js_number_to_radix16(value);
    if hex.len() >= 2 { hex } else { format!("0{hex}") }
}

/// JavaScript `Number.prototype.toString(16)` for the non-negative integers this module produces.
fn js_number_to_radix16(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return "Infinity".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let bits = value.to_bits();
    let exponent_bits = ((bits >> 52) & 0x7FF) as i32;
    let fraction = bits & ((1 << 52) - 1);
    let (mut mantissa, mut exponent) = if exponent_bits == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1 << 52), exponent_bits - 1075)
    };
    while mantissa & 1 == 0 && exponent < 0 {
        mantissa >>= 1;
        exponent += 1;
    }
    if exponent < 0 {
        // Fractional values cannot be produced by the palette math; keep the exact integer part.
        mantissa >>= -exponent;
        exponent = 0;
    }
    let shift = exponent % 4;
    let mut digits = format!("{:x}", mantissa << shift);
    digits.push_str(&"0".repeat((exponent / 4) as usize));
    digits
}

fn push_escaped(output: &mut JsString, units: &[u16]) {
    for unit in units {
        match *unit {
            0x26 => output.push_str("&amp;"),
            0x3c => output.push_str("&lt;"),
            0x3e => output.push_str("&gt;"),
            0x22 => output.push_str("&quot;"),
            0x27 => output.push_str("&#039;"),
            other => output.push_unit(other),
        }
    }
}
