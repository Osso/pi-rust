# Session archive storage

Session archive storage archives and restores session files without changing transcript bytes. [Traceability](../porting/traceability/session-archive-storage.md).

## What it must do

- [x] Compress and restore transcripts while preserving decompressed bytes.
- [x] Roll back restore publication when metadata relocation fails.

## How it works

- [Archive storage trace](../porting/traceability/session-archive-storage.md).
- [Control/store contract](control-store-repin.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_archive_storage.rs` — file and metadata operations.
- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — existing control error carrier adapter.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/idle_session_archive.rs` — archive lifecycle.
- `crates/pi-coding-agent/tests/server_daemon.rs::daemon_unarchive_failure_preserves_archive_and_retry_publishes_update` — preserved compressed data and metadata after failed restore, then successful retry.

## Known gaps (current cycle)

- [ ] Preserve file modes — no automated test since the TS oracle removal.
- [ ] Roll back archive publication when metadata relocation fails; preserve a newer surviving plain transcript — no automated test since the TS oracle removal.
- [ ] When a surviving plain transcript has archived metadata only on its plain path, clear that archived flag before removing an archive. Preserve archived-path relocation and newer plain-transcript precedence — no automated test since the TS oracle removal.
- [ ] Preserve original filesystem, decoder and metadata Error constructors, messages and properties — no automated test since the TS oracle removal.
- [ ] Handle missing-file, already-archived, plain-file and existing-target short circuits without replacing input files — no automated test since the TS oracle removal.

## Out of scope

Exceptional OS faults and runtime races follow repository parity exclusions. Whole manager/control acceptance is separate.
