# Interactive transfer commands

Export the current session, share it as a gist, or copy the last assistant message.

## What it must do

- [x] `/export` uses the shared UTF-16 path parser. A literal lowercase `.jsonl` suffix selects JSONL; all other paths select HTML. Success shows `Session exported to: <path>`. Failure shows `Failed to export session: <message>`.
- [x] The HTML viewer hides closed and unclosed Markdown HTML comments, preserves surrounding text and escaped non-comment HTML, and leaves embedded source data unchanged (`export_html::template_behavior::assistant_markdown_hides_html_comments_in_export`) (QA r118).
- [x] `/share` checks authentication before mounting and focusing the cancellable loader `Creating gist...`. Check cancellation before and after the temporary HTML export and after the upload. Export and upload failures, including a missing gist ID, show `Failed to create gist: <message>`. Escape immediately restores editor focus and shows `Share cancelled`; cancellation during upload sends SIGTERM. Remove the private temporary directory when the export/upload operation finishes.
- [x] `/copy` checks for a last assistant message with text and exact success/error messages. Clipboard work stays delegated to the existing clipboard module.

## Tests asserting this spec

`crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests_commands.rs` uses private native subprocess fixtures (`tests/support/interactive_transfer_commands.rs`):

- `export_commands_write_selected_format` — lowercase JSONL, uppercase suffix HTML, exact complete JSONL bytes (including linear active branch, omitted inactive branch and lossless UTF-16 text), and exact rendered in-memory export error text.
- `copy_commands_preserve_private_clipboard` — missing assistant message, trimmed clipboard bytes and capped failure.
- `share_commands_upload_or_cancel_and_cleanup` — missing gh, authentication failure without a loader focus transition (verified against Escape with an observed mounted loader), successful gist, upload failure, Escape, SIGTERM, restored editor focus and temporary-directory cleanup.

Existing `ui_tests.rs` tests `share_command_displays_and_cancels_loader_during_export`, `share_command_reports_missing_gist_id_with_failure_prefix`, and `share_command_creates_a_gist_and_reports_the_viewer_url` cover the export-stage loader, missing ID and viewer URL.

Full frozen frame comparison is obsolete (5885d8c56).

## Out of scope

Exporter and clipboard algorithms, live providers, public gists and the host clipboard. Tests use private process environments and files only.
