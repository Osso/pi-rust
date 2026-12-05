use std::cell::Cell;
use std::rc::Rc;

use pi_coding_agent::modes::interactive::components::coordination_message::CoordinationMessageComponent;
use pi_js_compat::js_json::JsString;
use pi_tui::tui::component;
use pi_tui::{Component, Text};

#[test]
fn raw_children_survive_hiding_without_replacement() {
    let raw = JsString::from_utf16(vec![0xd800, b'x' as u16, 0xdc00]);
    let child = component(Text::new(raw.clone(), 0, 0));
    let hidden = Rc::new(Cell::new(false));
    let callback = {
        let hidden = Rc::clone(&hidden);
        Rc::new(move || hidden.get())
    };
    let mut component = CoordinationMessageComponent::new(vec![Rc::clone(&child)], callback);
    let before = component.render(20);
    hidden.set(true);
    assert!(component.render(20).is_empty());
    component.invalidate();
    hidden.set(false);
    assert_eq!(component.render(20), before);
    assert!(Rc::ptr_eq(&component.children()[0], &child));
    assert!(before[0].contains(&raw));
}
