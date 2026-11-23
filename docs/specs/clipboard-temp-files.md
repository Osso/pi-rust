# Clipboard temporary files

The interactive mode tracks image files created by clipboard paste and removes them when successful submitted text no longer needs them. The pinned source is `packages/coding-agent/src/utils/clipboard-temp-files.ts`; lifecycle wiring lives in the interactive mode.

## What it must do

- [x] Keep tracked files whose paths do not occur in submitted text.
- [x] After a successful idle submission, remove only tracked files referenced by that text.
- [x] For text queued during an active run, keep referenced files until that session emits `AgentSettled`, not `AgentEnd`.
- [x] If the mode is disposed before settlement, remove every tracked file and unsubscribe pending settlement listeners.
- [x] Ignore file-removal errors and forget each attempted path.

## How it works

- [Clipboard temporary-file lifecycle](../wiki/systems/clipboard-temp-files.md) (implementation notes).

## Implementation inventory

- `crates/pi-coding-agent-base/src/utils/clipboard_temp_files.rs` — track paths and remove referenced or all files.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — defer active-run cleanup to `AgentSettled` and clear pending subscriptions on disposal.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/clipboard_temp_files.rs` — matching, best-effort removal, and cleanup-all behavior.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` (`ui_tests`) — active-run settlement, successful idle submission, and disposal with pending cleanup.

## Known gaps (current cycle)

- [ ] Run final strict Clippy, cargo check, inventory, and diff checks.

## Out of scope

- Clipboard acquisition and image encoding; these are covered by the clipboard-image feature.
- Cleanup of files that are not referenced by submitted text before mode disposal.
