# Session archive storage

Session archive storage archives and restores session files without changing transcript bytes. [Traceability](../porting/traceability/session-archive-storage.md).

## What it must do

- [x] Compress and restore transcripts while preserving decompressed bytes.
- [x] Roll back restore publication when metadata relocation fails.
- [x] Preserve file modes.
- [x] Roll back archive publication when metadata relocation fails; preserve a newer surviving plain transcript.
- [x] When a surviving plain transcript has archived metadata only on its plain path, clear that archived flag before removing an archive. Preserve archived-path relocation and newer plain-transcript precedence.
- [x] Preserve original filesystem, decoder and metadata Error constructors, messages and properties.
- [x] Handle missing-file, already-archived, plain-file and existing-target short circuits without replacing input files.

## How it works

- [Archive storage trace](../porting/traceability/session-archive-storage.md).
- [Control/store contract](control-store-repin.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_archive_storage.rs` — file and metadata operations.
- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — existing control error carrier adapter.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/idle_session_archive.rs` — archive lifecycle.
- `crates/pi-coding-agent/tests/server_daemon/session_admin.rs::daemon_unarchive_failure_preserves_archive_and_retry_publishes_update` — preserved compressed data and metadata after failed restore, then successful retry.
- `crates/pi-coding-agent/tests/idle_session_archive.rs::archive_and_restore_preserve_file_mode` — both publication directions preserve mode and bytes.
- `crates/pi-coding-agent/tests/idle_session_archive.rs::archive_failure_rolls_back_publication` — blocked metadata directory preserves original error fields and restores original transcript.
- `crates/pi-coding-agent/tests/idle_session_archive.rs::archive_restore_prefers_newer_plain_and_clears_metadata` — relocated and legacy archived flags, newer plain transcript and archive removal.
- `crates/pi-coding-agent/tests/idle_session_archive.rs::archive_and_restore_preserve_filesystem_and_decoder_errors` — directory read and corrupt frame constructor, message, errno and code.
- `crates/pi-coding-agent/tests/idle_session_archive.rs::archive_short_circuits_preserve_existing_files` — missing, already-archived, plain and existing-target boundaries preserve bytes.

## Out of scope

Exceptional OS faults and runtime races follow repository parity exclusions. Whole manager/control acceptance is separate.
