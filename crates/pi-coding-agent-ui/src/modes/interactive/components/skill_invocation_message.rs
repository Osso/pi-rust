//! Ported from `coding-agent/src/modes/interactive/components/skill-invocation-message.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;

use std::rc::Rc;

use pi_tui::components::r#box::BoxComponent;
use pi_tui::components::text::StyleFn;
use pi_tui::tui::component;
use pi_tui::{Component, Markdown, MarkdownOptions, MarkdownTheme, Text};

use crate::ParsedSkillBlock;
use crate::modes::interactive::components::keybinding_hints::key_text;

use crate::modes::interactive::theme::{ThemeBg, ThemeColor, with_theme};

/// Renders a skill invocation block, collapsed or expanded.
pub struct SkillInvocationMessageComponent {
    expanded: bool,
    skill_block: ParsedSkillBlock,
    markdown_theme: Rc<dyn MarkdownTheme>,
    container: BoxComponent,
}

impl SkillInvocationMessageComponent {
    /// Colors come from the current global theme on every rebuild, as in frozen `theme.*` calls.
    pub fn new(skill_block: ParsedSkillBlock, markdown_theme: Rc<dyn MarkdownTheme>) -> Self {
        let container = BoxComponent::new(
            1,
            1,
            Some(Rc::new(|text: &JsString| {
                with_theme(|theme| theme.bg(ThemeBg::CustomMessageBg, text))
            })),
        );
        let mut component = Self {
            expanded: false,
            skill_block,
            markdown_theme,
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
        if self.expanded {
            let label = with_theme(|theme| theme.fg(ThemeColor::CustomMessageLabel, "\u{1b}[1m[skill]\u{1b}[22m"));
            self.container.add_child(component(Text::new(label, 0, 0)));
            let header = JsString::from("**") + &self.skill_block.name + "**\n\n";
            let color: StyleFn =
                Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::CustomMessageText, text)));
            let markdown = Markdown::with_shared_theme(
                header + &self.skill_block.content,
                0,
                0,
                self.markdown_theme.clone(),
                Some(pi_tui::DefaultTextStyle {
                    color: Some(Box::new(move |text: &JsString| color(text))),
                    ..Default::default()
                }),
                MarkdownOptions::default(),
            );
            self.container.add_child(component(markdown));
        } else {
            let line = with_theme(|theme| {
                theme.fg(ThemeColor::CustomMessageLabel, "\u{1b}[1m[skill]\u{1b}[22m ")
                    + &theme.fg(ThemeColor::CustomMessageText, &self.skill_block.name)
                    + &theme.fg(
                        ThemeColor::Dim,
                        &js_format!(" ({} to expand)", key_text("app.tools.expand")),
                    )
            });
            self.container.add_child(component(Text::new(line, 0, 0)));
        }
    }
}

impl Component for SkillInvocationMessageComponent {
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
        self.update_display();
    }
}
