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

#[path = "support/package_themes.rs"]
mod package_themes;
#[path = "support/render_theme.rs"]
mod render_theme;

fn dark_theme() -> std::sync::Arc<pi_coding_agent::modes::interactive::theme::Theme> {
    let theme = render_theme::dark_theme();
    pi_coding_agent::modes::interactive::theme::set_theme_instance(theme.clone());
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
