# Interactive settings selector

Port the frozen `coding-agent/src/modes/interactive/components/settings-selector.ts`. [Traceability](../porting/traceability/interactive-settings-selector.md) records source evidence.

## What it must do

- [x] Preserve row ordering, terminal-image capability gating, search/navigation, toggle callbacks and missing hide-tool/hide-coordination settings.
- [x] Clear an active OSC 9;4 terminal progress indicator immediately when the user disables Terminal progress, even during a turn.
- [x] Preserve fractional/nonfinite numeric configuration display and parsed numeric callbacks through the shared JavaScript number authority.
- [x] Preserve unknown warning properties, lone UTF-16 units, warning submenu state across reopen and callback failure ordering.
- [x] Retain themed Text/SelectList/SettingsList instances for each submenu lifetime; preview, rollback, automatic/single selection and invalidation match these sequences.
- [x] Expose the same live settings list used by inherited Container rendering.
- [x] A row change is saved to the global settings file. When a trusted project `.pi/settings.json` sets the same key (`ROW_SETTINGS_KEYS`), the row keeps the effective project value, side effects use the effective value, and a status says `Saved globally, but <key> in the project's .pi/settings.json still applies` (Supervisor-approved 2026-12-09, QA round 100).
- [x] A row change is written at once; when the write fails (for example a read-only settings directory), a warning `(save, global settings) <error>` appears right away instead of at the next `/reload` (`ui_tests::reload_and_settings::settings_row_change_warns_when_the_save_fails`).

## How it works

- [Module traceability](../porting/traceability/interactive-settings-selector.md)

## Implementation inventory

- `crates/pi-coding-agent-ui/src/modes/interactive/components/settings_selector.rs` and `settings_selector/{submenus,theme_submenu,items}.rs`: settings, select, warning and theme components.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`: settings construction and persistence callbacks.
- `crates/pi-coding-agent-settings/src/core/http_dispatcher.rs`: single f64 timeout-display helper.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/settings_selector.rs`
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::disabling_terminal_progress_clears_the_active_indicator`
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::settings_row_overridden_by_the_project_keeps_the_effective_value` — global write, effective row and side effect, and the notice.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::hide_thinking_row_overridden_by_the_project_keeps_the_effective_value` — the same for Hide thinking.
- `crates/pi-coding-agent/tests/settings_selector.rs::gap_interactive_settings_numeric_displays_and_callbacks` — fractional and nonfinite display text and parsed choice values.
- `crates/pi-coding-agent/tests/settings_selector.rs::gap_interactive_warnings_reopen_after_callback_failure` — warning state changes before callback failure and retains unknown raw fields on reopen.
- `crates/pi-coding-agent/tests/settings_selector.rs::gap_interactive_theme_preview_invalidate_and_rollback` — actual preview theme changes preserve mounted description colors; invalidate, rollback and apply.
- `crates/pi-coding-agent/tests/settings_selector.rs::theme_submenu_previews_and_switches_to_automatic_mode` — automatic mode selection.
- `crates/pi-coding-agent/tests/settings_selector.rs::gap_interactive_settings_live_list_updates_rendered_value` — getter mutation affects inherited rendering; clearing removes rendered children without resetting the list.

## Historical integration evidence

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Invalid JavaScript runtime types are excluded by the approved typed-API boundary. HTTP timeout parsing/runtime is separate from the selector's numeric display. No unknown settings JSON is scrubbed.
