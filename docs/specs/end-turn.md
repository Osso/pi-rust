# End turn tool

Match `packages/coding-agent/src/core/tools/end-turn.ts` at pin `4d836f6c5`.

- Exact required-string reason schema, metadata, three prompt guidelines and sequential mode.
- Reject reasons whose JavaScript whitespace trim is empty. Otherwise preserve the original reason, including surrounding whitespace, NUL and arbitrary UTF-16 units.
- Return one text block `Turn ended: {reason}`, original reason in details and `terminate: true`; no isError field.
- In the default `main` scope, inspect messages after the latest user-role prompt. Reject `end_turn` if that prompt exists but no nonblank public assistant text exists. Public text includes ordinary text and signed public narration, but not private thinking. Use this exact rejection message: `Cannot end the main turn without a visible reply to the latest user prompt. Private thinking is never shown; write the reply as assistant text, then call end_turn again.`
- Skip the main-scope check when no user-role prompt or execution context exists. A `child` scope skips the main-scope check. The ordinary child wrapper requires a current-task public report or successful linked `contact_parent` delivery. The [foreman wrapper](foreman.md#work-and-report) accepts an active direct child or a new successful `contact_parent` report, not public text alone. Ending the foreman's turn does not close its assignment.
- After the applicable scope and wrapper checks pass, the abort signal, updates and tool-call ID do not change the result. No custom renderers.
- `end_turn` needs no tool approval, so a deny-all approval policy (`never-ask-deny`) and the human reviewer never block or prompt for it (bug fix 2026-12-08: never-ask-deny runs could not end a turn; `standalone_worker_main_process::approval_preset_flag_overrides_saved_settings_for_one_run`).
- Invalid JavaScript runtime field types remain outside the typed input contract; explicit blank validation is in scope.

[Traceability](../porting/traceability/end-turn.md).
