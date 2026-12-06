# Interactive session import

Parse import and export paths, and confirm and perform session imports. [Historical source/proof map](../porting/traceability/interactive-mode.md#path-arguments-and-import-command-2026-10-25).

## What it must do

- [x] Parse `/import` and `/export` arguments using the exact command-space prefix, JavaScript whitespace, first quoted delimiter and UTF-16 slices. Preserve an explicitly quoted empty argument separately from an absent argument.
- [x] Confirm before importing; cancellation preserves the current session/status and emits `Import cancelled`. After confirmation, stop the loading animation and clear the status container.
- [x] Honor a runtime before-switch cancellation. Successful import emits `Session imported from: <path>` and restores imported messages.
- [x] A typed missing cwd prompts for fallback; rejection emits cancellation. A failed retry rejects at the original await boundary rather than becoming a recoverable error or a new fatal catch.
- [x] Typed missing-file errors remain recoverable; an ordinary factory Error with similar text is fatal, with the exact full frame and exit1.
- [x] Match successful fallback-cwd retry and a cancellation returned by that retry, including exact restored messages and copied JSONL bytes.
- [x] Preserve the source in-memory import empty-directory failure before runtime callbacks; it is a recorded discrepancy, not a new native recovery path.
- [x] Fatal runtime errors display Error.message or the original ordinary raw rejection's JavaScript String value, retaining UTF-16 text.

## How it works

- [Interactive map](../porting/traceability/interactive-mode.md#path-arguments-and-import-command-2026-10-25)
- [Runtime/error authority](../porting/traceability/agent-session-runtime.md#missing-import-error-identity-2026-10-25)

## Implementation inventory

- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — argument helper, confirmation, import outcomes and typed recovery.
- `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs` — persistence and lifecycle authority.

## Tests asserting this spec

`crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests_commands.rs`:

- `import_export_path_arguments` — 26 explicit argument cases, including quoted unpaired UTF-16 and quoted empty arguments.
- `import_confirmation_cancellation_and_recovery` — isolated runtime/dialog processes, initial and retry cancellation, recoverable missing file, usage, and status preservation/clearing.
- `import_success_and_retry_restore_messages` — imported user message, copied JSONL bytes, unchanged source file, and successful fallback retry.
- `import_fatal_errors_and_rejected_retry` — normal exit 1 for ordinary errors, raw object/string rejection and in-memory empty-directory failure; retry rejection with exit 0. The process fixture is `tests/support/interactive_startup.rs`.

## Known gaps (current cycle)

- The cancellation cases assert status and messages, but not the current session identity. The in-memory failure case does not assert that runtime callbacks were never invoked, and the loader stop is not independently observed.
- Full fatal frame byte comparison with the retired implementation is obsolete (5885d8c56); native tests assert fatal message content and exit code. Whole interactive-mode acceptance remains separate.

## Out of scope

Other export/share command algorithms and any source bug fix or new recovery behavior are excluded.
