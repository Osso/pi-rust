#![recursion_limit = "256"]

// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[path = "ansi.rs"]
pub mod ansi;
#[path = "ansi_to_html.rs"]
pub mod ansi_to_html;
#[path = "config_selector.rs"]
pub mod config_selector;
#[path = "footer_data_provider.rs"]
pub mod footer_data_provider;
#[path = "footer_status.rs"]
pub mod footer_status;
#[path = "interactive_child_view.rs"]
pub mod interactive_child_view;
#[path = "interactive_mermaid_red.rs"]
pub mod interactive_mermaid_red;
#[path = "interactive_tmux_keyboard.rs"]
pub mod interactive_tmux_keyboard;
#[path = "interactive_workflows.rs"]
pub mod interactive_workflows;
#[path = "lossless_interactive_selectors.rs"]
pub mod lossless_interactive_selectors;
#[path = "main_interactive.rs"]
pub mod main_interactive;
#[path = "raw_footer_statuses.rs"]
pub mod raw_footer_statuses;
#[path = "raw_theme_error.rs"]
pub mod raw_theme_error;
#[path = "raw_theme_native.rs"]
pub mod raw_theme_native;
#[path = "render_region_container.rs"]
pub mod render_region_container;
#[path = "self_restart_sighup_process.rs"]
pub mod self_restart_sighup_process;
#[path = "syntax_highlight.rs"]
pub mod syntax_highlight;
#[path = "tool_execution_renderer_errors.rs"]
pub mod tool_execution_renderer_errors;
#[path = "tool_renderer.rs"]
pub mod tool_renderer;
#[path = "tool_renderers.rs"]
pub mod tool_renderers;

fn dark_theme() -> std::sync::Arc<pi_coding_agent::modes::interactive::theme::Theme> {
    use pi_coding_agent::modes::interactive::theme::{ColorMode, load_theme_from_path, set_theme_instance};
    use pi_js_compat::js_json::JsString;
    use std::sync::Arc;

    // A shared target can reuse a test binary built in a different checkout.
    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory");
    let path = std::path::PathBuf::from(package).join("theme/dark.json");
    let path = JsString::from(path.to_str().expect("fixture path must be UTF-8"));
    let theme = Arc::new(load_theme_from_path(&path, Some(ColorMode::Truecolor)).expect("built-in dark theme"));
    set_theme_instance(Arc::clone(&theme));
    theme
}

// Shared support is compiled once per integration target.
#[path = "support/pty_process_id.rs"]
mod pty_process_id;
#[path = "support/bundled.rs"]
pub mod shared_bundled;
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/pty.rs"]
pub mod shared_pty;
#[path = "support/render_owner.rs"]
pub mod shared_render_owner;
#[path = "../../pi-tui/tests/support/virtual_terminal.rs"]
pub mod shared_tui_virtual_terminal;

#[path = "footer_provider_boundaries.rs"]
mod footer_provider_boundaries;
