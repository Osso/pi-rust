# External editor

Match the inline frozen `interactive-mode.ts:5447–5507` at the [common pin](../porting/source-lock.json). There is no separate frozen `external-editor.ts` module.

## Contract

- Read the editor command: the `externalEditor` setting, else `$VISUAL`, else `$EDITOR`; there is no built-in default editor. An empty command warns `No editor configured. Set externalEditor in settings.json or $VISUAL/$EDITOR.` and returns without starting anything (QA r142 F2; `interactive_crash::no_external_editor::external_editor_without_any_configured_editor_warns_and_keeps_the_draft`). The extension editor keeps its own platform default ([extension-editor.md](extension-editor.md)). Read expanded editor text when available, otherwise ordinary text.
- Join `os.tmpdir()` with exactly `pi-editor-${Date.now()}.pi.md`; no private directory or `prompt.md` lifecycle. Create the draft with mode 0600, so other local users cannot read it in the shared temporary directory (user decision 2026-12-11, QA r142; checked in `interactive_crash::external_editor_draft::*`).
- Inside the protected flow, write UTF-8 content before stopping the TUI. Emit the literal launch/resume banner, split the command on spaces preserving empty arguments, and asynchronously spawn with inherited stdio.
- An editor that cannot start (for example not found or not executable) leaves editor content unchanged and reports one error, `External editor failed: could not start <command>: <reason>` (Supervisor answer to an ask_questions request, 2026-12-07). An editor that starts and then exits nonzero or by signal leaves editor content unchanged and adds no failure diagnostic. On status0, read UTF-8 and remove exactly one trailing newline before replacing content.
- Finally, attempt unlink while ignoring cleanup errors, restart the TUI, then request forced rendering. Preserve original operation errors unless restart itself throws.
- Requests run one at a time: a second request (for example a doubled Ctrl+G) waits until the open editor exits and the TUI resumes, then edits the current draft. Two editors never share the terminal, so one cannot overwrite text typed after the other returned (`ui_tests::model_completion_and_resources::repeated_external_editor_requests_run_one_after_another`, QA round 106).
- Preserve human UTF-16 until Node's filesystem/argv/stdio encoding boundaries; keep original native error fields.

Windows shell execution remains the project-wide recorded gap, not POSIX proof.

## Proof

`crates/pi-coding-agent/tests/interactive_crash.rs::external_editor_read_failure_is_reported_and_tui_continues`
uses a real fake-editor process and checks TUI restart after a read failure.
`crates/pi-coding-agent/tests/interactive_crash.rs::external_editor_that_cannot_start_reports_an_error_and_keeps_the_draft`
and `::external_editor_nonzero_exit_keeps_the_draft_without_a_diagnostic` check the failed-start
error and the silent nonzero exit, both keeping the typed draft.
`crates/pi-coding-agent/tests/interactive_crash/external_editor_draft.rs` checks that SIGTERM, a terminal hangup (exit 129) and a SIGHUP restart while the editor is open remove the draft file (QA r142 F1). The full editor
lifecycle, exact temporary path and filename, and asynchronous process heartbeat have no native
test yet.

[Traceability](../porting/traceability/interactive-external-editor.md).
