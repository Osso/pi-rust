# Recurring session prompts

The bundled loop extension follows the [common source pin](../porting/source-lock.json); [traceability](../porting/traceability/loop.md) maps the full source module.

## What it must do

- [x] Preserve command/tool metadata, interval parsing/formatting, validation and output. The tool's range error states the real limit (1 to 2147483.647 seconds; fractions are floored to milliseconds). A rejected start leaves the current loop running, and its details describe that loop (`active`, `intervalMs`, `prompt`), not `active: false` (`bundled_commands::rejected_loop_start_reports_the_loop_that_stays_active`, QA round 104).
- [x] Stop replaced/shutdown timers, preserve status/stop behavior, and reject starts after shutdown.
- [x] Send visible custom loop messages with generation/session details, followUp delivery and triggerTurn; allow only one in-flight prompt.
- [x] Defer busy/pending ticks and release deferred work at agent-end only when the pending/in-flight checks permit it. Ignore session continuations and stale generation/session messages.
- [x] Preserve exact UTF-16 prompts and serialized details.

## How it works

- [Module traceability](../porting/traceability/loop.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/loop/mod.rs` — controller, timer, command and tool.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bundled_commands.rs` — command/tool registration, start, stop, timer shutdown, prompt spacing, and validation.
- `crates/pi-coding-agent/tests/loop_runtime.rs::native_loop_delivers_one_prompt_with_exact_utf16_and_wire_details`: visible custom message, delivery options, raw UTF-16 and one prompt in flight.
- `crates/pi-coding-agent/tests/loop_runtime.rs::native_loop_defers_pending_and_busy_ticks_and_ignores_stale_events`: deferral, settlement, continuation, and generation and session guards.

## Out of scope

JS/libuv scheduling races and numeric timer overflow follow the shared parity exclusions; no live providers are used.
