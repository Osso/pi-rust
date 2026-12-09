# Coding-agent keybindings

Manage the TUI/app keybinding catalog, configuration migration and file loading. [Module map](../porting/traceability/coding-agent-keybindings.md).

## What it must do


- [x] Rename legacy keys.
- [x] Load valid string/array overrides; absent, malformed or non-object files produce empty overrides without configuration overrides.
- [x] When `pi config` opens, load and install the user's agent-directory keybindings before the selector TUI starts; custom selector navigation and cancel bindings must take effect.
- [x] Keep an absent file error-free with defaults; retain exact Node read/parse and non-object error messages; show `keybindings.json error: …; using default keybindings` on interactive startup and reload, then clear it after a successful reload.
- [x] Reload current file contents, including deletion and repeated keys, through the same registry. Without a configured file path, reload keeps existing bindings.
- [x] Do not rewrite the configuration file while loading or migrating it in memory.
- [x] Expose the complete ordered TUI/app catalog with exact default keys and visible descriptions; do not add an `app.message.copy` action. Tree fold/unfold ordering is platform-independent.
- [x] Include the five question-list actions with their specified keys and descriptions: toggle all (`tab`), refresh (`ctrl+r`), new (`ctrl+n`), list up (`k`), and list down (`j`).
- [x] Preserve an explicitly configured namespaced value, retain unknown extra values and order keys like JavaScript objects.
- [x] Preserve conflict ordering, key matching and raw UTF-16 file/config values.
- [x] Resolved keys (`get_keys`, `/hotkeys`, key hints, conflicts) omit configured names that no input can match, such as `definitely-not-a-key` or a lone surrogate; unknown modifier parts are ignored as in matching. The user-binding config keeps the raw values. An action whose configured names are all unusable has no keys, as with `[]`.
- [x] The editor's extra newline encodings (ESC CR, `CSI 13;2~` and other ESC…CR chunks for Shift+Enter; a bare or leading LF for Ctrl+J) insert a newline only while the effective `tui.input.newLine` binding holds that key, in any letter case. An override such as `"f4"` or `[]` removes them like any other default.

## How it works

- [Coding-agent module map](../porting/traceability/coding-agent-keybindings.md)
- [TUI registry authority](../porting/traceability/keybindings.md)

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/keybindings.rs` — catalog, legacy migration, loader and manager.
- `crates/pi-coding-agent/src/cli/config_selector.rs` — install user bindings before the config selector TUI starts.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — source app-action bindings; `/copy` remains a separate command.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/config_selector_cli.rs` — agent-directory overrides are installed by the config selector before input handling.
- `crates/pi-coding-agent/tests/suite_core_3.rs` and `tests/keybindings.rs` — actual file loading, exact absent/read/parse/non-object errors, defaults and recovery.
- `crates/pi-coding-agent/tests/support/interactive_audit_native.rs` — startup/reload warnings and recovery.
- `crates/pi-coding-agent/tests/keybindings.rs::gap_interactive_complete_keybinding_catalog` — literal 93-entry ordered catalog includes exact question actions, defaults, descriptions and excludes message copy.
- `crates/pi-coding-agent/tests/keybindings.rs::gap_interactive_keybinding_migration_order_and_conflicts` — explicit namespaced overrides, sorted extras, numeric property order, raw surrogate, terminal key matching and ordered conflicts.

- `crates/pi-tui/tests/keybindings.rs::resolved_keys_omit_names_that_no_input_can_match` — unusable names leave resolved keys and conflicts but stay in the user config.
- `crates/pi-tui/tests/shifted_delete.rs::legacy_newline_encodings_follow_the_newline_binding` — default, `[]` and `"f4"` newline bindings against ESC CR, `CSI 13;2~` and LF.

## Out of scope

Windows-only defaults are not executed on this Linux host. Prototype-inherited JavaScript lookup behavior follows the project parity exclusions; existing lossless carriers remain unchanged.
