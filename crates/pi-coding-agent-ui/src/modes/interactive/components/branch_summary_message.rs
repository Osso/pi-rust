//! Ported from `coding-agent/src/modes/interactive/components/branch-summary-message.ts`.

use pi_js_compat::{js_format, js_json::JsString};
use std::rc::Rc;

use pi_agent_core::harness::messages::BranchSummaryMessage;
use pi_tui::components::r#box::BoxComponent;
use pi_tui::tui::component;
use pi_tui::{Component, DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme, Spacer, Text};

use super::keybinding_hints::key_text;
use crate::modes::interactive::theme::{ThemeBg, ThemeColor, get_markdown_theme, with_theme};

/// Renders a branch summary message, collapsed or expanded.
pub struct BranchSummaryMessageComponent {
    expanded: bool,
    message: BranchSummaryMessage,
    markdown_theme: Rc<dyn MarkdownTheme>,
    container: BoxComponent,
}

impl BranchSummaryMessageComponent {
    pub fn new(message: BranchSummaryMessage, markdown_theme: Option<Rc<dyn MarkdownTheme>>) -> Self {
        let container = summary_box();
        let mut component = Self {
            expanded: false,
            message,
            markdown_theme: markdown_theme.unwrap_or_else(|| Rc::from(get_markdown_theme())),
            container,
        };
        component.update_display();
        component
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
        self.update_display();
    }

    fn update_display(&mut self) {
        self.container.clear();
        let lead = if self.expanded {
            "Branch Summary"
        } else {
            "Branch summary"
        };
        add_summary_contents(
            &mut self.container,
            "[branch]",
            lead,
            &self.message.summary,
            &self.markdown_theme,
            self.expanded,
        );
    }
}

pub(super) fn summary_box() -> BoxComponent {
    let background = |text: &JsString| with_theme(|theme| theme.bg(ThemeBg::CustomMessageBg, text));
    BoxComponent::new(1, 1, Some(Rc::new(background)))
}

pub(super) fn add_summary_contents(
    container: &mut BoxComponent,
    label: &str,
    lead: impl Into<JsString>,
    summary: &JsString,
    markdown_theme: &Rc<dyn MarkdownTheme>,
    expanded: bool,
) {
    let label = with_theme(|theme| theme.fg(ThemeColor::CustomMessageLabel, js_format!("\x1b[1m{}\x1b[22m", label)));
    container.add_child(component(Text::new(label, 0, 0)));
    container.add_child(component(Spacer::new(1)));

    let lead = lead.into();
    let body = if expanded {
        let color = |text: &JsString| with_theme(|theme| theme.fg(ThemeColor::CustomMessageText, text));
        component(Markdown::with_shared_theme(
            js_format!("**{}**\n\n", lead) + summary,
            0,
            0,
            Rc::clone(markdown_theme),
            Some(DefaultTextStyle {
                color: Some(Box::new(color)),
                ..Default::default()
            }),
            MarkdownOptions::default(),
        ))
    } else {
        let text = with_theme(|theme| {
            theme.fg(ThemeColor::CustomMessageText, js_format!("{} (", lead))
                + &theme.fg(ThemeColor::Dim, key_text("app.tools.expand"))
                + &theme.fg(ThemeColor::CustomMessageText, " to expand)")
        });
        component(Text::new(text, 0, 0))
    };
    container.add_child(body);
}

impl Component for BranchSummaryMessageComponent {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
        self.update_display();
    }
}
