use std::rc::Rc;
use std::sync::Arc;

use pi_coding_agent::core::keybindings::keybindings;
use pi_coding_agent::modes::interactive::components::bash_execution::{BashExecutionComponent, BashExecutionOptions};
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme, set_theme_instance};
use pi_js_compat::js_json::JsString;
use pi_tui::Component;
use pi_tui::keybindings::{KeybindingsManager, set_keybindings};
use pi_tui::utils::strip_terminal_sequences;

/// Both tests install the process-global theme and keybindings.
static GLOBALS: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    let _globals = GLOBALS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    install_theme();
    let definitions = keybindings();
    set_keybindings(KeybindingsManager::new(definitions.clone(), Vec::new()));
    let default_hint = render_running_hint();
    assert!(default_hint.contains("(escape to cancel)"), "{default_hint:?}");

    let overrides = vec![(JsString::from("app.interrupt"), vec![JsString::from("ctrl+g")])];
    set_keybindings(KeybindingsManager::new(definitions, overrides));
    assert!(render_running_hint().contains("(ctrl+g to cancel)"));
}

/// Frozen bash-execution.ts:50-66 colors the initial `!!` header with the dim border color; only
/// later display rebuilds switch it to bashMode.
#[test]
fn excluded_command_header_starts_in_the_dim_border_color() {
    let _globals = GLOBALS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let colors: Vec<(JsString, ColorValue)> = REQUIRED_COLORS
        .iter()
        .map(|name| {
            let hex = match *name {
                "dim" => "#111111",
                "bashMode" => "#222222",
                _ => "#335577",
            };
            (JsString::from(*name), ColorValue::Text(hex.into()))
        })
        .collect();
    set_theme_instance(Arc::new(
        Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).expect("test theme"),
    ));
    set_keybindings(KeybindingsManager::new(keybindings(), Vec::new()));
    let mut component = BashExecutionComponent::new("sleep 3", Rc::new(|| {}), true, BashExecutionOptions::default());

    let lines = component.render(80);
    component.dispose();

    let header = lines
        .iter()
        .find(|line| strip_terminal_sequences(*line).contains("$ sleep 3"))
        .expect("header line")
        .to_utf8()
        .unwrap();
    assert!(header.contains("38;2;17;17;17"), "{header:?}");
    assert!(!header.contains("38;2;34;34;34"), "{header:?}");
}
