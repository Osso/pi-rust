# End turn tool

Match `packages/coding-agent/src/core/tools/end-turn.ts` at pin `4d836f6c5`.

- Exact required-string reason schema, metadata, three prompt guidelines and sequential mode.
- Reject reasons whose JavaScript whitespace trim is empty. Otherwise preserve the original reason, including surrounding whitespace, NUL and arbitrary UTF-16 units.
- Return one text block `Turn ended: {reason}`, original reason in details and `terminate: true`; no isError field.
- In the default `main` scope, inspect messages after the latest user-role prompt. Reject `end_turn` if that prompt exists but no nonblank public assistant text exists. Public text includes ordinary text and signed public narration, but not private thinking. Use this exact rejection message: `Cannot end the main turn without a visible reply to the latest user prompt. Private thinking is never shown. When responding to the user, write the reply as assistant text before calling end_turn.`
- Skip the main-scope check when no user-role prompt or execution context exists. A `child` scope skips the main-scope check; the child wrapper instead requires a current-task public report or successful linked `contact_parent` delivery.
- Abort signal, updates, tool-call ID and execution context do not change the result apart from the main-scope session-history check. No custom renderers.
- Invalid JavaScript runtime field types remain outside the typed input contract; explicit blank validation is in scope.

[Traceability](../porting/traceability/end-turn.md).
