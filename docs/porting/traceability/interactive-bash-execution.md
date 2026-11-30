# components/bash-execution.ts

## Common-pin numeric prerequisite

Frozen `4f9e6f8a4` `bash-execution.ts:32,116–127,248–250` declares a number/undefined exit code, uses `exitCode !== 0` for the error state (after cancellation), and interpolates it into `(exit ${this.exitCode})`. Parent-cleared [bash re-pin](bash.md) changes only that carrier/comparison/label to f64/shared JS number spelling, removes the restored-history i32 narrowing, and adapts callers/test literals. The existing component group is partitioned into one bounded, nonduplicated test: seven frozen finite/basic frames include fractional/exponent labels and are GREEN (`bash-exit-ui.log`). Other component behavior is not re-pinned by this prerequisite.

Source: `coding-agent/src/modes/interactive/components/bash-execution.ts`
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/bash_execution.rs`

Tests: `interactive_components_c.rs::bash_execution_*`; current-pin differential `bash_execution_matches_the_pinned_typescript_source` (8 frames).

| Symbol / branch | Rust item | Proof |
|---|---|---|
| `BashExecutionComponent` | `BashExecutionComponent` | behavioral + differential |
| `BashExecutionOptions.showElapsed` default true | `BashExecutionOptions` | timer test |
| border color `bashMode` / `dim` for excluded | constructor | differential exclude case |
| `setExpanded` | `set_expanded` | differential |
| `appendOutput` sanitizes terminal/binary/C1 controls, then normalizes `\r\n`/`\r` | `append_output` via `sanitize_tool_display_text` | current-pin differential includes ANSI, NUL, BEL, DEL and C1 controls; native suite 4/4 |
| incomplete-line continuation | last-line append | behavioral |
| `setComplete` status (`cancelled` > `error` > `complete`) | `set_complete` | behavioral + differential |
| context truncation (`DEFAULT_MAX_LINES`/`BYTES`) | `truncate_tail` | behavioral |
| preview slice of last 20 lines + hidden count | `PREVIEW_LINES` | behavioral |
| collapsed width-aware visual truncation | `VisualPreview` | behavioral |
| expanded output | expanded arm | differential |
| loader message with elapsed prefix | `format_timer` + `set_message` | behavioral |
| elapsed timer interval 1000ms | `poll_timer`/`next_timer_deadline` | timer test |
| status parts: elapsed, hidden lines, cancelled, exit, truncation warning | status arm | behavioral |
| `getOutput` / `getCommand` | `get_output` / `get_command` | differential |

## Re-pin e731bb033: running cancel hint

Frozen BashExecution uses `keyText("app.interrupt")` for both the initial Loader message and each running-state update. Rust now uses `key_text("app.interrupt")` in both paths; the old `tui.select.cancel` default also named `ctrl+c`, which clears the editor instead of interrupting the command. `running_bash_hint_uses_the_remappable_interrupt_key` asserts the default `escape` text and a remapped `ctrl+g` binding. The test runs in its own integration target to isolate the process-global keybinding registry.

VERIFIED: the targeted test passes 1/1 at `/tmp/pi-rust-repin3/modes/bash-execution-green.log`.

## Gaps

- `setInterval` is exposed as `poll_timer(now)`/`next_timer_deadline`; the TUI drives it.
- `Date.now()` is replaced by `Instant` deltas, which is the same monotonic elapsed source.

## Re-pin 258073c32

The source now uses `sanitizeToolDisplayText` before newline normalization. Rust uses the shared `sanitize_tool_display_text`, preserving the existing chunk-concatenation and line-ending behavior. The new current-pin case compares both rendered output and `getOutput()` for NUL, BEL, DEL and C1 units; the existing ANSI/CRLF case remains covered.

The source adds explicit checks for undefined array elements while joining chunks. Rust stores lines in a contiguous `Vec`; that representation cannot contain array holes, and the join branch runs only for a nonempty vector, so the TypeScript-only guard has no Rust runtime counterpart.

Proof artifacts:
- `/tmp/pi-rust-repin2/interactive/bash-execution-differential-green.log`: current-pin differential 1/1 across 8 frames.
- `/tmp/pi-rust-repin2/interactive/bash-execution-native-green.log`: native BashExecution tests 4/4.
- `/tmp/pi-rust-repin2/interactive/bash-execution-clippy.log`: `cargo clippy -p pi-coding-agent-ui -p pi-coding-agent --all-targets -- -D warnings` passes; `cargo fmt --all -- --check` passes; source inventory passes with 846 rows, done 524 / gap 23 / partial 10 / todo 289.

## Q18 native UTF-16

Command/output, truncation preview, loader/status/path labels and cached visual lines use `JsString`. No encoding at component construction. `raw_error_consumer_components::bash_execution_keeps_raw_command_and_streamed_output` written **unexecuted**, coding-agent blocked.

Bug hunt 2026-11-30: the initial command header uses the border color (dim for `!!` commands) as in the frozen constructor; later display rebuilds use bashMode. Proof: `excluded_command_header_starts_in_the_dim_border_color`.
- Bug-hunt fix (w50): `InteractiveMode::poll_timers` drives every active `BashExecutionComponent::poll_timer`, so a silent `!` command updates `Running Ns...` each second like the frozen interval. Test `silent_user_bash_updates_its_elapsed_time_label`.
