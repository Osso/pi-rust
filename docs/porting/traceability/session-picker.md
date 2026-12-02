# session-picker traceability

Frozen source: `packages/coding-agent/src/cli/session-picker.ts` at `0da55c1d3a5d58f978f4f185bf70775ba9f84a61` (all 90 lines audited at `4f9e6f8a4`, unchanged at this pin).
Rust: `crates/pi-coding-agent/src/cli/session_picker.rs`.

| Symbol / branch | Rust | Proof |
|---|---|---|
| `selectSession`, validation/cancel/selection | `select_session`, `SelectSessionOutcome<T>` | existing `main_interactive` PTY picker cases; [approved startup delta](../deltas/startup-session-reuse.json) |
| `loadSessions`, archive filtering and progress | `load_sessions` | `filters_by_archive_flag_and_forwards_progress` |
| Names come from each loaded `SessionInfo.name`, no duplicate name lookup | `is_named` | `metadata_names_order_named_sessions_first_then_by_modification_time` |
| Blank names are unnamed (JS trim) | `is_named` | `blank_names_do_not_count_as_named` |
| Active named-first ordering, then modified-desc within group | `load_sessions` | metadata-name and unnamed-order tests |
| Archived sessions ignore named-first ordering | `load_sessions` | `archived_sessions_are_ordered_only_by_modification_time` |
| Loader rejection propagates | `load_sessions` | `loader_errors_propagate` |

`select_session` passes the control DB path to the selector for mutations, not
for overlaying names. `SessionManager::list*` supplies authoritative metadata names.
Loader futures remain local to the TUI `LocalSet`; no additional dependency.

## Q18 native UTF-16 integration (2026-10-22)

SessionLoader errors, selected path, control-db path and validation callbacks retain JsString. `lossless_interactive_selectors::picker_selection_and_validation_retain_unpaired_path_units` is authored, unexecuted. No primary diagnostics at interactive6.

## Common-pin resident filtering

`loadSessions` excludes resident ids and resident-directory paths before archive filtering/sorting. Added missing shared `is_resident_session` predicate at the same position. RED `/tmp/settings-models-picker-red.log` shows supervisor id/path entries leaked into the current list. `suite_session_1::session_picker::hides_resident_sessions_from_current_and_archived_lists` covers both ids, both resident directories and both archive modes.

Source `loadSessions` is private; no source rewriting or test-only export is introduced. Native concrete loader/progress/order/error tests cover it. `selectSession` startup TUI/keybindings, single-resolution selection, validation-error retry, cancel/exit, render/focus and stop branches map to the existing native/PTY picker fixtures; the frozen interactive no-whole-mode-differential approval applies. Module-load/microtask ordering oddities remain outside the parity bar.

## Native terminal-boundary proof

`startup_ui::session_picker_validation_retry_and_cancel_reach_the_terminal_boundary` runs real select_session with a scripted terminal in a fresh process: explicit dark theme prevents probe input consumption, and input waits for the rendered validation error before retry. It originally asserted the selected path, visible error text, terminal stopped state, and Escape/Ctrl+C cancellation; the delta below extends this to the validator result. No production timing changes were made. Frozen `SessionList.handleInput` never invokes onExit; that keyboard path is unreachable (parent-confirmed 2026-10-25), not a missing native keyboard feature.

GREEN: df6a73a6e: /tmp/settings-models-picker-green.log (7 loaders);9ad0f9f28: /tmp/settings-models-picker-ui-green.log (visible validation retry and both cancel keys). Targeted warning-mode clippy at69513786b: `/tmp/settings-models-checkpoint-clippy.log`, exit0; existing warnings at control_command.rs:55 and sessions_command.rs:136 are unchanged conversions, none on changed lines. Changed Rust/TS manually audited for readability; no in-scope violations.
- Recorded gap (w28): the loader runs the synchronous `SessionManager::list` on the UI thread, so a first-time scan (no metadata index) blocks Escape/progress until it returns; frozen async fs scans yield. Indexed listings are unaffected.
- Bug-hunt fix (w46): the startup picker stops without a clearing frame, so its last screen stays (frozen `ui.stop()` only). Test `session_picker_validation_retry_and_cancel_reach_the_terminal_boundary`.
- Bug-hunt fix (w52): the startup selector host delegates focus to the list and drains its callbacks per key, so an uncached scope clears its rows before the next queued key (frozen `session-selector.ts:563–569,1042–1064`); `queued_picker_keys_cannot_act_on_the_previous_scope` covers Tab+Enter and a three-Tab cycle in one input batch.

## Approved post-pin delta b9f0a260e (2026-12-01)

The callback result is now the successful selection: `ValidateSelection<T>` returns `Result<T, JsString>`, the event carries the owned `T`, and `SelectSessionOutcome<T>::Selected` delivers it after stopping the UI. Path-only callers use an identity validator (the equivalent of the TS no-validator overload). A validation error still displays its message and keeps the selector open; cancel and exit outcomes are unchanged. The per-input-event termination rule below is retained.

VERIFIED: the exact later source's `session-picker-selection.test.ts` passes all four tests. Native `startup_ui::session_picker_validation_retry_and_cancel_reach_the_terminal_boundary` now checks the distinct validator-produced value, one failed and one successful call, cancellation after a failed call, zero calls on immediate Escape/Ctrl+C, terminal stop and no final clear/redraw. The path-only concurrency tests and lossless validation error/path test also pass. The startup caller returns the owned `SessionManager` without reopening. [Branch and proof ledger](../deltas/startup-session-reuse.json).

## Cancellation with queued terminal input

Frozen `session-picker.ts:47–52` calls `ui.stop()` in the cancel callback; `packages/tui/src/terminal.ts:338–339,471–482` prevents later sequences from reaching the stopped UI. Rust `3539b3a45` drained input before reading the picker outcome, so `Ctrl+C` followed by `Ctrl+A` could still archive the highlighted session. `wait_for_picker_outcome` now checks for closure after each dispatched event and flushes renders without polling input again.

- `main_interactive::resume_picker_cancel_discards_later_archive_in_same_pty_write`: waits for the session row and sends `03 01` in one PTY write. RED: the control DB changed and `Session archived` appeared before `No session selected`. GREEN: exit 0, no archive notice or file, and byte-identical JSONL and control DB.
- `main_interactive::resume_picker_keeps_archive_before_cancel_in_same_pty_write`: sends `01 03` instead; GREEN: the prior archive still moves the transcript and its control DB record. `resume_picker_reports_ordinary_archive_before_later_cancel` covers separately dispatched archive/cancel and the visible archive notice.
- `pending_current_and_all_loads_do_not_block_picker_escape` waits for visible loader progress before Escape. `session_picker_validation_retry_and_cancel_reach_the_terminal_boundary` waits for the row and validation error, then checks that closing neither clears nor redraws the last frame. Both and the existing queued-scope test pass.

Focused GREEN: 6/6 `main_interactive::resume*` PTY tests (including ordinary selection and archive), 2/2 picker concurrency tests and 6/6 startup UI tests. Clippy for the coding-agent library, `pi` binary and the three affected test targets passed with `-D warnings`. Formatting and source inventory passed; 901 rows / 210192 locked lines unchanged.
