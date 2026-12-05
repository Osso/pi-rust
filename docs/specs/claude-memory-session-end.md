# Claude Memory session-end indexer

The extension launches `claude-memory index-file` after session shutdown. See [traceability](../porting/traceability/claude-memory-session-end.md).

## What it must do

- [x] Skip indexing when the transcript path is set but the file does not exist.
- [x] Launch indexing detached for an existing transcript and record launch failures without failing shutdown.

## How it works

- [Session-end implementation and proof map](../porting/traceability/claude-memory-session-end.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/claude_memory_session_end.rs` — shutdown hook, transcript check, detached indexer, and log writes.

## Tests asserting this spec

- `crates/pi-coding-agent-extensions/src/bundled_extensions/claude_memory_session_end.rs` — file-existence guard and detached launch behavior.

## Known gaps (current cycle)

- [ ] Skip indexing when the session manager has no transcript path — no automated test since the TS oracle removal.

## Out of scope

No live indexer is used. Other filesystem and process OS faults follow the shared parity exclusions.
