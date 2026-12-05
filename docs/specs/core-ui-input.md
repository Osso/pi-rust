# Extension UI key release and inherited terminal

Native extension custom components can opt into key releases and temporarily
release the TUI terminal for inherited-stdio commands. Contract follows pinned
`packages/tui/src/tui.ts` and the Space Invaders/interactive-shell examples.
Evidence: [traceability](../porting/traceability/core-ui-input.md).

## What it must do

### Component input

- [x] Default key-release opt-out; forward explicit opt-in through the production interactive-mode component adapter to the real TUI filter.
- [x] Continue delivering ordinary presses regardless of release opt-in.

### Terminal ownership

- [x] Expose synchronous stop/start through the factory's TUI handle; terminal release/reacquisition must occur before the method returns.
- [x] Expose forced request-render without changing existing non-forced request-render behavior.
- [x] Preserve interactive-shell command classification, environment options, force prefix, non-TUI result, lifecycle order and full result objects.
- [x] Run shell commands with inherited stdin/stdout/stderr and clear the screen before execution; preserve null statuses for signal/spawn failure.
- [x] Project lone-surrogate input to U+FFFD at existing String boundaries under [compatibility](compatibility.md#out-of-scope).

### Space Invaders

- [x] Preserve Space Invaders held movement/fire, release, timer, collision, scoring, level, pause/save, restart, rendering and disposal behavior.

## How it works

- [Source mapping, behavioral matrix and proof limits](../porting/traceability/core-ui-input.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/types.rs` — native component/TUI API.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — active renderer lifecycle, forced-render queue and input adapter.
- `crates/pi-coding-agent/examples/extensions/space_invaders.rs` — explicitly registered native game.
- `crates/pi-coding-agent/examples/extensions/interactive_shell.rs` — explicitly registered inherited-terminal handler.

## Tests asserting this spec

- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs::ui_tests`
- `crates/pi-coding-agent/tests/example_interactive_shell.rs`
- `crates/pi-coding-agent/tests/extension_example_space_invaders.rs::gap_interactive_space_invaders_held_movement_fire_release_and_save` — real TUI release filtering, timed position and bullet state, pause frame and saved state.
- `crates/pi-coding-agent/tests/extension_example_space_invaders.rs::gap_interactive_space_invaders_collision_score_restart_and_dispose` — victory, scoring, high score, level restart and no timer requests after disposal.
- `crates/pi-coding-agent/tests/extension_example_space_invaders.rs::gap_interactive_space_invaders_requires_interactive_mode` — default registration and noninteractive error notification.

## Historical integration evidence

- [x] The three formerly hanging interactive-mode tests (`command_restart_always_restarts_the_process_and_propagates_errors`, `entry_appended_renders_registered_custom_entries`, `render_session_entries_renders_persisted_custom_entries`) pass in about 1 s each (2026-12-04). [Historical proof limits](../porting/traceability/core-ui-input.md#redgreen-mutation-and-compatibility-proof).

## Out of scope

- Doom-overlay implementation (separate owner).
- Dynamic TypeScript extension loading, already an approved Rust-native boundary.
- Lifecycle calls from a non-owning UI thread; inherited terminal execution occurs synchronously in the owning factory.
- Forged/malformed saved game values, raw lone surrogates in String APIs, broad workspace gates and unrelated baseline fixes.
