//! Port of `packages/tui/src/components/markdown.ts`.
//!
//! Rendering walks the ported marked token stream and applies a caller-provided
//! [`MarkdownTheme`]; the token stream itself lives in [`lexer`].

pub mod lexer;
pub mod tokens;

mod lists;
mod mermaid_render;
mod table;
mod table_cell;

use std::cell::RefCell;
use std::rc::Rc;

use pi_js_compat::js_json::JsString;

use super::padded_lines::render_padded_lines;
use crate::terminal_controls::strip_terminal_controls;
use crate::terminal_image::{get_capabilities, has_image_sequence, hyperlink};
use crate::text_units::grapheme_ranges;
use crate::tui::Component;
use crate::utils::{apply_background_to_line, visible_width, wrap_text_with_ansi};

use self::table_cell::pad_table_cell;
use self::tokens::{Align, ListItem, ListStart, TableCell, Token};

const WRAPPED_CELL_STYLE_RESET: &str = "\x1b[22;23;24;25;27;28;29;39m";
const MAX_LIST_MARKER_INDENT: usize = 3;
const MAX_ORDERED_LIST_MARKER_DIGITS: usize = 9;
const MAX_FENCE_INDENT: usize = 3;
const MIN_FENCE_MARKER_LENGTH: usize = 3;
const MIN_TABLE_COLUMN_WIDTH: usize = 1;
const WIDE_TABLE_COLUMN_WIDTH: usize = 2;
const HTML_COMMENT_START: &str = "<!--";
const HTML_COMMENT_END: &str = "-->";

/// Caller-supplied text styling function.
pub type StyleFn = Box<dyn Fn(&JsString) -> JsString>;

/// Default text styling for markdown content.
#[derive(Default)]
pub struct DefaultTextStyle {
    pub color: Option<StyleFn>,
    pub bg_color: Option<StyleFn>,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub underline: bool,
}

/// Theme functions for markdown elements. Each returns styled text with ANSI codes.
pub trait MarkdownTheme {
    fn heading(&self, text: &JsString) -> JsString;
    fn link(&self, text: &JsString) -> JsString;
    fn link_url(&self, text: &JsString) -> JsString;
    fn code(&self, text: &JsString) -> JsString;
    fn code_block(&self, text: &JsString) -> JsString;
    fn code_block_border(&self, text: &JsString) -> JsString;
    fn quote(&self, text: &JsString) -> JsString;
    fn quote_border(&self, text: &JsString) -> JsString;
    fn hr(&self, text: &JsString) -> JsString;
    fn list_bullet(&self, text: &JsString) -> JsString;
    fn bold(&self, text: &JsString) -> JsString;
    fn italic(&self, text: &JsString) -> JsString;
    fn strikethrough(&self, text: &JsString) -> JsString;
    fn underline(&self, text: &JsString) -> JsString;

    fn mermaid_border(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn mermaid_text(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn mermaid_edge(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn mermaid_edge_label(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn mermaid_warning(&self, text: &JsString) -> JsString {
        text.clone()
    }

    fn highlight_code(&self, _code: &JsString, _lang: Option<&JsString>) -> Option<Vec<JsString>> {
        None
    }

    fn code_block_indent(&self) -> JsString {
        "  ".into()
    }
}

/// Options mirroring `MarkdownOptions`.
#[derive(Default)]
pub struct MarkdownOptions {
    pub preserve_ordered_list_markers: bool,
    pub preserve_backslash_escapes: bool,
}

struct InlineStyleContext<'a> {
    apply_text: &'a dyn Fn(&JsString) -> JsString,
    style_prefix: JsString,
}

struct TokenRenderCache {
    next_token_type: Option<String>,
    width: usize,
    fingerprint: String,
    wrapped_lines: Vec<JsString>,
}

pub struct Markdown {
    text: JsString,
    padding_x: usize,
    padding_y: usize,
    theme: Rc<dyn MarkdownTheme>,
    default_text_style: Option<DefaultTextStyle>,
    options: MarkdownOptions,
    render_cache: Option<(usize, Vec<JsString>)>,
    previous_token_caches: Vec<TokenRenderCache>,
    mermaid_enabled: bool,
    mermaid_streaming: bool,
    default_style_prefix: RefCell<Option<JsString>>,
}

impl Markdown {
    pub fn new(
        text: impl Into<JsString>,
        padding_x: usize,
        padding_y: usize,
        theme: Box<dyn MarkdownTheme>,
        default_text_style: Option<DefaultTextStyle>,
        options: MarkdownOptions,
    ) -> Self {
        Self::with_shared_theme(text, padding_x, padding_y, Rc::from(theme), default_text_style, options)
    }

    /// Same as [`Markdown::new`] for a theme shared with the caller.
    pub fn with_shared_theme(
        text: impl Into<JsString>,
        padding_x: usize,
        padding_y: usize,
        theme: Rc<dyn MarkdownTheme>,
        default_text_style: Option<DefaultTextStyle>,
        options: MarkdownOptions,
    ) -> Self {
        Self {
            text: text.into(),
            padding_x,
            padding_y,
            theme,
            default_text_style,
            options,
            render_cache: None,
            previous_token_caches: Vec::new(),
            mermaid_enabled: false,
            mermaid_streaming: false,
            default_style_prefix: RefCell::new(None),
        }
    }

    pub fn set_mermaid_rendering(&mut self, enabled: bool, is_streaming: bool) {
        if (self.mermaid_enabled, self.mermaid_streaming) != (enabled, is_streaming) {
            self.mermaid_enabled = enabled;
            self.mermaid_streaming = is_streaming;
            self.invalidate();
        }
    }

    pub fn set_text(&mut self, text: impl Into<JsString>) {
        let text = text.into();
        if self.text == text {
            return;
        }
        self.text = text;
        self.clear_render_cache();
    }

    pub fn set_padding(&mut self, padding_x: usize, padding_y: usize) {
        if self.padding_x == padding_x && self.padding_y == padding_y {
            return;
        }
        self.padding_x = padding_x;
        self.padding_y = padding_y;
        self.clear_render_cache();
    }

    pub fn set_theme(&mut self, theme: Rc<dyn MarkdownTheme>) {
        if Rc::ptr_eq(&self.theme, &theme) {
            return;
        }
        self.theme = theme;
        *self.default_style_prefix.borrow_mut() = None;
        self.invalidate();
    }

    fn clear_render_cache(&mut self) {
        self.render_cache = None;
    }

    fn render_cached_tokens(&mut self, tokens: &[Token], width: usize) -> Vec<JsString> {
        let mut previous_caches = std::mem::take(&mut self.previous_token_caches).into_iter();
        let mut caches = Vec::with_capacity(tokens.len());
        let mut lines = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            let next_type = tokens.get(index + 1).map(lexer::type_name);
            let fingerprint = serde_json::to_string(token).expect("Markdown token serialization");
            let previous = previous_caches.next().filter(|cache| {
                cache.width == width
                    && cache.next_token_type.as_deref() == next_type
                    && cache.fingerprint == fingerprint
            });
            let cache = previous.unwrap_or_else(|| TokenRenderCache {
                next_token_type: next_type.map(str::to_string),
                width,
                fingerprint,
                wrapped_lines: self.render_and_wrap_token(token, width, next_type),
            });
            lines.extend(cache.wrapped_lines.iter().cloned());
            caches.push(cache);
        }
        self.previous_token_caches = caches;
        lines
    }

    fn render_and_wrap_token(&self, token: &Token, width: usize, next_type: Option<&str>) -> Vec<JsString> {
        self.render_mermaid(token, width)
            .unwrap_or_else(|| self.render_token(token, width, next_type, None))
            .into_iter()
            .flat_map(|line| {
                if has_image_sequence(line.units()) {
                    vec![line]
                } else {
                    wrap_text_with_ansi(&line, width)
                }
            })
            .collect()
    }

    pub fn text(&self) -> &JsString {
        &self.text
    }

    fn render_content(&mut self, width: usize) -> Vec<JsString> {
        if self.text.trim().is_empty() {
            return Vec::new();
        }
        let tokens = lex_display_tokens(&self.text);
        let padded = render_padded_lines(width, self.padding_x, |columns| {
            self.render_cached_tokens(&tokens, columns)
        });
        let background = self
            .default_text_style
            .as_ref()
            .and_then(|style| style.bg_color.as_ref());
        let content_lines: Vec<JsString> = padded
            .lines
            .into_iter()
            .map(|line| {
                if has_image_sequence(line.units()) {
                    return line;
                }
                let line_with_margins = padded.left_margin.clone() + line + &padded.right_margin;
                fill_line(&line_with_margins, width, background)
            })
            .collect();
        let empty_line = JsString::from(" ".repeat(width));
        let empty_lines: Vec<JsString> = std::iter::repeat_with(|| fill_line(&empty_line, width, background))
            .take(self.padding_y)
            .collect();

        let mut result = empty_lines.clone();
        result.extend(content_lines);
        result.extend(empty_lines);
        if result.is_empty() {
            result.push(JsString::default());
        }
        result
    }

    fn apply_default_style(&self, text: &JsString) -> JsString {
        let Some(style) = &self.default_text_style else {
            return text.clone();
        };
        let mut styled = text.clone();
        if let Some(color) = &style.color {
            styled = color(&styled);
        }
        if style.bold {
            styled = self.theme.bold(&styled);
        }
        if style.italic {
            styled = self.theme.italic(&styled);
        }
        if style.strikethrough {
            styled = self.theme.strikethrough(&styled);
        }
        if style.underline {
            styled = self.theme.underline(&styled);
        }
        styled
    }

    fn default_style_prefix(&self) -> JsString {
        if self.default_text_style.is_none() {
            return JsString::default();
        }
        if let Some(prefix) = self.default_style_prefix.borrow().as_ref() {
            return prefix.clone();
        }
        let prefix = Self::style_prefix(&|text| self.apply_default_style(text));
        *self.default_style_prefix.borrow_mut() = Some(prefix.clone());
        prefix
    }

    fn style_prefix(style: &dyn Fn(&JsString) -> JsString) -> JsString {
        let sentinel = "\u{0}";
        let styled = style(&JsString::from(sentinel));
        match styled.find(sentinel) {
            Some(index) => styled.slice(0, index),
            None => JsString::default(),
        }
    }

    fn render_token(
        &self,
        token: &Token,
        width: usize,
        next_token_type: Option<&str>,
        style_context: Option<&InlineStyleContext>,
    ) -> Vec<JsString> {
        let mut lines: Vec<JsString> = Vec::new();
        match token {
            Token::Heading { depth, tokens, .. } => {
                self.render_heading(*depth, tokens, next_token_type, &mut lines);
            }
            Token::Paragraph { tokens, .. } => {
                self.render_paragraph(tokens, style_context, next_token_type, &mut lines);
            }
            Token::Text { .. } => {
                lines.push(self.render_inline_tokens(std::slice::from_ref(token), style_context));
            }
            Token::Code { lang, text, .. } => {
                self.render_code_block(lang, text, next_token_type, &mut lines);
            }
            Token::List { .. } => {
                self.render_list_token(token, width, style_context, next_token_type, &mut lines);
            }
            Token::Table { .. } => {
                lines.extend(self.render_table(token, width, next_token_type, style_context));
            }
            Token::Blockquote { tokens, .. } => {
                self.render_blockquote(tokens, width, next_token_type, &mut lines);
            }
            Token::Hr { .. } => self.render_hr(width, next_token_type, &mut lines),
            Token::Html { raw, .. } => self.render_html(raw, &mut lines),
            Token::Space { .. } => lines.push(JsString::default()),
            _ => {
                if let Some(text) = token.has_text() {
                    lines.push(text.clone());
                }
            }
        }
        lines
    }

    fn render_heading(&self, depth: u8, tokens: &[Token], next_token_type: Option<&str>, lines: &mut Vec<JsString>) {
        let heading_prefix = JsString::from("#".repeat(depth as usize)) + JsString::from(" ");
        let heading_style = |text: &JsString| {
            if depth == 1 {
                self.theme.heading(&self.theme.bold(&self.theme.underline(text)))
            } else {
                self.theme.heading(&self.theme.bold(text))
            }
        };
        let context = InlineStyleContext {
            apply_text: &heading_style,
            style_prefix: Self::style_prefix(&heading_style),
        };
        let heading_text = self.render_inline_tokens(tokens, Some(&context));
        let styled = if depth >= 3 {
            heading_style(&heading_prefix) + heading_text
        } else {
            heading_text
        };
        lines.push(styled);
        if next_token_type.is_some_and(|next| next != "space") {
            lines.push(JsString::default());
        }
    }

    fn render_paragraph(
        &self,
        tokens: &[Token],
        style_context: Option<&InlineStyleContext>,
        next_token_type: Option<&str>,
        lines: &mut Vec<JsString>,
    ) {
        lines.push(self.render_inline_tokens(tokens, style_context));
        if next_token_type.is_some_and(|next| next != "list" && next != "space") {
            lines.push(JsString::default());
        }
    }

    fn render_code_block(
        &self,
        lang: &Option<JsString>,
        text: &JsString,
        next_token_type: Option<&str>,
        lines: &mut Vec<JsString>,
    ) {
        let indent = self.theme.code_block_indent();
        lines.push(
            self.theme
                .code_block_border(&(JsString::from("```") + lang.clone().unwrap_or_default())),
        );
        if let Some(highlighted) = self.theme.highlight_code(text, lang.as_ref()) {
            for line in highlighted {
                lines.push(indent.clone() + line);
            }
        } else {
            for line in text.split('\n') {
                lines.push(indent.clone() + self.theme.code_block(&line));
            }
        }
        lines.push(self.theme.code_block_border(&"```".into()));
        if next_token_type.is_some_and(|next| next != "space") {
            lines.push(JsString::default());
        }
    }

    fn render_list_token(
        &self,
        token: &Token,
        width: usize,
        style_context: Option<&InlineStyleContext>,
        next_token_type: Option<&str>,
        lines: &mut Vec<JsString>,
    ) {
        lines.extend(self.render_list(token, 0, width, style_context));
        if next_token_type.is_some_and(|next| next != "space" && next != "list") {
            lines.push(JsString::default());
        }
    }

    fn render_hr(&self, width: usize, next_token_type: Option<&str>, lines: &mut Vec<JsString>) {
        lines.push(self.theme.hr(&"─".repeat(width.min(80)).into()));
        if next_token_type.is_some_and(|next| next != "space") {
            lines.push(JsString::default());
        }
    }

    fn render_html(&self, raw: &JsString, lines: &mut Vec<JsString>) {
        let visible_html = strip_html_comments(raw).trim();
        if !visible_html.is_empty() {
            lines.push(self.apply_default_style(&visible_html));
        }
    }

    fn render_blockquote(
        &self,
        tokens: &[Token],
        width: usize,
        next_token_type: Option<&str>,
        lines: &mut Vec<JsString>,
    ) {
        let quote_style = |text: &JsString| self.theme.quote(&self.theme.italic(text));
        let quote_style_prefix = Self::style_prefix(&quote_style);
        let has_border = width >= 3;
        let quote_content_width = if has_border { width - 2 } else { width };
        let rendered_quote_lines = self.render_quote_body(tokens, quote_content_width, &quote_style_prefix);
        if !has_border {
            lines.extend(rendered_quote_lines);
            return;
        }
        for quote_line in rendered_quote_lines {
            let styled = apply_quote_style(&quote_line, &quote_style_prefix, quote_style);
            lines.extend(
                wrap_text_with_ansi(&styled, quote_content_width)
                    .into_iter()
                    .map(|wrapped| self.theme.quote_border(&"│ ".into()) + wrapped),
            );
        }
        if next_token_type.is_some_and(|next| next != "space") {
            lines.push(JsString::default());
        }
    }

    /// Renders blockquote children unstyled, dropping trailing empty lines.
    fn render_quote_body(&self, tokens: &[Token], width: usize, style_prefix: &JsString) -> Vec<JsString> {
        let plain = |text: &JsString| text.clone();
        let quote_context = InlineStyleContext {
            apply_text: &plain,
            style_prefix: style_prefix.clone(),
        };
        let mut rendered: Vec<JsString> = Vec::new();
        for (index, quote_token) in tokens.iter().enumerate() {
            let next = tokens.get(index + 1).map(lexer::type_name);
            rendered.extend(self.render_token(quote_token, width, next, Some(&quote_context)));
        }
        while rendered.last().is_some_and(JsString::is_empty) {
            rendered.pop();
        }
        rendered
    }

    /// A terminal hyperlink when supported; otherwise the styled text followed by ` (url)` unless
    /// the text already is the URL (ignoring a `mailto:` prefix).
    fn render_link(&self, link_text: &JsString, raw_text: &JsString, href: &JsString) -> JsString {
        let styled_link = self.theme.link(&self.theme.underline(link_text));
        if get_capabilities().hyperlinks {
            return hyperlink(&styled_link, href);
        }
        let href_for_comparison = href.strip_prefix("mailto:").unwrap_or_else(|| href.clone());
        if raw_text == href || *raw_text == href_for_comparison {
            return styled_link;
        }
        styled_link
            + self
                .theme
                .link_url(&(JsString::from(" (") + JsString::from(href) + JsString::from(")")))
    }

    fn render_inline_tokens(&self, tokens: &[Token], style_context: Option<&InlineStyleContext>) -> JsString {
        let default_apply = |text: &JsString| self.apply_default_style(text);
        let default_context;
        let context = if let Some(context) = style_context {
            context
        } else {
            default_context = InlineStyleContext {
                apply_text: &default_apply,
                style_prefix: self.default_style_prefix(),
            };
            &default_context
        };
        let mut result = JsString::default();
        for token in tokens {
            self.append_inline_token(&mut result, token, context);
        }

        let prefix = &context.style_prefix;
        while !prefix.is_empty() && result.ends_with(prefix) {
            result = result.slice(0, result.len() - prefix.len());
        }
        result
    }

    fn append_inline_token(&self, result: &mut JsString, token: &Token, context: &InlineStyleContext) {
        let apply_text = context.apply_text;
        let apply_text_with_newlines =
            |text: &JsString| JsString::join(text.split('\n').map(|line| apply_text(&line)), "\n");

        match token {
            Token::Escape { raw, text } => {
                let preserve = self.options.preserve_backslash_escapes;
                result.push_str(apply_text_with_newlines(if preserve { raw } else { text }));
            }
            Token::Text { text, tokens, .. } => {
                if let Some(nested) = tokens.as_ref().filter(|nested| !nested.is_empty()) {
                    result.push_str(self.render_inline_tokens(nested, Some(context)));
                } else {
                    result.push_str(apply_text_with_newlines(text));
                }
            }
            Token::Paragraph { tokens, .. } => {
                result.push_str(self.render_inline_tokens(tokens, Some(context)));
            }
            Token::Strong { .. }
            | Token::Em { .. }
            | Token::Codespan { .. }
            | Token::Link { .. }
            | Token::Del { .. } => {
                self.append_styled_inline(result, token, context);
            }
            Token::Br { .. } => result.push_str("\n"),
            Token::Html { raw, .. } => {
                let visible_html = strip_html_comments(raw);
                if !visible_html.is_empty() {
                    result.push_str(apply_text_with_newlines(&visible_html));
                }
            }
            _ => {
                if let Some(text) = token.has_text() {
                    result.push_str(apply_text_with_newlines(text));
                }
            }
        }
    }

    fn append_styled_inline(&self, result: &mut JsString, token: &Token, context: &InlineStyleContext) {
        match token {
            Token::Strong { tokens, .. } => {
                let content = self.render_inline_tokens(tokens, Some(context));
                result.push_str(self.theme.bold(&content));
            }
            Token::Em { tokens, .. } => {
                let content = self.render_inline_tokens(tokens, Some(context));
                result.push_str(self.theme.italic(&content));
            }
            Token::Codespan { text, .. } => {
                result.push_str(self.theme.code(text));
            }
            Token::Link { href, text, tokens, .. } => {
                let link_text = self.render_inline_tokens(tokens, Some(context));
                result.push_str(self.render_link(&link_text, text, href));
            }
            Token::Del { tokens, .. } => {
                let content = self.render_inline_tokens(tokens, Some(context));
                result.push_str(self.theme.strikethrough(&content));
            }
            _ => unreachable!(),
        }
        result.push_str(&context.style_prefix);
    }
}

impl Component for Markdown {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        if let Some((cached_width, lines)) = &self.render_cache
            && *cached_width == width
        {
            return lines.clone();
        }

        let result = self.render_content(width);
        self.render_cache = Some((width, result.clone()));
        result
    }

    fn invalidate(&mut self) {
        self.clear_render_cache();
        self.previous_token_caches.clear();
    }
}

/// Lexes text with terminal controls stripped, tabs expanded and partial closing fences trimmed.
fn lex_display_tokens(text: &JsString) -> Vec<Token> {
    let normalized = strip_terminal_controls(text).replace('\t', "   ");
    let mut tokens = lexer::lex(&normalized);
    trim_partial_closing_fences(&mut tokens);
    tokens
}

/// Pads `line` to `width`, or fills it with the default background when one is set.
fn fill_line(line: &JsString, width: usize, background: Option<&StyleFn>) -> JsString {
    if let Some(background) = background {
        return apply_background_to_line(line, width, |text| background(text));
    }
    let padding = width.saturating_sub(visible_width(line));
    line.clone() + JsString::from(" ".repeat(padding))
}

fn apply_quote_style(
    line: &JsString,
    style_prefix: &JsString,
    quote_style: impl Fn(&JsString) -> JsString,
) -> JsString {
    if style_prefix.is_empty() {
        return quote_style(line);
    }
    quote_style(&line.replace("\u{1b}[0m", JsString::from("\x1b[0m") + style_prefix))
}

fn strip_html_comments(html: &JsString) -> JsString {
    let mut output = Vec::new();
    let mut start = 0;
    while let Some(open) = html.find_from(HTML_COMMENT_START, start) {
        output.extend_from_slice(&html.units()[start..open]);
        let Some(close) = html.find_from(HTML_COMMENT_END, open + HTML_COMMENT_START.len()) else {
            return JsString::from_utf16(output);
        };
        start = close + HTML_COMMENT_END.len();
    }
    output.extend_from_slice(&html.units()[start..]);
    JsString::from_utf16(output)
}

fn contains_wide_grapheme(text: &JsString) -> bool {
    grapheme_ranges(text.units()).any(|(start, end)| visible_width(text.slice(start, end)) == 2)
}

fn fence_indent(units: &[u16]) -> usize {
    units
        .iter()
        .take(MAX_FENCE_INDENT)
        .take_while(|unit| **unit == b' ' as u16)
        .count()
}

/// The marker unit and run length of an opening code fence.
fn opening_fence(units: &[u16]) -> Option<(u16, usize)> {
    let opening_indent = fence_indent(units);
    let marker = units
        .get(opening_indent)
        .copied()
        .filter(|unit| *unit == b'`' as u16 || *unit == b'~' as u16)?;
    let marker_length = units[opening_indent..]
        .iter()
        .take_while(|unit| **unit == marker)
        .count();
    (marker_length >= MIN_FENCE_MARKER_LENGTH).then_some((marker, marker_length))
}

fn has_partial_closing_fence(raw: &JsString) -> bool {
    let units = raw.units();
    let Some((marker, marker_length)) = opening_fence(units) else {
        return false;
    };
    let line_start = units
        .iter()
        .rposition(|&unit| unit == u16::from(b'\n'))
        .map_or(0, |lf| lf + 1);
    let last_units = &units[line_start..];
    let closing_marker = &last_units[fence_indent(last_units)..];
    !closing_marker.is_empty()
        && closing_marker.len() < marker_length
        && closing_marker.iter().all(|unit| *unit == marker)
}

fn trim_partial_closing_fence_text(text: &JsString) -> JsString {
    match text.units().iter().rposition(|unit| *unit == b'\n' as u16) {
        Some(newline) => text.slice(0, newline),
        None => JsString::default(),
    }
}

pub fn trim_partial_closing_fences(tokens: &mut [Token]) {
    let Some(token) = tokens.last_mut() else {
        return;
    };
    match token {
        Token::List { items, .. } => {
            if let Some(item) = items.last_mut() {
                trim_partial_closing_fences(&mut item.tokens);
            }
        }
        Token::Blockquote { tokens, .. } => trim_partial_closing_fences(tokens),
        Token::Code { raw, text, .. } if has_partial_closing_fence(raw) => {
            *text = trim_partial_closing_fence_text(text);
        }
        _ => {}
    }
}
