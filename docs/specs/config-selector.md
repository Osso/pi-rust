# Resource configuration selector

Match frozen `4f9e6f8a4` `coding-agent/src/modes/interactive/components/config-selector.ts` and its CLI caller. [Traceability](../porting/traceability/interactive-config-selector.md) records representation and proof boundaries.

## What it must do

- [x] Accept one flat resolved resource set; display Resource Configuration, filter hint, binary checkboxes and grouped resource categories.
- [x] Support navigation, search, and cancellation.
- [x] Write relative +/- resource patterns to each resource's metadata scope; package filters preserve unrelated resource arrays.
- [x] Preserve unmatched UTF-16 units in native paths, search, display and persisted patterns.
- [x] CLI resolves resources once using command settings; legacy local flag does not select a separate view or impose a trust gate.
- [x] Exact frames, paging, and toggle-render callbacks.
- [x] `config` ignores help, unknown, positional and local-scope flags; it opens the selector and exits 0 after close. Trust override flags remain last-wins.


## How it works

- [Component traceability](../porting/traceability/interactive-config-selector.md)
- [CLI integration](../porting/traceability/config-selector.md)

## Implementation inventory

- `crates/pi-coding-agent-ui/src/modes/interactive/components/config_selector.rs`: filtering and rendering; `config_selector/grouping.rs`: resource grouping; `config_selector/settings_toggles.rs`: settings toggles.
- `crates/pi-coding-agent/src/cli/config_selector.rs`: terminal lifecycle and command adapter.
- `crates/pi-coding-agent/src/package_manager_cli/execute.rs`: resource resolution and selector request.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/config_selector.rs`: exact native patterns and raw UTF-16.
- `crates/pi-coding-agent/tests/config_selector_cli.rs`: terminal lifecycle probes.
- `crates/pi-coding-agent/tests/package_command_execution.rs`: command resource-resolution/trust boundary.
- `crates/pi-coding-agent/tests/config_selector.rs::gap_interactive_config_paging_and_toggle_render_callbacks` — exact resource-list frames across pages and one render request per persisted toggle.
- `crates/pi-coding-agent/tests/package_command_execution.rs::gap_interactive_config_ignores_flags_with_last_trust_override_winning` — ignored help, unknown, positional and local flags; both trust override orders return exit 0.

## Historical integration evidence

- [x] Native4, CLI4 (+1 ignored probe), package execution31 and package CLI8 pass at `13e744ba` (see traceability).

## Out of scope

Broader package commands and interactive-mode behavior remain separate slices.

- Home-directory lookup failures during group-label construction reject selector construction and CLI selection; they are not converted to a label or an uncaught in-chain panic.
