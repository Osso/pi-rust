use std::rc::Rc;
use std::sync::Arc;

use pi_coding_agent::core::keybindings::keybindings;
use pi_coding_agent::modes::interactive::components::bash_execution::{BashExecutionComponent, BashExecutionOptions};
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme, set_theme_instance};
use pi_js_compat::js_json::JsString;
use pi_tui::Component;
use pi_tui::keybindings::{KeybindingsManager, set_keybindings};
use pi_tui::utils::strip_terminal_sequences;

fn install_theme() {
    let colors: Vec<(JsString, ColorValue)> = REQUIRED_COLORS
        .iter()
        .map(|name| (JsString::from(*name), ColorValue::Text("#335577".into())))
        .collect();
    let theme = Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).expect("test theme");
    set_theme_instance(Arc::new(theme));
}

fn render_running_hint() -> JsString {
    let mut component = BashExecutionComponent::new("sleep 30", Rc::new(|| {}), false, BashExecutionOptions::default());
    let lines = component.render(120);
    let plain = JsString::join(lines.iter().map(strip_terminal_sequences), "\n");
    component.dispose();
    plain
}

#[test]
fn running_bash_hint_uses_the_remappable_interrupt_key() {
    install_theme();
    let definitions = keybindings();
    set_keybindings(KeybindingsManager::new(definitions.clone(), Vec::new()));
    let default_hint = render_running_hint();
    assert!(default_hint.contains("(escape to cancel)"), "{default_hint:?}");

    let overrides = vec![(JsString::from("app.interrupt"), vec![JsString::from("ctrl+g")])];
    set_keybindings(KeybindingsManager::new(definitions, overrides));
    assert!(render_running_hint().contains("(ctrl+g to cancel)"));
}
