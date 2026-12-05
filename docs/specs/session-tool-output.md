# Persisted session tool output

Limit persisted tool results without changing runtime messages. [Source/branch proof](../porting/traceability/session-tool-output.md).

## What it must do

- [x] Apply text-byte, serialized-content and complete-entry caps: drop oversized `details` before reducing otherwise-fitting text; include details removal and minimal identity truncation; preserve unknown fields and exact UTF-16 before the source UTF-8 boundary.
- [x] Scan recursive JSONL files and classify malformed, non-session and changed-file failures.
- [x] Create a backup, publish capped content with the same mode, and skip changed files.
- [x] Preserve raw-entry/property/Buffer.from errors; never silently omit invalid primitive identities.
- [x] Preserve report order and classify other per-file failures.
- [x] Preserve original backup bytes and publish atomically; skip changed files including negative-epoch timestamp races.
- [x] Catch clock callback throws per file, preserving Error.message or String(value); invalid dates report the RangeError message. Callback and catch-conversion failures are fallible.

## How it works

- [Module traceability and proof ledger](../porting/traceability/session-tool-output.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_tool_output.rs`: truncation, serialization and migration.
- `crates/pi-coding-agent-storage/src/core/session_manager.rs`: persisted append/rewrite/fork callers.
- `crates/pi-coding-agent-tools/src/core/external_session_importer.rs`: imported session serialization.
- `crates/pi-coding-agent/src/cli/sessions_command.rs`: CLI error propagation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/session_tool_output.rs`
- `crates/pi-coding-agent/tests/lossless_session_persistence.rs`
- `crates/pi-coding-agent/tests/session_tool_output.rs::raw_tool_output_rejects_null_messages_and_invalid_identities` — raw record and property-access errors and primitive Buffer.from errors.
- `crates/pi-coding-agent/tests/session_tool_output.rs::migration_reports_malformed_and_raw_entry_errors_in_order` — ordered file failures and unchanged bytes.
- `crates/pi-coding-agent/tests/session_tool_output.rs::migrates_oversized_sessions_atomically_and_idempotently` — backup contains unchanged original bytes and published session retains mode.
- `crates/pi-coding-agent/tests/session_tool_output.rs::migration_detects_negative_epoch_timestamp_change` — negative timestamp race preserves original file and creates no backup.
- `crates/pi-coding-agent/tests/session_tool_output.rs::migration_reports_clock_failures_per_file_in_order` — Error/non-Error clock throws and invalid dates become ordered per-file errors.
- `crates/pi-coding-agent/tests/session_tool_output.rs::migration_propagates_unstringifiable_clock_rejection` — catch conversion errors propagate without writing.

## Known gaps (current cycle)

- [x] Recorded gap, approved 2026-10-25: non-string Buffer-like array/array-like/object identities at the minimal fallback are rejected explicitly; frozen may preserve the original value. No single native String conversion exists.

## Out of scope

JavaScript object identity (owned-value approval), Windows-only runtime behavior (approved platform gap), and live-state migration during port verification.
