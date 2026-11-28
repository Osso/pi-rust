# Interactive transfer commands

Port frozen `interactive-mode.ts` export/share/copy handlers. [Source and proof](../porting/traceability/interactive-mode.md).

## What it must do

- [x] `/export` uses the shared UTF-16 path parser. A literal lowercase `.jsonl` suffix selects JSONL; all other paths select HTML. Success shows `Session exported to: <path>`. Failure shows `Failed to export session: <Error.message>`, or `Unknown error` for a non-Error rejection.
- [x] `/share` checks authentication before mounting and focusing the cancellable loader `Creating gist...`. Check cancellation before and after the temporary HTML export and after the upload. Export and upload failures, including a missing gist ID, show `Failed to create gist: <message>`. Escape immediately restores editor focus and shows `Share cancelled`; cancellation during upload sends SIGTERM. Remove the private temporary directory when the export/upload operation finishes.
- [x] `/copy` preserves the frozen last-assistant-text guard and exact success/error messages. Clipboard work stays delegated to the existing clipboard module.

## Tests asserting this spec

- `ui_tests::{export,copy,share}_commands_match_frozen_frames_and_private_effects` and `oracle/interactive-transfer-oracle.mts`: actual frozen handlers/native processes, full chat/loader frames, JSONL bytes, file cleanup, private fake gh and clipboard effects. Eleven cases cover JSONL/HTML success, real in-memory export failure, clipboard absence/success/capped failure, and gh absence/auth/success/error/Escape cancellation.
- `share_command_displays_and_cancels_loader_during_export`, `share_command_reports_missing_gist_id_with_failure_prefix`: real HTML export, loader focus, cancellation before/during export and missing-ID failure.

## Out of scope

Exporter and clipboard algorithms, live providers, public gists and the host clipboard. Tests use private process environments and files only. Timestamped JSONL headers replay the observed native export clock in the frozen oracle; no persisted value is normalized.
