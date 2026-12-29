# Recurring session prompts

The bundled loop extension follows the [common source pin](../porting/source-lock.json); [traceability](../porting/traceability/loop.md) maps the full source module.

## What it must do

- [x] Preserve command/tool metadata, interval parsing/formatting, validation and output. The tool's range error states the real limit (1 to 2147483.647 seconds; fractions are floored to milliseconds). A rejected start leaves the current loop running, and its details describe that loop (`active`, `intervalMs`, `prompt`), not `active: false` (`bundled_commands::rejected_loop_start_reports_the_loop_that_stays_active`, QA round 104).
- [x] Stop replaced/shutdown timers, preserve status/stop behavior, and reject starts after shutdown.
- [x] Send visible custom loop messages with generation/session details, followUp delivery and triggerTurn; allow only one in-flight prompt.
- [x] Defer busy/pending ticks and release deferred work at agent-end only when the pending/in-flight checks permit it. Ignore session continuations and stale generation/session messages.
- [x] Preserve exact UTF-16 prompts and serialized details.
- [x] Persist each successful command or tool start as a `loop` custom entry (`data: {sessionId, intervalSeconds, prompt}`), including before the first conversation message. Explicit stop writes `data: null`. Shutdown cancels the timer without clearing this entry (approved 2026-12-09; `loop_restores_command_and_tool_after_same_session_reopen`, `stopped_loop_does_not_restore_after_reopen`, `loop_survives_runtime_restart_before_first_message`).
- [x] On session start, including self-restart, SIGHUP, server restore, reload, resume and continue, restore the latest active entry for the same session ID. Notify `Loop restored: every <interval>: <prompt>` and schedule the first tick one full interval later (approved 2026-12-09; `loop_restores_command_and_tool_after_same_session_reopen`, `loop_survives_runtime_restart_before_first_message`).
- [x] After tree navigation, run only the loop of the selected branch: stop a loop that it does not contain and restore the one that it does (2026-12-29; `tree_navigation_runs_only_the_loop_of_the_selected_branch`).
- [x] Forked or cloned sessions do not inherit an active loop, even when reopened later. Sessions without a loop entry open without a loop or restore notice (approved 2026-12-09; `forked_loop_does_not_restore_even_on_later_reopen`, `legacy_session_without_loop_entry_opens_inactive`).
- [x] Preserve an active-loop transcript through [empty session cleanup](empty-session-cleanup.md) so it can be resumed before the first conversation message (approved 2026-12-09; `active_loop_keeps_empty_session_available_for_resume`).

## How it works

- [Module traceability](../porting/traceability/loop.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/loop/mod.rs` — controller, timer, command, tool and session-start restore hook.
- `crates/pi-coding-agent-core/src/core/agent_session/extension_bindings/actions.rs` — flush the transcript before appending loop state, even before the first message.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bundled_commands.rs` — command/tool registration, start, stop, timer shutdown, prompt spacing, and validation.
- `crates/pi-coding-agent/tests/loop_runtime.rs::native_loop_delivers_one_prompt_with_exact_utf16_and_wire_details`: visible custom message, delivery options, raw UTF-16 and one prompt in flight.
- `crates/pi-coding-agent/tests/loop_runtime.rs::native_loop_defers_pending_and_busy_ticks_and_ignores_stale_events`: deferral, settlement, continuation, and generation and session guards.
- `crates/pi-coding-agent/tests/loop_runtime.rs::loop_restores_command_and_tool_after_same_session_reopen`, `stopped_loop_does_not_restore_after_reopen`, `forked_loop_does_not_restore_even_on_later_reopen`, `legacy_session_without_loop_entry_opens_inactive`: reopen persisted JSONL with fresh extensions to exercise restore, timer delay, explicit stop, session ownership and old sessions.
- `crates/pi-coding-agent/tests/support/runtime_loop_restart.rs::loop_survives_runtime_restart_before_first_message`, `active_loop_keeps_empty_session_available_for_resume`: runtime restart, cleanup and real extension persistence with no conversation messages.
- `runtime_loop_restart::compacted_loop_restores_the_latest_start_or_stop_on_restart`: when compaction excludes both loop entries from the retained slice, restore the replacement prompt and interval or honor the later stop.

## Out of scope

JS/libuv scheduling races and numeric timer overflow follow the shared parity exclusions; no live providers are used.
