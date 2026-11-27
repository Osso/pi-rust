# Coding-agent keybindings

Match the user-visible catalog, migration and file-loading behavior of frozen `coding-agent/src/core/keybindings.ts` at `e731bb033`. [Module map](../porting/traceability/coding-agent-keybindings.md).

## What it must do

- [x] Expose the complete frozen ordered TUI/app catalog with exact default keys and visible descriptions; do not add an `app.message.copy` action. Tree fold/unfold ordering is platform-independent.
- [x] Include the five question-list actions with their frozen keys and descriptions: toggle all (`tab`), refresh (`ctrl+r`), new (`ctrl+n`), list up (`k`), and list down (`j`).
- [x] Rename legacy keys, preserve an explicitly configured namespaced value, retain unknown extra values and order keys like JavaScript objects.
- [x] Load valid string/array overrides; absent, malformed or non-object files produce empty overrides as in the frozen loader.
- [x] When `pi config` opens, load and install the user's agent-directory keybindings before the selector TUI starts; custom selector navigation and cancel bindings must take effect.
- [x] Keep an absent file error-free with defaults; retain exact Node read/parse and non-object error messages; show `keybindings.json error: …; using default keybindings` on interactive startup and reload, then clear it after a successful reload.
- [x] Reload current file contents, including deletion and repeated keys, through the same registry. Without a configured file path, reload keeps existing bindings.
- [x] Preserve source conflict ordering and key matching; never rewrite the configuration file while loading or migrating it in memory.

## How it works

- [Coding-agent module map](../porting/traceability/coding-agent-keybindings.md)
- [TUI registry authority](../porting/traceability/keybindings.md)

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/keybindings.rs` — catalog, legacy migration, loader and manager.
- `crates/pi-coding-agent/src/cli/config_selector.rs` — install user bindings before the config selector TUI starts.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — source app-action bindings; `/copy` remains a separate command.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_keybindings/mod.rs` and `oracle/coding-agent-keybindings-oracle.ts` — complete exported definitions, migrations, loads and repeated reload/conflict/match/file-byte snapshots.
- `crates/pi-coding-agent/tests/config_selector_cli.rs` — agent-directory overrides are installed by the config selector before input handling.
- `crates/pi-coding-agent/tests/suite_core_3.rs` and `tests/keybindings.rs` — actual file loading, exact absent/read/parse/non-object errors, defaults and recovery.
- `crates/pi-coding-agent/tests/support/interactive_audit_native.rs` — startup/reload warnings and recovery.
- `crates/pi-coding-agent/tests/raw_app_keybindings.rs` — existing UTF-16 file/config boundary proofs.

## Known gaps (current cycle)

No current-cycle load-error or file-decoding gaps remain. The row is done in the [coverage matrix](../porting/coverage.md).

## Out of scope

Windows-only defaults are not executed on this Linux host. Prototype-inherited JavaScript lookup behavior follows the project parity exclusions; existing lossless carriers remain unchanged.
