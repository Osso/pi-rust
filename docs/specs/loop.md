# Recurring session prompts

The bundled loop extension follows the [common source pin](../porting/source-lock.json); [traceability](../porting/traceability/loop.md) maps the full source module.

## What it must do

- [x] Preserve command/tool metadata, interval parsing/formatting, validation and output.
- [x] Stop replaced/shutdown timers, preserve status/stop behavior, and reject starts after shutdown.

## How it works

- [Module traceability](../porting/traceability/loop.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/loop/mod.rs` — controller, timer, command and tool.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bundled_commands.rs` — command/tool registration, start, stop, timer shutdown, prompt spacing, and validation.

## Known gaps (current cycle)

- [ ] Send visible custom loop messages with generation/session details, followUp delivery and triggerTurn; allow only one in-flight prompt — no automated test since the TS oracle removal.
- [ ] Defer busy/pending ticks and release deferred work at agent-end only when the pending/in-flight checks permit it. Ignore session continuations and stale generation/session messages — no automated test since the TS oracle removal.
- [ ] Preserve exact UTF-16 prompts and serialized details — no automated test since the TS oracle removal.

## Out of scope

JS/libuv scheduling races and numeric timer overflow follow the shared parity exclusions; no live providers are used.
