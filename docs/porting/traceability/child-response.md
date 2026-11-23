# Child response and report — frozen 4f9e6f8a4

Source: `extensions/agents-core/src/child-response.ts`; native: `agents_core/child_response.rs`. Re-pin support is in `child_report.rs` and `session_factories.rs`.

| Source behavior | Native path and proof |
| --- | --- |
| Exclude messages that existed before the child task by object identity | `read_current_child_assistant_text` retains Arc identity filtering; prior text does not satisfy the current response in the frozen matrix. |
| Preserve the latest current assistant provider error before report validation | Terminal `stopReason=error` returns its original non-empty error or the frozen fallback; the current-pin matrix compares both paths. |
| Require a current-task report: public text/signed narration or successful linked `contact_parent` delivery | `has_current_child_report` recognizes assistant narration and a matching non-error result with a nonblank message ID and `pending`, `claimed` or `accepted` status. Failed, blank, unlinked, reordered and malformed reports are rejected by the frozen matrix. |
| Select the report when a tool-free end_turn continuation adds more text | `read_current_child_assistant_text` keeps the earlier report when the next assistant reply follows a tool-free assistant reply. |
| Child end_turn guard checks only messages after the latest user prompt and preserves core validation | `create_child_end_turn_tool_definition` adds the frozen description/guideline and rejects a missing prompt or report; after a report it invokes the original core definition. |

## Re-pin delta: 258073c32

`child-report.ts` adds `hasCurrentChildReport` and a child-only `end_turn` wrapper. A report is nonblank public assistant narration, including signed narration, or a successful `contact_parent` call whose nonblank body matches a non-error tool result with a nonblank message ID and status `pending`, `claimed` or `accepted`. A parent result counts only after its qualifying call. The wrapper inspects the active child branch after its latest user prompt; inherited or previous-task reports do not count. `child-response.ts` checks terminal provider errors first, then requires a current report before summary extraction. It skips a tool-free continuation reply when an earlier report exists.

Proof:
- `agents_core_runtime::frozen_child_response_matrix_preserves_identity_errors_and_utf16` compares 22 current-pin source/native cases, including signed narration, provider errors, blank text, prior identity, continuation selection and successful/failed parent reports (1/1).
- `agents_core_session_factories::child_end_turn_requires_a_current_task_report_then_uses_the_core_tool` checks no prompt, stale report, current report, frozen description/guideline, and the core termination result (1/1).
- `agents_core_runtime::child_response_ignores_inherited_text_and_fails_terminal_model_error` supplies inherited text plus a current report, then verifies the current summary; its error cases preserve the original/default provider error (1/1).

`child-tools.ts` registers `end_turn`, `search_parent_session_history`, optional browser read, then conditional `end_design`. Rust now registers `end_turn`, optional browser read, and conditional `end_design`; the end-design definition is appended after the existing child tools. Parent-history tool support remains assigned to tools3 and awaits its merge, so the complete source tool set is still partial. See the [end-design trace](end-design-tool.md) and [factory trace](child-session.md) for its proof and the outstanding current-pin options differential.
