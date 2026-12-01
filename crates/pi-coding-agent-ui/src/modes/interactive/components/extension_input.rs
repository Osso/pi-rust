//! Ported from `coding-agent/src/modes/interactive/components/extension-input.ts`.

use std::time::Instant;
use std::{cell::RefCell, rc::Rc};

use pi_js_compat::{js_format, js_json::JsString, number::js_number_to_string};

use pi_tui::components::input::{Input, InputOptions};
use pi_tui::components::spacer::Spacer;
use pi_tui::components::text::Text;
use pi_tui::keybindings::get_keybindings;
use pi_tui::tui::{Component, ComponentRef, Container, Focusable, component};

use super::dynamic_border::dynamic_border;
use crate::modes::interactive::components::countdown_timer::CountdownTimer;
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::theme::{ThemeColor, with_theme};

/// `ExtensionInputOptions`.
#[derive(Default)]
pub struct ExtensionInputOptions {
    /// Request-render callback for the optional countdown (`opts.tui`).
    pub request_render: Option<Rc<dyn Fn()>>,
    pub timeout: Option<u64>,
    pub secret: bool,
}

/// Simple text input component for extensions.
pub struct ExtensionInputComponent {
    container: Container,
    input: Rc<RefCell<Input>>,
    base_title: JsString,
    countdown: Option<CountdownTimer>,
    on_submit: Rc<dyn Fn(JsString)>,
    on_cancel: Rc<dyn Fn()>,
    focused: bool,
}

impl ExtensionInputComponent {
    pub fn new(
        title: &JsString,
        _placeholder: Option<&JsString>,
        on_submit: Rc<dyn Fn(JsString)>,
        on_cancel: Rc<dyn Fn()>,
        options: ExtensionInputOptions,
    ) -> Self {
        let mut container = Container::new();
        container.add_child(component(dynamic_border()));
        container.add_child(component(Spacer::new(1)));

        let (title_text, countdown) = create_timed_title(
            title,
            |text| with_theme(|theme| theme.fg(ThemeColor::Accent, text)),
            options.timeout,
            options.request_render.as_ref(),
            &on_cancel,
        );
        container.add_child(title_text);
        container.add_child(component(Spacer::new(1)));

        let input = Rc::new(RefCell::new(Input::new(InputOptions { mask: options.secret })));
        container.add_child(input.clone());
        container.add_child(component(Spacer::new(1)));
        container.add_child(component(Text::new(
            js_format!(
                "{}  {}",
                key_hint("tui.select.confirm", "submit"),
                key_hint("tui.select.cancel", "cancel")
            ),
            1,
            0,
        )));
        container.add_child(component(Spacer::new(1)));
        container.add_child(component(dynamic_border()));

        Self {
            container,
            input,
            base_title: title.to_owned(),
            countdown,
            on_submit,
            on_cancel,
            focused: false,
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

pub(super) fn create_timed_title(
    title: &JsString,
    style: fn(JsString) -> JsString,
    timeout: Option<u64>,
    request_render: Option<&Rc<dyn Fn()>>,
    on_cancel: &Rc<dyn Fn()>,
) -> (ComponentRef, Option<CountdownTimer>) {
    let title_text = Rc::new(RefCell::new(Text::new(style(title.clone()), 1, 0)));
    let timing = timeout.filter(|timeout| *timeout > 0).zip(request_render);
    let countdown = timing.map(|(timeout, request_render)| {
        let tick_title = title_text.clone();
        let base_title = title.clone();
        let tick = Rc::new(move |seconds| {
            let text = style(js_format!("{} ({}s)", base_title, js_number_to_string(seconds)));
            tick_title.borrow_mut().set_text(text);
        });
        CountdownTimer::new(timeout as f64, Some(request_render.clone()), tick, on_cancel.clone())
    });
    (title_text, countdown)
}

impl Component for ExtensionInputComponent {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn dispose(&mut self) {
        ExtensionInputComponent::dispose(self);
    }

    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        let keybindings = get_keybindings();
        if keybindings.matches(data, "tui.select.confirm") || data == "\n" {
            let value = self.input.borrow().get_value().clone();
            (self.on_submit)(value);
        } else if keybindings.matches(data, "tui.select.cancel") {
            (self.on_cancel)();
        } else {
            self.input.borrow_mut().handle_input(data);
        }
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Focusable for ExtensionInputComponent {
    fn focused(&self) -> bool {
        self.focused
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.input.borrow_mut().set_focused(focused);
    }
}
