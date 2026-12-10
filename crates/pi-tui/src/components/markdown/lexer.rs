//! Port of the pinned `marked` 18.0.5 lexer subset used by `markdown.ts`.
//!
//! The JavaScript grammar runs on the shared ECMAScript engine over native
//! UTF-16. Token text, masks, captures and offsets never pass through UTF-8.

use std::collections::HashMap;
use std::sync::OnceLock;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::{JsCaptures as Captures, JsRegex as Regex};

use super::tokens::{Align, LinkDefinition, ListItem, ListItemType, ListStart, TableCell, Token};

mod inline;
mod list_items;
mod rules;
mod token_merge;
use inline::replace_last_inline_task;
use rules::{Rules, is_match, rules, rx};

fn slice_utf16(value: impl Into<JsString>, start: isize, end: Option<isize>) -> JsString {
    let value = value.into();
    let len = value.len() as isize;
    let normalize=|index:isize| if index<0 {(len+index).clamp(0,len)}else{index.clamp(0,len)} as usize;
    value.slice(normalize(start), normalize(end.unwrap_or(len)))
}
fn trim(value: impl Into<JsString>) -> JsString {
    value.into().trim()
}
fn trim_end(value: impl Into<JsString>) -> JsString {
    value.into().trim_end()
}
fn rtrim(value: impl Into<JsString>, character: char) -> JsString {
    let value = value.into();
    let end = value
        .units()
        .iter()
        .rposition(|unit| *unit != character as u16)
        .map_or(0, |index| index + 1);
    value.slice(0, end)
}
fn trim_trailing_blank_lines(value: impl Into<JsString>) -> JsString {
    let value = value.into();
    let lines: Vec<_> = value.split('\n').collect();
    let mut end = lines.len() as isize - 1;
    while end >= 0 && rules().blank_line.is_match(&lines[end as usize]) {
        end -= 1;
    }
    if lines.len() as isize - end <= 2 {
        value
    } else {
        JsString::join(lines[..(end + 1) as usize].iter(), "\n")
    }
}
fn indent_code_compensation(raw: impl Into<JsString>, text: impl Into<JsString>) -> JsString {
    let raw = raw.into();
    let text = text.into();
    let rules = rules();
    let Some(caps) = rules.indent_code_compensation.captures(&raw) else {
        return text;
    };
    let indent_to_code = caps.get(1).map(|m| m.text()).unwrap_or_default();
    JsString::join(
        text.split('\n').map(|node| {
            let Some(caps) = rules.beginning_space.captures(&node) else {
                return node;
            };
            let indent = caps.get(0).map(|m| m.text()).unwrap_or_default();
            if indent.len() >= indent_to_code.len() {
                node.slice(indent_to_code.len(), node.len())
            } else {
                node
            }
        }),
        "\n",
    )
}

fn expand_tabs(line: &JsString, indent: usize) -> JsString {
    let mut column = indent;
    let mut expanded = JsString::default();
    for ch in line.units().iter().copied() {
        if ch == 9 {
            let added = 4 - (column % 4);
            expanded.push_str(" ".repeat(added));
            column += added;
        } else {
            expanded.push_unit(ch);
            column += 1;
        }
    }
    expanded
}

fn find_closing_bracket(value: &JsString, brackets: &str) -> isize {
    let open = u16::from(brackets.as_bytes()[0]);
    let close = u16::from(brackets.as_bytes()[1]);
    let bytes = value.units();
    if !bytes.contains(&close) {
        return -1;
    }
    let mut level = 0isize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == 92 {
            index += 2;
            continue;
        }
        if bytes[index] == open {
            level += 1;
        } else if bytes[index] == close {
            level -= 1;
            if level < 0 {
                return index as isize;
            }
        }
        index += 1;
    }
    if level > 0 { -2 } else { -1 }
}

fn split_cells(table_row: impl Into<JsString>, count: Option<usize>) -> Vec<JsString> {
    let table_row = table_row.into();
    let rules = rules();
    let spaced = space_cell_separators(&table_row);

    let mut cells = Vec::new();
    let mut start = 0;
    while let Some(end) = spaced.find_from(" |", start) {
        cells.push(spaced.slice(start, end));
        start = end + 2;
    }
    cells.push(spaced.slice(start, spaced.len()));
    if cells.first().is_none_or(|cell| trim(cell).is_empty()) {
        cells.remove(0);
    }
    if cells.last().is_some_and(|cell| trim(cell).is_empty()) {
        cells.pop();
    }

    if let Some(count) = count {
        cells.resize(count, JsString::default());
    }

    cells
        .into_iter()
        .map(|cell| rules.slash_pipe.replace_all(trim(&cell), "|"))
        .collect()
}

fn space_cell_separators(table_row: &JsString) -> JsString {
    let mut spaced = JsString::default();
    for (offset, ch) in table_row.units().iter().copied().enumerate() {
        if ch != 124 {
            spaced.push_unit(ch);
            continue;
        }
        let mut escaped = false;
        let mut cursor = offset;
        while cursor > 0 {
            cursor -= 1;
            if table_row.units()[cursor] != 92 {
                break;
            }
            escaped = !escaped;
        }
        if escaped {
            spaced.push_str("|");
        } else {
            spaced.push_str(" |");
        }
    }

    spaced
}

pub(super) fn type_name(token: &Token) -> &'static str {
    match token {
        Token::Space { .. } => "space",
        Token::Code { .. } => "code",
        Token::Heading { .. } => "heading",
        Token::Hr { .. } => "hr",
        Token::Blockquote { .. } => "blockquote",
        Token::List { .. } => "list",
        Token::Checkbox { .. } => "checkbox",
        Token::Html { .. } => "html",
        Token::Def { .. } => "def",
        Token::Table { .. } => "table",
        Token::Paragraph { .. } => "paragraph",
        Token::Text { .. } => "text",
        inline => inline_type_name(inline),
    }
}

fn inline_type_name(token: &Token) -> &'static str {
    match token {
        Token::Escape { .. } => "escape",
        Token::Br { .. } => "br",
        Token::Codespan { .. } => "codespan",
        Token::Em { .. } => "em",
        Token::Strong { .. } => "strong",
        Token::Del { .. } => "del",
        Token::Link { .. } => "link",
        Token::Image { .. } => "image",
        _ => unreachable!("block tokens are handled by type_name"),
    }
}

/// Lex markdown into the token stream produced by the pinned marked parser.
pub fn lex(source: &JsString) -> Vec<Token> {
    let rules = rules();
    let normalized = rules.carriage_return.replace_all(source, "\n");
    let mut lexer = Lexer::new();
    let mut tokens = Vec::new();
    lexer.block_tokens(&normalized, &mut tokens, false);
    lexer.resolve_inline(&mut tokens);
    tokens
}

struct Lexer {
    rules: &'static Rules,
    links: HashMap<JsString, LinkDefinition>,
    in_link: bool,
    in_raw_block: bool,
    top: bool,
}

#[derive(Default)]
struct BlockquoteContent {
    raw: JsString,
    text: JsString,
    tokens: Vec<Token>,
}

impl BlockquoteContent {
    fn replace_tail(&mut self, token: Token, old_text_length: usize, text: &JsString) {
        let last = self.tokens.last_mut().expect("checked above");
        self.raw = self.raw.slice(0, self.raw.len() - last.raw().len());
        self.raw.push_str(token.raw());
        self.text = self.text.slice(0, self.text.len() - old_text_length);
        self.text.push_str(text);
        *last = token;
    }
}

fn append_segment(value: &mut JsString, segment: &JsString) {
    if !value.is_empty() {
        value.push_str("\n");
    }
    value.push_str(segment);
}

impl Lexer {
    fn new() -> Self {
        Self {
            rules: rules(),
            links: HashMap::new(),
            in_link: false,
            in_raw_block: false,
            top: true,
        }
    }

    fn resolve_inline(&mut self, tokens: &mut [Token]) {
        for token in tokens.iter_mut() {
            match token {
                Token::Heading {
                    inline_source, tokens, ..
                }
                | Token::Paragraph {
                    inline_source, tokens, ..
                }
                | Token::Text {
                    inline_source,
                    tokens: Some(tokens),
                    ..
                } => {
                    if let Some(source) = inline_source.take() {
                        // Keep the checkbox that block lexing can insert before the label.
                        tokens.extend(self.inline_tokens(&source));
                    }
                }
                Token::Blockquote { tokens, .. } => self.resolve_inline(tokens),
                Token::List { items, .. } => {
                    for item in items {
                        self.resolve_inline(&mut item.tokens);
                    }
                }
                Token::Table { header, rows, .. } => {
                    self.resolve_table_cells(header);
                    for row in rows {
                        self.resolve_table_cells(row);
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_table_cells(&mut self, cells: &mut [TableCell]) {
        for cell in cells {
            if let Some(source) = cell.inline_source.take() {
                cell.tokens = self.inline_tokens(&source);
            }
        }
    }

    fn block_tokens(&mut self, source: &JsString, tokens: &mut Vec<Token>, last_paragraph_clipped: bool) {
        let mut source = source.clone();
        let mut last_paragraph_clipped = last_paragraph_clipped;
        let mut source_length = usize::MAX;

        while !source.is_empty() {
            if source.len() >= source_length {
                panic!("Infinite loop on byte: {}", source.units()[0]);
            }
            source_length = source.len();

            let token = self
                .next_block_token(&source)
                .unwrap_or_else(|| panic!("Infinite loop on byte: {}", source.units()[0]));
            source = source.slice(token.raw().len(), source.len());
            let is_paragraph = matches!(&token, Token::Paragraph { .. });
            self.append_block_token(tokens, token, last_paragraph_clipped);
            last_paragraph_clipped &= !is_paragraph;
        }

        self.top = true;
    }

    fn next_block_token(&mut self, source: &JsString) -> Option<Token> {
        self.space(source)
            .or_else(|| self.code(source))
            .or_else(|| self.standalone_block(source))
            .or_else(|| self.def(source))
            .or_else(|| self.table(source))
            .or_else(|| self.lheading(source))
            .or_else(|| self.paragraph_or_text(source))
    }

    fn standalone_block(&mut self, source: &JsString) -> Option<Token> {
        self.fences(source)
            .or_else(|| self.heading(source))
            .or_else(|| self.hr(source))
            .or_else(|| self.blockquote(source))
            .or_else(|| self.list(source))
            .or_else(|| self.html(source))
    }

    fn paragraph_or_text(&self, source: &JsString) -> Option<Token> {
        if self.top
            && let Some(token) = self.paragraph(source)
        {
            return Some(token);
        }
        self.text(source)
    }

    fn append_block_token(&mut self, tokens: &mut Vec<Token>, token: Token, last_paragraph_clipped: bool) {
        match (&token, tokens.last_mut()) {
            (Token::Def { .. }, _) => self.merge_definition_token(tokens, token),
            (Token::Space { raw }, Some(last)) if raw.len() == 1 => last.append_raw(&"\n".into()),
            (
                Token::Code {
                    code_block_style: Some(style),
                    raw,
                    text,
                    ..
                },
                Some(last @ (Token::Paragraph { .. } | Token::Text { .. })),
            ) if style == "indented" => last.merge_block(raw, text),
            (Token::Paragraph { raw, text, .. }, Some(last @ Token::Paragraph { .. })) if last_paragraph_clipped => {
                last.merge_paragraph(raw, text)
            }
            (Token::Text { raw, text, .. }, Some(last @ Token::Text { .. })) => last.merge_text(raw, text),
            _ => tokens.push(token),
        }
    }

    fn merge_definition_token(&mut self, tokens: &mut Vec<Token>, token: Token) {
        if let Some(last @ (Token::Paragraph { .. } | Token::Text { .. })) = tokens.last_mut() {
            last.merge_definition(token.raw());
        } else {
            use std::collections::hash_map::Entry;
            let tag = match &token {
                Token::Def { tag, .. } => tag.clone(),
                _ => unreachable!(),
            };
            if let Entry::Vacant(entry) = self.links.entry(tag) {
                let (href, title) = match &token {
                    Token::Def { href, title, .. } => (href.clone(), title.clone()),
                    _ => unreachable!(),
                };
                entry.insert(LinkDefinition { href, title });
                tokens.push(token);
            }
        }
    }

    fn space(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.newline.captures(source)?;
        let raw = caps.get(0)?.text();
        (!raw.is_empty()).then(|| Token::Space { raw: raw.clone() })
    }

    fn code(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.block_code.captures(source)?;
        let raw = trim_trailing_blank_lines(caps.get(0)?.text());
        let text = self.rules.code_remove_indent.replace_all(&raw, "");
        Some(Token::Code {
            raw,
            lang: None,
            code_block_style: Some(JsString::from("indented")),
            text,
        })
    }

    fn fences(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.fences.captures(source)?;
        let raw = caps.get(0)?.text();
        let text = indent_code_compensation(&raw, caps.get(3).map(|m| m.text()).unwrap_or_default());
        let lang = caps
            .get(2)
            .map(|m| self.rules.any_punctuation.replace_all(trim(m.text()), "$1"));
        Some(Token::Code {
            raw,
            lang,
            code_block_style: None,
            text,
        })
    }

    fn heading(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.heading.captures(source)?;
        let mut text = trim(caps.get(2)?.text());
        if is_match(&self.rules.ending_hash, &text) {
            let trimmed = rtrim(&text, '#');
            if trimmed.is_empty() || is_match(&self.rules.ending_space_char, &trimmed) {
                text = trim(trimmed);
            }
        }
        let raw = rtrim(caps.get(0)?.text(), '\n');
        let depth = caps.get(1)?.text().len() as u8;
        Some(Token::Heading {
            raw,
            depth,
            text: text.clone(),
            tokens: Vec::new(),
            inline_source: Some(text),
        })
    }

    fn hr(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.hr.captures(source)?;
        Some(Token::Hr {
            raw: rtrim(caps.get(0)?.text(), '\n'),
        })
    }

    fn blockquote(&mut self, source: &JsString) -> Option<Token> {
        let caps = self.rules.blockquote.captures(source)?;
        let mut lines: Vec<JsString> = rtrim(caps.get(0)?.text(), '\n').split('\n').collect();
        let mut quote = BlockquoteContent::default();

        while !lines.is_empty() {
            let raw = self.take_blockquote_segment(&mut lines);
            self.lex_blockquote_segment(&raw, &mut quote);
            if lines.is_empty() {
                break;
            }
            let Some(remaining) = self.extend_blockquote_tail(&mut quote, lines) else {
                break;
            };
            lines = remaining;
        }

        Some(Token::Blockquote {
            raw: quote.raw,
            text: quote.text,
            tokens: quote.tokens,
        })
    }

    fn take_blockquote_segment(&self, lines: &mut Vec<JsString>) -> JsString {
        let mut in_blockquote = false;
        let mut consumed = 0;
        for line in lines.iter() {
            if is_match(&self.rules.blockquote_start, line) {
                in_blockquote = true;
            } else if in_blockquote {
                break;
            }
            consumed += 1;
        }
        JsString::join(lines.drain(..consumed), "\n")
    }

    fn lex_blockquote_segment(&mut self, raw: &JsString, quote: &mut BlockquoteContent) {
        let escaped_setext = self.rules.blockquote_setext_replace.replace_all(raw, "\n    $1");
        let text = self.rules.blockquote_setext_replace2.replace_all(escaped_setext, "");
        append_segment(&mut quote.raw, raw);
        append_segment(&mut quote.text, &text);

        let top = self.top;
        self.top = true;
        self.block_tokens(&text, &mut quote.tokens, true);
        self.top = top;
    }

    fn extend_blockquote_tail(&mut self, quote: &mut BlockquoteContent, lines: Vec<JsString>) -> Option<Vec<JsString>> {
        match quote.tokens.last() {
            Some(Token::Code { .. }) => None,
            Some(Token::Blockquote { raw, text, .. }) => {
                let old_text_length = text.len();
                let source = raw.clone() + JsString::from("\n") + JsString::join(lines, "\n");
                let token = self.blockquote(&source).expect("blockquote must re-lex");
                let text = token.text();
                quote.replace_tail(token, old_text_length, &text);
                None
            }
            Some(Token::List { raw, .. }) => {
                let old_text_length = raw.len();
                let source = raw.clone() + JsString::from("\n") + JsString::join(lines, "\n");
                let token = self.list(&source).expect("list must re-lex");
                let raw = token.raw().clone();
                let remaining = source.slice(raw.len(), source.len());
                quote.replace_tail(token, old_text_length, &raw);
                Some(remaining.split('\n').collect())
            }
            _ => Some(lines),
        }
    }

    fn html(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.html_block.captures(source)?;
        let raw = trim_trailing_blank_lines(caps.get(0)?.text());
        let group = caps.get(1).map(|m| m.text()).unwrap_or_default();
        let pre = group == "pre" || group == "script" || group == "style";
        Some(Token::Html {
            raw: raw.clone(),
            block: true,
            pre: Some(pre),
            in_link: None,
            in_raw_block: None,
            text: raw,
        })
    }

    fn def(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.def.captures(source)?;
        let tag = self
            .rules
            .multiple_space_global
            .replace_all(caps.get(1)?.text().to_lowercase(), " ");
        let href = caps
            .get(2)
            .map(|m| {
                self.rules
                    .any_punctuation
                    .replace_all(self.rules.href_brackets.replace_all(m.text(), "$1"), "$1")
            })
            .unwrap_or_default();
        let title = caps.get(3).map(|m| {
            let value = m.text();
            self.rules
                .any_punctuation
                .replace_all(value.slice(1, value.len() - 1), "$1")
        });
        Some(Token::Def {
            raw: rtrim(caps.get(0)?.text(), '\n'),
            tag,
            href,
            title,
        })
    }

    fn table(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.table.captures(source)?;
        let align_source = caps.get(2)?.text();
        if !is_match(&self.rules.table_delimiter, &align_source) {
            return None;
        }

        let headers = split_cells(caps.get(1)?.text(), None);
        let align_source_stripped = self.rules.table_align_chars.replace_all(align_source, "");
        let aligns: Vec<JsString> = align_source_stripped.split('|').collect();
        let rows_source = caps.get(3).map(|m| m.text()).unwrap_or_default();
        let rows_stripped = self.rules.table_row_blank_line.replace_all(&rows_source, "");
        let rows: Vec<JsString> = if trim(rows_source).is_empty() {
            Vec::new()
        } else {
            rows_stripped.split('\n').collect()
        };

        if headers.len() != aligns.len() {
            return None;
        }

        let mut align = Vec::with_capacity(aligns.len());
        for value in &aligns {
            if is_match(&self.rules.table_align_right, value) {
                align.push(Some(Align::Right));
            } else if is_match(&self.rules.table_align_center, value) {
                align.push(Some(Align::Center));
            } else if is_match(&self.rules.table_align_left, value) {
                align.push(Some(Align::Left));
            } else {
                align.push(None);
            }
        }

        let header: Vec<TableCell> = headers
            .into_iter()
            .enumerate()
            .map(|(index, text)| TableCell {
                text: text.clone(),
                tokens: Vec::new(),
                header: true,
                align: align[index],
                inline_source: Some(text),
            })
            .collect();

        let table_rows: Vec<Vec<TableCell>> = rows
            .into_iter()
            .map(|row| {
                split_cells(row, Some(header.len()))
                    .into_iter()
                    .enumerate()
                    .map(|(index, text)| TableCell {
                        text: text.clone(),
                        tokens: Vec::new(),
                        header: false,
                        align: align[index],
                        inline_source: Some(text),
                    })
                    .collect()
            })
            .collect();

        Some(Token::Table {
            raw: rtrim(caps.get(0)?.text(), '\n'),
            header,
            align,
            rows: table_rows,
        })
    }

    fn lheading(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.lheading.captures(source)?;
        let text = trim(caps.get(1)?.text());
        let marker = caps.get(2)?.text();
        Some(Token::Heading {
            raw: rtrim(caps.get(0)?.text(), '\n'),
            depth: if marker.starts_with('=') { 1 } else { 2 },
            text: text.clone(),
            tokens: Vec::new(),
            inline_source: Some(text),
        })
    }

    fn paragraph(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.paragraph.captures(source)?;
        let value = caps.get(1)?.text();
        let text = value.strip_suffix('\n').unwrap_or(value);
        Some(Token::Paragraph {
            raw: caps.get(0)?.text(),
            text: text.clone(),
            tokens: Vec::new(),
            inline_source: Some(text),
        })
    }

    fn text(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.block_text.captures(source)?;
        let raw = caps.get(0)?.text();
        Some(Token::Text {
            raw: raw.clone(),
            text: raw.clone(),
            escaped: None,
            tokens: Some(Vec::new()),
            inline_source: Some(raw),
        })
    }
}
