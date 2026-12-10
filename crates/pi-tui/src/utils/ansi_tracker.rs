//! OSC 8 hyperlink parsing and the SGR/hyperlink state tracker that carries active styles across wrapped lines.

use super::*;

pub(super) fn parse_osc8_url(ansi_code: &JsString) -> Option<Option<JsString>> {
    if !ansi_code.starts_with("\x1b]8;") {
        return None;
    }
    let body_end = if ansi_code.ends_with("\x07") {
        ansi_code.len() - 1
    } else {
        ansi_code.len().saturating_sub(2)
    };
    let body = if body_end >= 4 {
        ansi_code.slice(4, body_end)
    } else {
        JsString::default()
    };
    let separator = body.find(";")?;
    let url = body.slice(separator + 1, body.len());
    if url.is_empty() { Some(None) } else { Some(Some(url)) }
}

pub(super) fn parse_osc8_hyperlink(ansi_code: &JsString) -> Option<Option<ActiveHyperlink>> {
    if !ansi_code.starts_with("\x1b]8;") {
        return None;
    }

    let terminator = if ansi_code.ends_with("\x07") {
        Osc8Terminator::Bel
    } else {
        Osc8Terminator::St
    };
    let body_end = match terminator {
        Osc8Terminator::Bel => ansi_code.len() - 1,
        Osc8Terminator::St => ansi_code.len().saturating_sub(2),
    };
    let body = if body_end >= 4 {
        ansi_code.slice(4, body_end)
    } else {
        JsString::default()
    };
    let separator = body.find(";")?;
    let params = &body.slice(0, separator);
    let url = body.slice(separator + 1, body.len());
    if url.is_empty() {
        return Some(None);
    }
    Some(Some(ActiveHyperlink {
        params: params.clone(),
        url,
        terminator,
    }))
}

fn format_osc8_hyperlink(hyperlink: &ActiveHyperlink) -> JsString {
    let terminator = match hyperlink.terminator {
        Osc8Terminator::Bel => "\x07",
        Osc8Terminator::St => "\x1b\\",
    };
    JsString::from("\x1b]8;") + &hyperlink.params + ";" + &hyperlink.url + terminator
}

pub(super) fn format_osc8_close(terminator: Osc8Terminator) -> JsString {
    match terminator {
        Osc8Terminator::Bel => JsString::from("\x1b]8;;\x07"),
        Osc8Terminator::St => JsString::from("\x1b]8;;\x1b\\"),
    }
}

#[derive(Debug, Default)]
pub(super) struct AnsiCodeTracker {
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    blink: bool,
    inverse: bool,
    hidden: bool,
    strikethrough: bool,
    fg_color: Option<JsString>,
    bg_color: Option<JsString>,
    active_hyperlink: Option<ActiveHyperlink>,
}

impl AnsiCodeTracker {
    pub(super) fn process(&mut self, ansi_code: &JsString) {
        if let Some(hyperlink) = parse_osc8_hyperlink(ansi_code) {
            self.active_hyperlink = hyperlink;
            return;
        }

        if !ansi_code.ends_with("m") {
            return;
        }
        static SGR: std::sync::OnceLock<pi_js_compat::js_regex::JsRegex> = std::sync::OnceLock::new();
        let regex = SGR.get_or_init(|| pi_js_compat::js_regex::JsRegex::new(r"\x1b\[([\d;]*)m").expect("SGR grammar"));
        let Some(params) = regex
            .captures(ansi_code)
            .and_then(|captures| captures.get(1))
            .map(|group| group.text())
        else {
            return;
        };
        if params.is_empty() || params == "0" {
            self.reset();
            return;
        }

        self.apply_sgr_parameters(&params);
    }

    fn apply_sgr_parameters(&mut self, params: &JsString) {
        let parts: Vec<JsString> = params.split(';').collect();
        let mut index = 0;
        while index < parts.len() {
            let code = parse_sgr_number(&parts[index]);
            if let Some(consumed) = self.apply_extended_color(code, &parts[index..]) {
                index += consumed;
                continue;
            }
            self.apply_sgr_code(code);
            index += 1;
        }
    }

    fn apply_extended_color(&mut self, code: Option<i64>, parts: &[JsString]) -> Option<usize> {
        if !matches!(code, Some(38) | Some(48)) {
            return None;
        }
        let consumed = if parts.get(1).is_some_and(|part| part == "5") && parts.get(2).is_some() {
            3
        } else if parts.get(1).is_some_and(|part| part == "2") && parts.get(4).is_some() {
            5
        } else {
            return None;
        };
        let color_code = JsString::join(parts[..consumed].iter(), ";");
        if code == Some(38) {
            self.fg_color = Some(color_code);
        } else {
            self.bg_color = Some(color_code);
        }
        Some(consumed)
    }

    fn apply_sgr_code(&mut self, code: Option<i64>) {
        if let Some(code) = code {
            let flags = [
                (1, 21, &mut self.bold),
                (3, 23, &mut self.italic),
                (4, 24, &mut self.underline),
                (5, 25, &mut self.blink),
                (7, 27, &mut self.inverse),
                (8, 28, &mut self.hidden),
                (9, 29, &mut self.strikethrough),
            ];
            for (enable, disable, flag) in flags {
                if code == enable {
                    *flag = true;
                    return;
                }
                if code == disable {
                    *flag = false;
                    return;
                }
            }
        }
        match code {
            Some(0) => self.reset(),
            Some(2) => self.dim = true,
            Some(22) => {
                self.bold = false;
                self.dim = false;
            }
            _ => self.apply_sgr_color(code),
        }
    }

    fn apply_sgr_color(&mut self, code: Option<i64>) {
        match code {
            Some(39) => self.fg_color = None,
            Some(49) => self.bg_color = None,
            Some(value) if (30..=37).contains(&value) || (90..=97).contains(&value) => {
                self.fg_color = Some(JsString::from(value.to_string()));
            }
            Some(value) if (40..=47).contains(&value) || (100..=107).contains(&value) => {
                self.bg_color = Some(JsString::from(value.to_string()));
            }
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.bold = false;
        self.dim = false;
        self.italic = false;
        self.underline = false;
        self.blink = false;
        self.inverse = false;
        self.hidden = false;
        self.strikethrough = false;
        self.fg_color = None;
        self.bg_color = None;
    }

    pub(super) fn get_active_codes(&self) -> JsString {
        let mut codes: Vec<JsString> = Vec::new();
        if self.bold {
            codes.push(JsString::from("1"));
        }
        if self.dim {
            codes.push(JsString::from("2"));
        }
        if self.italic {
            codes.push(JsString::from("3"));
        }
        if self.underline {
            codes.push(JsString::from("4"));
        }
        if self.blink {
            codes.push(JsString::from("5"));
        }
        if self.inverse {
            codes.push(JsString::from("7"));
        }
        if self.hidden {
            codes.push(JsString::from("8"));
        }
        if self.strikethrough {
            codes.push(JsString::from("9"));
        }
        if let Some(fg_color) = &self.fg_color {
            codes.push(fg_color.clone());
        }
        if let Some(bg_color) = &self.bg_color {
            codes.push(bg_color.clone());
        }

        let mut result = if codes.is_empty() {
            JsString::default()
        } else {
            JsString::from("\x1b[") + JsString::join(codes.iter(), ";") + "m"
        };
        if let Some(hyperlink) = &self.active_hyperlink {
            result.push_str(format_osc8_hyperlink(hyperlink));
        }
        result
    }

    pub(super) fn get_line_end_reset(&self) -> JsString {
        let mut result = JsString::default();
        if self.underline {
            result.push_str("\x1b[24m");
        }
        if self.strikethrough {
            result.push_str("\x1b[29m");
        }
        if let Some(hyperlink) = &self.active_hyperlink {
            result.push_str(format_osc8_close(hyperlink.terminator));
        }
        result
    }
}

pub(super) fn update_tracker_from_text(text: &JsString, tracker: &mut AnsiCodeTracker) {
    let mut index = 0;
    while index < text.len() {
        if let Some(ansi) = ansi_code_at(text, index) {
            tracker.process(&ansi.code);
            index += ansi.length;
        } else {
            index += next_char_len(text, index);
        }
    }
}

pub(super) fn extract_ansi_codes(token: &JsString) -> JsString {
    let mut codes = JsString::default();
    let mut index = 0;
    while index < token.len() {
        if let Some(ansi) = ansi_code_at(token, index) {
            codes.push_str(&ansi.code);
            index += ansi.length;
        } else {
            index += 1;
        }
    }
    codes
}
