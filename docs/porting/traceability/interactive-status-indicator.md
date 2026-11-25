# Status loaders at pinned source `258073c32`

The standalone TypeScript module `coding-agent/src/modes/interactive/components/status-indicator.ts` is absent from this pin. Its former class API is not current source evidence. Interactive mode now creates TUI `Loader` components directly:

- Working: `interactive-mode.ts:1748-1778` passes the working indicator options to `Loader`; the default is unset at line 465, so `Loader` uses its default frames.
- Compaction: `interactive-mode.ts:3900-3911` creates a `Loader` with `frames: []`; `formatCompactionStartLabel` is at lines 6554-6564.
- Retry: `interactive-mode.ts:3970-3990` creates a warning-colored `Loader` with `frames: []` and updates its message through `CountdownTimer`.
- Branch summary: `interactive-mode.ts:5789-5798` creates an accent-colored `Loader` with `frames: []`.
- Idle: `clearStatusIndicator` at `interactive-mode.ts:1767-1769` clears the status container; it does not render an `IdleStatus` component.

The Rust interactive mode also uses `pi_tui::Loader` directly in `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`. The older Rust-only `status_indicator.rs` module remains, but it is not the current interactive-mode implementation and has no separate TypeScript module at this pin.

`differential_interactive_components::status_loaders_match_pinned_interactive_mode` compares seven visible states against the current source: default working frames, retry, three compaction labels, branch summary, and an empty idle container. The oracle imports the pinned TUI `Loader`, `keybinding-hints.ts::keyText`, and `formatCompactionStartLabel`. Proof log: `/tmp/pi-rust-repin2/triage-tui/status_loaders_match_pinned_interactive_mode.log`.

Older proofs for the removed standalone module do not establish parity at this pin.
