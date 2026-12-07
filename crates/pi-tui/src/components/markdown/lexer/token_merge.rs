//! [`Token`] raw/text accessors and the merge helpers the lexer uses to join adjacent block,
//! definition, paragraph and text tokens.

use super::*;

impl Token {
    pub(super) fn raw(&self) -> &JsString {
        match self {
            Token::Space { raw }
            | Token::Code { raw, .. }
            | Token::Heading { raw, .. }
            | Token::Hr { raw }
            | Token::Blockquote { raw, .. }
            | Token::List { raw, .. }
            | Token::Checkbox { raw, .. }
            | Token::Html { raw, .. }
            | Token::Def { raw, .. }
            | Token::Table { raw, .. }
            | Token::Paragraph { raw, .. }
            | Token::Text { raw, .. }
            | Token::Escape { raw, .. }
            | Token::Br { raw }
            | Token::Codespan { raw, .. }
            | Token::Em { raw, .. }
            | Token::Strong { raw, .. }
            | Token::Del { raw, .. }
            | Token::Link { raw, .. }
            | Token::Image { raw, .. } => raw,
        }
    }

    pub(super) fn text(&self) -> JsString {
        self.has_text().cloned().unwrap_or_default()
    }

    pub(super) fn append_raw(&mut self, suffix: &JsString) {
        match self {
            Token::Space { raw }
            | Token::Code { raw, .. }
            | Token::Heading { raw, .. }
            | Token::Hr { raw }
            | Token::Blockquote { raw, .. }
            | Token::List { raw, .. }
            | Token::Checkbox { raw, .. }
            | Token::Html { raw, .. }
            | Token::Def { raw, .. }
            | Token::Table { raw, .. }
            | Token::Paragraph { raw, .. }
            | Token::Text { raw, .. }
            | Token::Escape { raw, .. }
            | Token::Br { raw }
            | Token::Codespan { raw, .. }
            | Token::Em { raw, .. }
            | Token::Strong { raw, .. }
            | Token::Del { raw, .. }
            | Token::Link { raw, .. }
            | Token::Image { raw, .. } => raw.push_str(suffix),
        }
    }

    pub(super) fn merge_block(&mut self, raw: &JsString, text: &JsString) {
        let separator = if self.raw().ends_with('\n') { "" } else { "\n" };
        let appended = JsString::from(separator) + JsString::from(raw);
        self.append_raw(&appended);
        match self {
            Token::Paragraph {
                text: current,
                inline_source,
                ..
            } => {
                current.push_str("\n");
                current.push_str(text);
                *inline_source = Some(current.clone());
            }
            Token::Text {
                text: current,
                inline_source,
                ..
            } => {
                current.push_str("\n");
                current.push_str(text);
                *inline_source = Some(current.clone());
            }
            _ => {}
        }
    }

    pub(super) fn merge_definition(&mut self, raw: &JsString) {
        let separator = if self.raw().ends_with('\n') { "" } else { "\n" };
        let appended = JsString::from(separator) + JsString::from(raw);
        self.append_raw(&appended);
        match self {
            Token::Paragraph {
                text, inline_source, ..
            }
            | Token::Text {
                text, inline_source, ..
            } => {
                text.push_str("\n");
                text.push_str(raw);
                *inline_source = Some(text.clone());
            }
            _ => {}
        }
    }

    pub(super) fn merge_paragraph(&mut self, raw: &JsString, text: &JsString) {
        let separator = if self.raw().ends_with('\n') { "" } else { "\n" };
        let appended = JsString::from(separator) + JsString::from(raw);
        self.append_raw(&appended);
        if let Token::Paragraph {
            text: current,
            inline_source,
            ..
        } = self
        {
            current.push_str("\n");
            current.push_str(text);
            *inline_source = Some(current.clone());
        }
    }

    pub(super) fn merge_text(&mut self, raw: &JsString, text: &JsString) {
        let separator = if self.raw().ends_with('\n') { "" } else { "\n" };
        let appended = JsString::from(separator) + JsString::from(raw);
        self.append_raw(&appended);
        if let Token::Text {
            text: current,
            inline_source,
            ..
        } = self
        {
            current.push_str("\n");
            current.push_str(text);
            *inline_source = Some(current.clone());
        }
    }

    pub(super) fn merge_inline_text(&mut self, raw: &JsString, text: &JsString) {
        self.append_raw(raw);
        if let Token::Text { text: current, .. } = self {
            current.push_str(text);
        }
    }

    pub(super) fn replace_raw_and_text(&mut self, regex: &Regex) {
        match self {
            Token::Paragraph { raw, text, .. } | Token::Text { raw, text, .. } => {
                *raw = regex.replace_all(&*raw, "");
                *text = regex.replace_all(&*text, "");
            }
            _ => {}
        }
    }
}
