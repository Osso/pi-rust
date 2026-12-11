//! Iterative `JSON.parse` with V8 error messages and UTF-16 positions.

use super::*;

/// An array or object whose closing bracket the parser has not reached; an object keeps the key
/// of the value being parsed.
enum OpenContainer {
    Array(Vec<JsValue>),
    Object(JsObject, JsString),
}

pub(super) struct Parser {
    pub(super) source: JsString,
    pub(super) index: usize,
    pub(super) lossless: bool,
}

impl Parser {
    pub(super) fn peek(&self) -> Option<u16> {
        self.source.units().get(self.index).copied()
    }

    pub(super) fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.index += 1;
        }
    }

    /// Iterative so a deeply nested document (for example a long session tree) cannot exhaust the
    /// stack. Error positions and messages follow V8's `JSON.parse`.
    pub(super) fn parse_value(&mut self) -> Result<JsValue, JsonParseError> {
        let mut open: Vec<OpenContainer> = Vec::new();
        'value: loop {
            let Some(mut value) = self.parse_next_value(&mut open)? else {
                continue;
            };
            loop {
                let Some(container) = open.last_mut() else {
                    return Ok(value);
                };
                self.append_value_and_skip_whitespace(container, value);
                if self.consume_container_separator(container)? {
                    continue 'value;
                }
                value = match open.pop().expect("container is open") {
                    OpenContainer::Array(items) => JsValue::Array(items),
                    OpenContainer::Object(object, _) => JsValue::Object(object),
                };
            }
        }
    }

    /// `None` means a nonempty container was opened and its first value is next.
    fn parse_next_value(&mut self, open: &mut Vec<OpenContainer>) -> Result<Option<JsValue>, JsonParseError> {
        let value = match self.peek() {
            Some(0x7b) => return self.open_object(open),
            Some(0x5b) => {
                self.index += 1;
                self.skip_whitespace();
                if self.peek() != Some(0x5d) {
                    open.push(OpenContainer::Array(Vec::new()));
                    return Ok(None);
                }
                self.index += 1;
                JsValue::Array(Vec::new())
            }
            Some(0x22) => JsValue::String(self.parse_string()?),
            Some(0x2d | 0x30..=0x39) => self.parse_number()?,
            Some(0x74) => self.parse_literal("true", JsValue::Bool(true))?,
            Some(0x66) => self.parse_literal("false", JsValue::Bool(false))?,
            Some(0x6e) => self.parse_literal("null", JsValue::Null)?,
            _ => return Err(self.unexpected_token()),
        };
        Ok(Some(value))
    }

    fn open_object(&mut self, open: &mut Vec<OpenContainer>) -> Result<Option<JsValue>, JsonParseError> {
        self.index += 1;
        self.skip_whitespace();
        match self.peek() {
            Some(0x7d) => {
                self.index += 1;
                Ok(Some(JsValue::Object(JsObject::new())))
            }
            Some(0x22) => {
                let key = self.parse_property_key()?;
                open.push(OpenContainer::Object(JsObject::new(), key));
                Ok(None)
            }
            _ => Err(self.error_at("Expected property name or '}' in JSON")),
        }
    }

    /// Consume the separator or closing bracket. Returns true if another value follows.
    fn consume_container_separator(&mut self, container: &mut OpenContainer) -> Result<bool, JsonParseError> {
        if self.peek() == Some(0x2c) {
            self.index += 1;
            self.skip_whitespace();
            let OpenContainer::Object(_, key) = container else {
                return Ok(true);
            };
            if self.peek() != Some(0x22) {
                return Err(self.error_at("Expected double-quoted property name in JSON"));
            }
            *key = self.parse_property_key()?;
            return Ok(true);
        }
        let (closing, message) = match container {
            OpenContainer::Array(_) => (0x5d, "Expected ',' or ']' after array element in JSON"),
            OpenContainer::Object(..) => (0x7d, "Expected ',' or '}' after property value in JSON"),
        };
        self.expect(closing, message)?;
        Ok(false)
    }

    /// Adds a completed value to its open container, then skips the whitespace before `,` or the close.
    fn append_value_and_skip_whitespace(&mut self, container: &mut OpenContainer, value: JsValue) {
        match container {
            OpenContainer::Array(items) => items.push(value),
            OpenContainer::Object(object, key) => {
                object.insert(std::mem::take(key), value);
            }
        }
        self.skip_whitespace();
    }

    /// Parses `"key"` and the following `:`, leaving the cursor at the property value.
    fn parse_property_key(&mut self) -> Result<JsString, JsonParseError> {
        let key = self.parse_string()?;
        // Legacy keys must collide before insertion; string values are projected at the serde boundary.
        let key = if self.lossless {
            key
        } else {
            JsString::from(key.to_utf8_lossy())
        };
        self.skip_whitespace();
        self.expect(0x3a, "Expected ':' after property name in JSON")?;
        self.skip_whitespace();
        Ok(key)
    }

    fn parse_literal(&mut self, literal: &str, value: JsValue) -> Result<JsValue, JsonParseError> {
        for expected in literal.encode_utf16() {
            if self.peek() != Some(expected) {
                return Err(self.unexpected_token());
            }
            self.index += 1;
        }
        Ok(value)
    }

    fn expect(&mut self, expected: u16, message: &str) -> Result<(), JsonParseError> {
        if self.peek() != Some(expected) {
            return Err(self.error_at(message));
        }
        self.index += 1;
        Ok(())
    }

    fn parse_number(&mut self) -> Result<JsValue, JsonParseError> {
        let start = self.index;
        if self.peek() == Some(0x2d) {
            self.index += 1;
            if !self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
                return Err(self.error_at("No number after minus sign in JSON"));
            }
        }
        if self.peek() == Some(0x30) {
            self.index += 1;
            if self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
                return Err(self.unexpected_token());
            }
        } else {
            self.skip_digits();
        }
        if self.peek() == Some(0x2e) {
            self.index += 1;
            self.require_digits("Unterminated fractional number in JSON")?;
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.index += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.index += 1;
            }
            self.require_digits("Exponent part is missing a number in JSON")?;
        }
        let text = String::from_utf16(&self.source.units()[start..self.index]).expect("JSON numbers are ASCII");
        let value: f64 = text.parse().expect("validated JSON number text must parse");
        Ok(JsValue::Number(value))
    }

    fn require_digits(&mut self, message: &str) -> Result<(), JsonParseError> {
        if !self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
            return Err(self.error_at(message));
        }
        self.skip_digits();
        Ok(())
    }

    fn skip_digits(&mut self) {
        while self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
            self.index += 1;
        }
    }

    fn parse_string(&mut self) -> Result<JsString, JsonParseError> {
        self.index += 1;
        let mut units = Vec::new();
        loop {
            let tail = &self.source.units()[self.index..];
            let Some(end) = tail.iter().position(|unit| matches!(*unit, 0x22 | 0x5c | 0x00..=0x1f)) else {
                self.index = self.source.len();
                return Err(self.error_at("Unterminated string in JSON"));
            };
            units.extend_from_slice(&tail[..end]);
            self.index += end;
            match tail[end] {
                0x22 => {
                    self.index += 1;
                    return Ok(JsString::from_utf16(units));
                }
                0x5c => {
                    self.index += 1;
                    self.parse_escape(&mut units)?;
                }
                _ => return Err(self.error_at("Bad control character in string literal in JSON")),
            }
        }
    }

    fn parse_escape(&mut self, units: &mut Vec<u16>) -> Result<(), JsonParseError> {
        let unit = match self.peek() {
            None => return Err(self.unexpected_token()),
            Some(0x22) => '"' as u16,
            Some(0x5c) => '\\' as u16,
            Some(0x2f) => '/' as u16,
            Some(0x62) => 0x08,
            Some(0x66) => 0x0c,
            Some(0x6e) => '\n' as u16,
            Some(0x72) => '\r' as u16,
            Some(0x74) => '\t' as u16,
            Some(0x75) => return self.parse_unicode_escape(units),
            // V8 escape table covers one-byte units; a wider unit is an unexpected token.
            Some(unit) if unit > 0xff => return Err(self.unexpected_token()),
            Some(_) => return Err(self.error_at("Bad escaped character in JSON")),
        };
        units.push(unit);
        self.index += 1;
        Ok(())
    }

    fn parse_unicode_escape(&mut self, units: &mut Vec<u16>) -> Result<(), JsonParseError> {
        self.index += 1;
        let mut unit: u16 = 0;
        for _ in 0..4 {
            let Some(digit) = self
                .peek()
                .and_then(|unit| char::from_u32(u32::from(unit)))
                .and_then(|character| character.to_digit(16))
            else {
                return Err(self.error_at("Bad Unicode escape in JSON"));
            };
            unit = unit * 16 + digit as u16;
            self.index += 1;
        }
        units.push(unit);
        Ok(())
    }

    /// V8 `ReportUnexpectedToken` for a token without a dedicated message; the offending
    /// character's token class picks the template.
    fn unexpected_token(&self) -> JsonParseError {
        let message = match self.peek() {
            None => JsString::from("Unexpected end of JSON input"),
            Some(0x22) => return self.error_at("Unexpected string in JSON"),
            Some(0x2d | 0x30..=0x39) => return self.error_at("Unexpected number in JSON"),
            Some(_) if SPECIAL_SOURCES.iter().any(|known| self.source == *known) => {
                JsString::from("\"") + &self.source + "\" is not valid JSON"
            }
            Some(token) => self.unexpected_token_with_context(token),
        };
        self.error_with_message(message)
    }

    fn error_with_message(&self, message: JsString) -> JsonParseError {
        let (line, column) = self.line_and_column();
        JsonParseError { message, line, column }
    }

    fn unexpected_token_with_context(&self, token: u16) -> JsString {
        // V8 reports one UTF-16 unit, even when that splits a valid surrogate pair.
        let token = JsString::from_utf16(vec![token]);
        let prefix = JsString::from("Unexpected token '") + token + "', ";
        let length = self.source.len();
        let position = self.utf16_position();
        if length <= CONTEXT_CHARACTERS * 2 {
            return prefix + "\"" + &self.source + "\" is not valid JSON";
        }
        if position < CONTEXT_CHARACTERS {
            let context = self.source.slice(0, position + CONTEXT_CHARACTERS);
            prefix + "\"" + context + "\"... is not valid JSON"
        } else if position < length - CONTEXT_CHARACTERS {
            let context = self
                .source
                .slice(position - CONTEXT_CHARACTERS, position + CONTEXT_CHARACTERS);
            prefix + "...\"" + context + "\"... is not valid JSON"
        } else {
            let context = self.source.slice(position - CONTEXT_CHARACTERS, length);
            prefix + "...\"" + context + "\" is not valid JSON"
        }
    }

    /// A V8 message carrying `at position N (line L column C)`; positions count UTF-16 units.
    pub(super) fn error_at(&self, message: &str) -> JsonParseError {
        let (line, column) = self.line_and_column();
        let message = format!(
            "{message} at position {} (line {line} column {column})",
            self.utf16_position()
        );
        JsonParseError {
            message: message.into(),
            line,
            column,
        }
    }

    fn utf16_position(&self) -> usize {
        self.index
    }

    /// V8 `CalculateFileLocation`: `\r\n`, `\r`, and `\n` each end a line.
    fn line_and_column(&self) -> (usize, usize) {
        let units = &self.source.units()[..self.index];
        let (carriage_return, line_feed) = ('\r' as u16, '\n' as u16);
        let mut line = 1;
        let mut line_start = 0;
        let mut cursor = 0;
        while cursor < units.len() {
            if units[cursor] == carriage_return && units.get(cursor + 1) == Some(&line_feed) {
                cursor += 1;
            }
            if units[cursor] == carriage_return || units[cursor] == line_feed {
                line += 1;
                line_start = cursor + 1;
            }
            cursor += 1;
        }
        (line, 1 + units.len() - line_start)
    }
}
