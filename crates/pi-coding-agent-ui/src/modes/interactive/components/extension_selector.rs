//! Ported from `packages/coding-agent/src/modes/interactive/components/extension-selector.ts`.

use std::time::Instant;
use std::{cell::RefCell, rc::Rc};

use pi_js_compat::{js_format, js_json::JsString};

use pi_tui::components::spacer::Spacer;
use pi_tui::components::text::Text;
use pi_tui::keybindings::get_keybindings;
use pi_tui::tui::{Component, Container, component};

use super::super::theme::{ThemeColor, with_theme};
use super::countdown_timer::CountdownTimer;
use super::dynamic_border::dynamic_border;
use super::extension_input::create_timed_title;
use super::keybinding_hints::{key_hint, raw_key_hint};

const MAX_VISIBLE_OPTIONS: usize = 10;

/// `ExtensionSelectorOptions`.
#[derive(Default)]
pub struct ExtensionSelectorOptions {
    /// Request-render callback for the optional countdown (`opts.tui`).
    pub request_render: Option<Rc<dyn Fn()>>,
    pub timeout: Option<u64>,
    pub on_toggle_tools_expanded: Option<Rc<dyn Fn()>>,
}

/// Generic extension option list with keyboard navigation.
pub struct ExtensionSelectorComponent {
    options: Vec<JsString>,
    selected_index: usize,
    container: Container,
    list_container: Rc<RefCell<Container>>,
    on_select: Rc<dyn Fn(JsString)>,
    on_cancel: Rc<dyn Fn()>,
    base_title: JsString,
    countdown: Option<CountdownTimer>,
    on_toggle_tools_expanded: Option<Rc<dyn Fn()>>,
}

impl ExtensionSelectorComponent {
    pub fn new(
        title: &JsString,
        options: Vec<JsString>,
        on_select: Rc<dyn Fn(JsString)>,
        on_cancel: Rc<dyn Fn()>,
        options_config: ExtensionSelectorOptions,
    ) -> Self {
        let base_title = title.to_owned();
        let (title_text, countdown) = create_timed_title(
            title,
            |text| with_theme(|theme| theme.fg(ThemeColor::Accent, theme.bold(text))),
            options_config.timeout,
            options_config.request_render.as_ref(),
            &on_cancel,
        );

        let list_container = Rc::new(RefCell::new(Container::new()));
        let container = Container::with_children(vec![
            component(dynamic_border()),
            component(Spacer::new(1)),
            title_text,
            component(Spacer::new(1)),
            list_container.clone(),
            component(Spacer::new(1)),
            component(Text::new(
                raw_key_hint("↑↓", "navigate")
                    + "  "
                    + &key_hint("tui.select.confirm", "select")
                    + "  "
                    + &key_hint("tui.select.cancel", "cancel"),
                1,
                0,
            )),
            component(Spacer::new(1)),
            component(dynamic_border()),
        ]);

        let mut selector = Self {
            options,
            selected_index: 0,
            container,
            list_container,
            on_select,
            on_cancel,
            base_title,
            countdown,
            on_toggle_tools_expanded: options_config.on_toggle_tools_expanded,
        };
        selector.update_list();
        selector
    }

    fn update_list(&mut self) {
        let mut list_container = self.list_container.borrow_mut();
        list_container.clear();
        let start = self
            .selected_index
            .saturating_sub(MAX_VISIBLE_OPTIONS / 2)
            .min(self.options.len().saturating_sub(MAX_VISIBLE_OPTIONS));
        let end = (start + MAX_VISIBLE_OPTIONS).min(self.options.len());
        for (index, option) in self.options.iter().enumerate().skip(start).take(end - start) {
            let is_selected = index == self.selected_index;
            let text = if is_selected {
                with_theme(|theme| theme.fg(ThemeColor::Accent, "→ "))
                    + &with_theme(|theme| theme.fg(ThemeColor::Accent, option))
            } else {
                JsString::from("  ") + with_theme(|theme| theme.fg(ThemeColor::Text, option))
            };
            list_container.add_child(component(Text::new(text, 1, 0)));
        }
        if start > 0 || end < self.options.len() {
            let position = js_format!("  ({}/{})", self.selected_index + 1, self.options.len());
            let indicator = with_theme(|theme| theme.fg(ThemeColor::Muted, &position));
            list_container.add_child(component(Text::new(indicator, 0, 0)));
        }
    }

    pub fn poll_countdown(&mut self, now: Instant) {
        if let Some(countdown) = &mut self.countdown {
            countdown.poll(now);
        }
    }

    pub fn dispose(&mut self) {
        if let Some(countdown) = &mut self.countdown {
            countdown.dispose();
        }
    }

    pub fn base_title(&self) -> &JsString {
        &self.base_title
    }
}

impl Component for ExtensionSelectorComponent {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn dispose(&mut self) {
        ExtensionSelectorComponent::dispose(self);
    }

    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, key_data: &JsString) {
        let keybindings = get_keybindings();
        if keybindings.matches(key_data, "app.tools.expand") {
            if let Some(toggle) = &self.on_toggle_tools_expanded {
                toggle();
            }
        } else if keybindings.matches(key_data, "tui.select.up") || key_data == "k" {
            self.selected_index = self.selected_index.saturating_sub(1);
            self.update_list();
        } else if keybindings.matches(key_data, "tui.select.down") || key_data == "j" {
            self.selected_index = (self.selected_index + 1).min(self.options.len().saturating_sub(1));
            self.update_list();
        } else if keybindings.matches(key_data, "tui.select.confirm") || key_data == "\n" {
            // Frozen `if (selected)`: an empty option string is falsy and selects nothing.
            if let Some(selected) = self
                .options
                .get(self.selected_index)
                .filter(|option| !option.is_empty())
            {
                (self.on_select)(selected.clone());
            }
        } else if keybindings.matches(key_data, "tui.select.cancel") {
            (self.on_cancel)();
        }
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }
}
