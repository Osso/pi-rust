use super::metadata::Metadata;
use crate::{
    core::extensions::types::{ExtensionUiComponent, ExtensionUiTheme},
    modes::interactive::theme::ThemeColor,
};
use pi_js_compat::js_json::JsString;
use pi_tui::{
    components::{dynamic_border::DynamicBorder, text::Text},
    tui::{Component, Container},
};
use std::{cell::RefCell, rc::Rc};

pub(super) fn create(target: &JsString, metadata: &Metadata, theme: ExtensionUiTheme) -> Box<dyn ExtensionUiComponent> {
    let palette = theme.read();
    let target = metadata.display_url.as_ref().unwrap_or(target);
    let title = metadata.title.as_ref().filter(|s| !s.is_empty()).unwrap_or(target);
    let mut lines = vec![palette.fg(ThemeColor::Accent, title)];
    if let Some(detail) = metadata.detail.as_ref().filter(|s| !s.is_empty()) {
        lines.push(palette.fg(ThemeColor::Muted, detail));
    }
    lines.push(palette.fg(ThemeColor::Dim, target));
    let border = DynamicBorder::new(Rc::new(move |s| theme.read().fg(ThemeColor::Muted, s)));
    let mut container = Container::new();
    container.add_child(Rc::new(RefCell::new(border)));
    container.add_child(Rc::new(RefCell::new(Text::new(JsString::join(lines, "\n"), 1, 0))));
    Box::new(Widget(RefCell::new(container)))
}

struct Widget(RefCell<Container>);
impl ExtensionUiComponent for Widget {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }
    fn invalidate(&self) {
        self.0.borrow_mut().invalidate();
    }
    fn wants_input(&self) -> bool {
        false
    }
}
