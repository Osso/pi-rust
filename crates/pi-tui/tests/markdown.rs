//! Port of `packages/tui/test/markdown.test.ts`.

#[path = "support/markdown_theme.rs"]
mod markdown_theme;
#[path = "support/virtual_terminal.rs"]
mod virtual_terminal;

use std::cell::RefCell;
use std::rc::Rc;

use pi_js_compat::js_json::JsString;
use pi_tui::TUI;
use pi_tui::components::markdown::{DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme};
use pi_tui::terminal_image::{TerminalCapabilities, reset_capabilities_cache, set_capabilities};
use pi_tui::tui::{Component, TuiExt, component};
use pi_tui::utils::visible_width;

use self::markdown_theme::{BG_BLUE, CYAN, ChalkTheme, GRAY, MAGENTA, YELLOW, apply as apply_chalk};
use self::virtual_terminal::concrete;

fn lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn markdown(text: &str) -> Markdown {
    Markdown::new(text, 0, 0, Box::new(ChalkTheme), None, MarkdownOptions::default())
}

fn markdown_with(
    text: &str,
    padding_x: usize,
    padding_y: usize,
    default_style: Option<DefaultTextStyle>,
    options: MarkdownOptions,
) -> Markdown {
    Markdown::new(text, padding_x, padding_y, Box::new(ChalkTheme), default_style, options)
}

fn render(markdown: &mut Markdown, width: usize) -> Vec<JsString> {
    markdown.render(width)
}

fn strip_sgr(line: &JsString) -> JsString {
    let mut result = JsString::default();
    let mut chars = line.units().iter().copied().peekable();
    while let Some(ch) = chars.next() {
        if ch == 27 && chars.peek() == Some(&91) {
            chars.next();
            copy_unless_sgr(&mut chars, &mut result);
        } else {
            result.push_unit(ch);
        }
    }
    result
}

/// Consume the CSI body after `ESC [`: drop a complete SGR sequence, copy anything else verbatim.
fn copy_unless_sgr(chars: &mut impl Iterator<Item = u16>, result: &mut JsString) {
    let mut sequence = JsString::default();
    for next in chars.by_ref() {
        if next == 109 {
            return;
        }
        if (48..=57).contains(&next) || next == 59 {
            sequence.push_unit(next);
            continue;
        }
        push_csi_prefix(result, &sequence);
        result.push_unit(next);
        return;
    }
    push_csi_prefix(result, &sequence);
}

fn push_csi_prefix(result: &mut JsString, sequence: &JsString) {
    result.push_unit(27);
    result.push_unit(91);
    result.push_str(sequence);
}

fn plain(markdown: &mut Markdown, width: usize) -> Vec<JsString> {
    render(markdown, width)
        .into_iter()
        .map(|line| strip_sgr(&line).trim_end())
        .collect()
}

fn joined(markdown: &mut Markdown, width: usize) -> JsString {
    JsString::join(render(markdown, width), "\n")
}

fn color_style(style: markdown_theme::Style) -> Box<dyn Fn(&JsString) -> JsString> {
    Box::new(move |text: &JsString| apply_chalk(&[style], text))
}

struct MermaidTheme;

impl MarkdownTheme for MermaidTheme {
    fn heading(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn link(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn link_url(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn code(&self, text: &JsString) -> JsString {
        apply_chalk(&[YELLOW], text)
    }
    fn code_block(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn code_block_border(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn quote(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn quote_border(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn hr(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn list_bullet(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn bold(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn italic(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn strikethrough(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn underline(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn mermaid_border(&self, text: &JsString) -> JsString {
        apply_chalk(&[GRAY], text)
    }
    fn mermaid_text(&self, text: &JsString) -> JsString {
        apply_chalk(&[CYAN], text)
    }
    fn mermaid_edge(&self, text: &JsString) -> JsString {
        apply_chalk(&[MAGENTA], text)
    }
}

struct MarkdownWithInput {
    markdown: Markdown,
    line_count: Rc<RefCell<usize>>,
}

impl Component for MarkdownWithInput {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let mut lines = self.markdown.render(width);
        *self.line_count.borrow_mut() = lines.len();
        lines.push("INPUT".into());
        lines
    }

    fn invalidate(&mut self) {
        self.markdown.invalidate();
    }
}

struct QuotedListTheme;

impl MarkdownTheme for QuotedListTheme {
    fn heading(&self, text: &JsString) -> JsString {
        ChalkTheme.heading(text)
    }
    fn link(&self, text: &JsString) -> JsString {
        ChalkTheme.link(text)
    }
    fn link_url(&self, text: &JsString) -> JsString {
        ChalkTheme.link_url(text)
    }
    fn code(&self, text: &JsString) -> JsString {
        ChalkTheme.code(text)
    }
    fn code_block(&self, text: &JsString) -> JsString {
        ChalkTheme.code_block(text)
    }
    fn code_block_border(&self, text: &JsString) -> JsString {
        ChalkTheme.code_block_border(text)
    }
    fn quote(&self, text: &JsString) -> JsString {
        JsString::from("\x1b[38;5;42m") + text + "\x1b[39m"
    }
    fn quote_border(&self, text: &JsString) -> JsString {
        ChalkTheme.quote_border(text)
    }
    fn hr(&self, text: &JsString) -> JsString {
        ChalkTheme.hr(text)
    }
    fn list_bullet(&self, text: &JsString) -> JsString {
        JsString::from("\x1b[38;5;33m") + text + "\x1b[39m"
    }
    fn bold(&self, text: &JsString) -> JsString {
        ChalkTheme.bold(text)
    }
    fn italic(&self, text: &JsString) -> JsString {
        ChalkTheme.italic(text)
    }
    fn strikethrough(&self, text: &JsString) -> JsString {
        ChalkTheme.strikethrough(text)
    }
    fn underline(&self, text: &JsString) -> JsString {
        ChalkTheme.underline(text)
    }
}

fn without_hyperlinks() {
    set_capabilities(TerminalCapabilities {
        images: None,
        true_color: false,
        hyperlinks: false,
    });
}

fn with_hyperlinks() {
    set_capabilities(TerminalCapabilities {
        images: None,
        true_color: false,
        hyperlinks: true,
    });
}

fn strip_osc8(text: &JsString) -> JsString {
    let mut result = JsString::default();
    let mut rest = text.clone();
    while let Some(start) = rest.find("\x1b]8;;") {
        result.push_str(rest.slice(0, start));
        let after = rest.slice(start + 5, rest.len());
        if let Some(end) = after.find("\x1b\\") {
            rest = after.slice(end + 2, after.len());
        } else {
            return result;
        }
    }
    result + rest
}

#[path = "markdown/part_1.rs"]
mod part_1;

#[path = "markdown/part_2.rs"]
mod part_2;

#[path = "markdown/part_3.rs"]
mod part_3;
