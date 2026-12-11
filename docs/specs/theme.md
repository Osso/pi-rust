# Theme

Frozen `modes/interactive/theme/theme.ts` defines theme loading, styling, global switching and custom-file reload. [Authority and implementation map](../porting/traceability/theme.md).

## What it must do

- [x] Custom discovery sorts raw filenames, ignores empty/invalid theme names and preserves built-in/custom/registered precedence.
- [x] `--no-themes` disables theme discovery and name lookup from the agent `themes/` directory and package or extension resources. The settings picker still offers `dark`, `light`, and themes loaded from explicit `--theme <path>` arguments. A saved setting that names an excluded theme reports the existing theme-not-found error and uses `dark`. The rule covers the whole process, including startup prompts such as project trust that render before the main TUI.
- [x] 2026-12-11 (QA r146 EEF-3): A theme file that `pi config` disabled in the agent `themes/` directory (settings `"themes": ["-themes/<file>.json"]`) is filtered with the same global-settings rule as disabled extensions and skills. It is not offered in the `/settings` Theme picker, and it is not loaded by name at startup or by `/settings`. A saved setting that names it reports the theme-not-found error and uses `dark`, as `--no-themes` does. `pi config` still lists it so the user can enable it again.
- [x] Registered empty sourcePath fails like absent sourcePath; export key order uses JS indexed-property enumeration.
- [x] All style/adaptor callbacks preserve UTF-16 and live theme swaps; settings cursor retains its factory-time theme. The editor's idle `›` prompt is styled at each render, so a theme switch or file reload recolors it. Markdown strikethrough does not require initialized theme.
- [x] Watch the custom directory, accepting only the watched filename, and debounce reload by 100 ms.
- [x] Reload valid edits on the UI event loop and notify immediately, without requiring a subsequent theme getter.
- [x] Keep the last valid theme after invalid/missing files; observe atomic replacements and later recreation.
- [x] Cache a reload under the watched setting name even when the file's internal name differs.
- [x] Stopping or switching a watcher cancels its pending timer; sibling edits never reload it.
- [x] Direct constructor numeric indices preserve f64 and JS formatting.
- [x] Registration clears first and retains successful earlier inserts on a later name error; duplicates preserve insertion slots.
- [x] setTheme catches callback errors, activates dark, and returns the original UTF-16 message.
- [x] Highlighter formatter throws return raw lines in highlightCode and styled lines in the Markdown adapter.
- [x] OSC and direct RGB numbers retain fractions/nonfinite values; detector luminance and diagnostic text use JavaScript semantics.
- [x] Accept a watch event with no filename.

## How it works

- [Theme traceability](../porting/traceability/theme.md)
- [Interactive controller](interactive-theme-controller.md)

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/modes/interactive/theme/mod.rs` — theme types and styling; `theme/color_resolution.rs` — hex/256-color/ANSI conversion and `vars` resolution; `theme/global_theme.rs` — global theme state and reload lifecycle; `theme/loading.rs` — loading.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/theme.rs` — terminal detection, global theme state, theme validation, names, discovery and export colors.
- `crates/pi-coding-agent/tests/theme_controller.rs` — explicit and preview themes, terminal color scheme, UI listener lifetime.
- `crates/pi-coding-agent/tests/main_interactive.rs::no_themes_restricts_settings_picker_to_builtins_and_explicit_paths` — picker contents with and without `--no-themes`.
- `crates/pi-coding-agent/tests/main_interactive.rs::no_themes_applies_to_the_project_trust_prompt` — the trust prompt never renders an excluded saved theme.
- `crates/pi-coding-agent/tests/main_interactive.rs::no_themes_reports_saved_custom_theme_missing_and_applies_dark` — startup error and rendered dark palette for an excluded saved theme.
- `crates/pi-coding-agent/tests/main_interactive.rs::disabled_agent_theme_is_not_offered_in_settings_picker` — a `pi config`-disabled agent theme is absent from the picker; an enabled sibling stays.
- `crates/pi-coding-agent/tests/main_interactive.rs::disabled_saved_agent_theme_reports_missing_and_applies_dark` — startup error and rendered dark palette for a disabled saved theme.
- `crates/pi-coding-agent/tests/raw_theme_native.rs` and `crates/pi-coding-agent/tests/raw_theme_error.rs` — raw name, path, variable references and error text.
- `crates/pi-tui/tests/editor_rendering.rs::idle_prompt_prefix_follows_a_live_theme_change` — the idle prompt uses the prefix style current at render time.
- `crates/pi-js-compat/tests/math_round.rs` — exact JS gray rounding.
- `crates/pi-coding-agent/tests/theme.rs::native_gap_cases::real_custom_watcher_debounces_and_retains_last_valid_theme` — real filesystem edits coalesce, notify before an external getter, ignore sibling edits, cache under the setting name, retain valid state, and observe replacement and recreation.
- `crates/pi-coding-agent/tests/theme.rs::native_gap_cases::stop_or_switch_cancels_pending_watcher_reload` — pending reloads do not notify after stop or switching to dark.
- `crates/pi-coding-agent/tests/theme.rs::native_gap_cases::direct_numeric_indices_preserve_number_format` — literal foreground and background ANSI bytes for binary64 indices.
- `crates/pi-coding-agent/tests/theme.rs::native_gap_cases::registration_preserves_earlier_inserts_and_duplicate_slots` — incremental registration and stable order for locale-equal names.
- `crates/pi-coding-agent/tests/theme.rs::native_gap_cases::set_theme_callback_error_returns_raw_message_and_activates_dark` — callback throws a raw UTF-16 message and dark becomes active.
- `crates/pi-coding-agent/tests/theme.rs::native_gap_cases::failed_highlighter_returns_raw_lines_or_markdown_styled_lines` — sparse-palette formatter failure yields raw or styled lines.
- `crates/pi-coding-agent/tests/theme.rs::theme_detection_cases::osc_and_direct_rgb_keep_nonfinite_and_fractional_numbers` — OSC channel overflow and direct RGB numbers retain detector output and diagnostic text.
- `crates/pi-coding-agent/tests/theme.rs::native_gap_cases::reloads_theme_for_filename_less_watch_event`: an injected pathless inotify rescan event reloads the palette.

## Out of scope

Whole interactive-mode integration and final workspace acceptance remain parent-owned.
