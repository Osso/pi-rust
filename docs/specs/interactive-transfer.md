# Interactive transfer commands

Export the current session, share it as a gist, or copy the last assistant message.

## What it must do

- [x] `/export` uses the shared UTF-16 path parser. A literal lowercase `.jsonl` suffix selects JSONL; all other paths select HTML. Success shows `Session exported to: <path>`. Failure shows `Failed to export session: <Error.message>`, or `Unknown error` for a non-Error rejection.
- [x] `/share` checks authentication before mounting and focusing the cancellable loader `Creating gist...`. Check cancellation before and after the temporary HTML export and after the upload. Export and upload failures, including a missing gist ID, show `Failed to create gist: <message>`. Escape immediately restores editor focus and shows `Share cancelled`; cancellation during upload sends SIGTERM. Remove the private temporary directory when the export/upload operation finishes.
- [x] `/copy` checks for a last assistant message with text and exact success/error messages. Clipboard work stays delegated to the existing clipboard module.

## Tests asserting this spec

`crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests_commands.rs` uses private native subprocess fixtures (`tests/support/interactive_transfer_commands.rs`):

- `export_commands_write_selected_format` — lowercase JSONL, uppercase suffix HTML, lossless UTF-16 text in JSONL, and in-memory export failure.
- `copy_commands_preserve_private_clipboard` — missing assistant message, trimmed clipboard bytes and capped failure.
- `share_commands_upload_or_cancel_and_cleanup` — missing gh, authentication failure, successful gist, upload failure, Escape, SIGTERM, restored editor focus and temporary-directory cleanup.

Existing `ui_tests.rs` tests `share_command_displays_and_cancels_loader_during_export`, `share_command_reports_missing_gist_id_with_failure_prefix`, and `share_command_creates_a_gist_and_reports_the_viewer_url` cover the export-stage loader, missing ID and viewer URL.

## Known gaps

- Export non-Error rejection, exact export error text, and exact complete JSONL artifact bytes are not asserted at the command boundary.
- Authentication failure cases assert the error and restored focus, not that the loader never mounted. Full frozen frame comparison is obsolete (5885d8c56).

## Out of scope

Exporter and clipboard algorithms, live providers, public gists and the host clipboard. Tests use private process environments and files only.
