# coding-agent clipboard-temp-files traceability

Pinned source: `packages/coding-agent/src/utils/clipboard-temp-files.ts` at `532f7d12cd19235081bd4d6e425bde185652d86f`.

Differential test skipped: behavior is filesystem state; tests use real files and the interactive session lifecycle.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `clipboard-temp-files.ts:3-7` | Tracker exposes `track`, `cleanupReferencedIn`, and `cleanupAll` | `utils::clipboard_temp_files::ClipboardTempFileTracker`; focused tracker tests |
| `clipboard-temp-files.ts:13-19` | File removal is best effort; track paths without duplicates | `remove_file`, `track`; best-effort and tracker cases |
| `clipboard-temp-files.ts:21-30` | Remove tracked paths found in submitted text and forget attempted paths | `cleanup_referenced_in`; reference and unmatched-text tests |
| `clipboard-temp-files.ts:39-50` | Clean immediately while idle; while streaming, wait for `agent_settled` and unsubscribe | `InteractiveMode::submit_main_loop_input`, `defer_clipboard_temp_file_cleanup`, and `cleanup_clipboard_temp_files_after_settled`; `clipboard_temp_file_waits_for_agent_settlement_after_steered_submission` |
| `clipboard-temp-files.ts:52-57` | `cleanupAll` removes every tracked file | `ClipboardTempFileTracker::cleanup_all`; tracker cleanup-all test |
| Interactive mode disposal | Pending settlement callbacks must not target a disposed TUI | `InteractiveMode::stop` unsubscribes pending session listeners before `cleanup_all`; `mode_disposal_cleans_clipboard_files_and_unsubscribes_pending_settlement` |

## Discrepancies

- VERIFIED: Rust cancels pending per-run listeners on mode disposal because its callbacks queue work to the TUI thread; the pinned helper's `cleanupAll` removes files but does not unsubscribe its `agent_settled` listeners.
- VERIFIED: Rust stores paths as `JsString` and unlinks Node-compatible UTF-8 bytes; raw UTF-16 matching is covered by `matches_submitted_text_by_raw_utf16_units_and_unlinks_the_node_encoded_path`.

## Proof inventory

- Tracker behavior: 5 focused cases in `crates/pi-coding-agent/tests/clipboard_temp_files.rs`.
- Interactive lifecycle: 3 focused cases in `ui_tests` in `interactive_mode.rs`.
- Focused proof: tracker tests 5/5 and interactive lifecycle tests 3/3 pass. Logs: `/tmp/pi-rust-repin2/tools3/clipboard-tracker-tests.log`, `clipboard-interactive-active-idle.log`, and `clipboard-interactive-disposal.log`.
- Strict Clippy (`--all-targets -- -D warnings`), cargo check, `cargo fmt --all -- --check`, source inventory, and `git diff --check` pass. Logs: `/tmp/pi-rust-repin2/tools3/clippy-final.log`, `cargo-check-final.log`, `fmt-check-final.log`, and `inventory-final.log`.
