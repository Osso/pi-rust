# config-selector traceability

Frozen source: `packages/coding-agent/src/cli/config-selector.ts` at
`258073c32c31095f6c887f64585f3820893aa130`. Rust:
`crates/pi-coding-agent/src/cli/config_selector.rs`.

Status: done. The re-pin loads and installs keybindings from `agentDir/keybindings.json` before
opening the TUI. The TUI is driven through a scripted `Terminal` in a child probe because
`init_theme` resolves built-in themes from the package directory and edition 2024 forbids a safe
`std::env::set_var` in-process.

## Exported symbols

| TS symbol | Rust | Tests |
| --- | --- | --- |
| `ConfigSelectorOptions` (flat resolved paths/settings/cwd/agentDir) | `ConfigSelectorOptions` | adapter test |
| `selectConfig` | `select_config` | `escape_closes_the_selector`, `ctrl_c_closes_through_the_default_cancel_binding`, `ctrl_c_exits_when_the_cancel_binding_excludes_it` |
| — (command-path adapter) | `TuiConfigSelector` (`package_manager_cli::ConfigSelector`) | `package_command_adapter_returns_ok_after_the_tui_closes` |

## Branches

| # | Branch | Test |
| --- | --- | --- |
| 1 | `initTheme(getTheme(), true)` before the TUI | exercised by every probe (theme watcher started/stopped) |
| 2 | `setKeybindings(KeybindingsManager.create(agentDir))` after theme initialization and before the TUI | Rust `loads_user_keybindings_from_agent_dir`; pinned `config-selector-keybindings.test.ts` |
| 3 | `new TUI(new ProcessTerminal())`; native terminal injection | probe (fake terminal + agent dir) |
| 4 | `onClose` → stop, `stopThemeWatcher`, resolve | `escape_closes_the_selector` |
| 5 | `onExit` → stop, `stopThemeWatcher`, `process.exit(0)` | `ctrl_c_exits_when_the_cancel_binding_excludes_it` |
| 6 | ctrl+c with the default `tui.select.cancel` binding (`escape`, `ctrl+c`) takes the cancel branch first | `ctrl_c_closes_through_the_default_cancel_binding` |
| 7 | live terminal-row callback controls the resource viewport after resize | Rust `resource_list_uses_terminal_height_after_resize`; pinned `config-selector-resize.test.ts` |
| 8 | request-render callback wired to `ui.requestRender()` | probe (`flush_pending_renders` renders) |
| 9 | close stops dispatch before a later key in the same stdin read | `batched_keys_after_config_close_do_not_persist_a_toggle` (Ctrl+C then Space) |

## Deviations

- **Event loop** — the TypeScript TUI owns its loop; Rust's `TUI` is driven by the
  caller. `select_config` polls `process_events_with` every 5 ms and checks for close or exit
  after each event. It flushes settings from dispatched events and renders without polling again.
- **Focus target** — TypeScript focuses `selector.getResourceList()`; the Rust
  `ConfigSelectorComponent` forwards `handle_input` to its resource list and is focusable, so the
  component itself is focused.
- **Settings manager identity** — `TuiConfigSelector` reloads an equivalent `SettingsManager` for
  the TUI because the command-path store owns its manager behind a mutex. Toggles write through
  to the same settings files, and the command exits right after the TUI closes.
  Trust comes from the command's settings manager, not an old-only selector availability field.
- **`process.exit(0)`** — returned as `SelectConfigOutcome::Exit`; the adapter treats both
  outcomes as normal completion because the command's exit status is 0 either way.

## Proof

- **VERIFIED (Node v26.11.1):** pinned `config-selector-keybindings.test.ts` and `config-selector-resize.test.ts` pass 1/1 each (`/tmp/pi-rust-repin2/cli/logs/config-selector-keybindings-source-node-26.11.1.log`, `config-selector-resize-source-node-26.11.1.log`).
- **VERIFIED:** `cargo test -p pi-coding-agent --test config_selector_cli` passes 5/5 with one ignored child entry; it verifies a temporary `agentDir/keybindings.json` is installed and custom cancel bindings are used (`/tmp/pi-rust-repin2/cli/logs/config-selector-cli-current-pin-targeted-precommit.log`).
- **VERIFIED:** `cargo test -p pi-coding-agent --test suite_interactive config_selector::` passes 6/6, including live viewport resizing (`/tmp/pi-rust-repin2/cli/logs/config-selector-live-height-current-pin-precommit.log`).

## Homedir failure propagation

Frozen formatBaseDir → getGroupLabel → buildGroups → constructor throws are carried by NativeNodeError Results through ResourceList and ConfigSelectorComponent construction, then CallbackError from CLI select_config to the existing command error adapter. No panic carrier remains. `differential_config_selector_home` forces getpwuid_r EIO for user/project auto resources; exact source/native class and message match. RED/GREEN: `/tmp/pi-rust-repin-lossless-interactive/config-selector-home-{red,green}.log`.

## Config dispatch re-pin (2026-10-25)

Frozen `handleConfigCommand` ignores help, unknown, positional and local flags;
only project-trust overrides are scanned. It opens `selectConfig` and exits 0.
The native extra help/validation/local action field is removed. DISCREPANCY:
frozen `config --help` opens the UI rather than help; preserved literally.
`config_dispatch_process` drives the real frozen handler and native binary
through private ptys for --help, --bogus, positional extra, -l and a mixed case;
it compares selector entry, filter hint, absence of help/validation output and
exit 0, and requires terminal-mode restoration. Whole component frame proof
remains in the existing selector differential. RED: frozen reached/closed UI,
native printed its extra config help and never entered the selector. The three
validation-only calls are removed from the package-command JSON oracle test.

Process proof: the five-case pty matrix passed after restoring dispatch. One
initial frozen launch produced no bytes by the 10-second startup bound; the
diagnostic run completed all ten processes in 43.5 seconds. Startup alone now
has a 30-second bound; close/exit remains bounded to 10 seconds. Process origin,
arguments and PID are logged so future startup failures are attributable.

Bug hunt 2026-11-30: `pi config` lost every resource toggle and package filter edit: setters queue writes, and the selector loop never flushed them. The loop now flushes the settings queue after each event pass (frozen queue runs after each key event). Proof: `package_command_adapter_persists_a_resource_toggle`.

Bug hunt w62 (pin `0da55c1d3`): frozen `selectConfig` stops the terminal on close or exit, so the input handler cannot receive a later key (`terminal.ts:450–481`). `batched_keys_after_config_close_do_not_persist_a_toggle` reproduced an unwanted `-skills/demo/SKILL.md` write and now verifies no settings file is written. RED/GREEN: `/tmp/fix-batched-keys-red-config.log`, `/tmp/fix-batched-keys-green-config.log`.
