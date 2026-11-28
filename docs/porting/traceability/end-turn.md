# End turn — re-pin map

`packages/coding-agent/src/core/tools/end-turn.ts` at pin `4d836f6c5`; native `core/tools/end_turn.rs` (`EndTurnTool: ContextTool<Option<ExtensionContext>>`). [Contract](../../specs/end-turn.md).

| Frozen symbol/branch | Native | Proof |
|---|---|---|
| endTurnSchema; EndTurnToolInput/Details | Required native JsString reason; exact schema/result record | Complete enumerable descriptor differential plus existing schema test |
| Factory name/label/description/snippet/three guidelines/sequential mode | Exact constants and ToolDefinition | `differential_change_cwd_renderers::end_turn_complete_definition_matches_frozen`; retained Q5 metadata RED/GREEN |
| execute params.reason.trim empty rejection | Native JavaScript UTF16 whitespace trim | Eight source/native execution histories cover empty/ASCII blank/Unicode blanks, original surrounding whitespace, zero-width-space(nonblank), NUL and lone units; existing blank test |
| execute successful content/details/terminate; no isError | terminating_text_result with original reason | Same full-result execution differential; three retained high/low/pair-surrogate histories and successful-result test |
| Main scope requires public text after the latest user prompt | `EndTurnTool::execute` uses `find_messages_after_latest_user_prompt` and `has_public_assistant_text`; it returns the exact frozen error for private-thinking-only turns | `suite_tools::end_turn_tool::rejects_thinking_only_end_turn_after_the_latest_user_prompt` proves an older visible answer does not satisfy a newer prompt and asserts the exact pinned error text; the target passes 1/1 |
| Signed narration is public; no-prompt history skips the check; textless continuations retain earlier public text | Shared assistant-narration extraction and main-scope helper | `suite_tools::end_turn_tool::{accepts_signed_public_narration_after_the_latest_user_prompt,accepts_end_turn_without_a_user_prompt_in_the_branch,accepts_textless_continuation_after_a_visible_reply}` |
| Child scope skips the main-only gate | `create_end_turn_tool_definition_for_scope(EndTurnScope::Child)` | `agents_core_session_factories::child_end_turn_accepts_successful_parent_delivery_without_assistant_text` |
| Tool-call ID/signal/update/execution arguments do not affect the result | Existing function ignores them | Frozen extra-argument call with pre-aborted signal/update recorder vs native None context/pre-aborted signal/failing callback; successful exact result and zero updates |
| No renderCall/renderResult | ToolDefinition has no custom renderers | Entire frozen factory inventory and native factory audit; not a gap or a missing port |

The re-pin main-scope gate and child-scope exemption are covered by current-pin behavioral tests. Rust's rejection message matches pinned end-turn.ts:38 (`Thinking is never shown; write the reply as assistant text, then call end_turn again.`); the later upstream `Private thinking` rejection wording (ba42ed877) is post-pin. **VERIFIED (Rust, 2026-11-27):** `suite_tools end_turn_tool::` passes 10/10, including the exact rejection-message test and prompt-guideline assertion. The existing raw-unit implementation and reason handling remain unchanged.

## Earlier current-pin corrections retained

Q5 metadata RED `bash-metadata-incrate-green.log` (historical misleading name) found two guidelines versus frozen three; the third assistant-text-before-end_turn guideline is present. `tool-metadata-final-green.log` GREEN at8bb3bf7d. Existing current-pin reason RED `end-turn-reason-incrate-red.log` at23ef1259 showed String deserialization rejecting a frozen lone unit; JsString correction28f3c00d was GREEN4 in `end-turn-reason-incrate-green.log`. Successor tests preserve complete result assertions rather than changing those expectations.

## Re-pin proof (2026-11-26)

VERIFIED: `suite_tools end_turn_tool::` passes 9/9; `agents_core_session_factories child_end_turn_` passes 2/2; the frozen child-response matrix, end-turn session differential, and full-definition differential each pass 1/1. Logs: `/tmp/pi-rust-repin3/cli-ext/end-turn-target-final2.log`, `/tmp/pi-rust-repin3/cli-ext/end-turn-child-target-final2.log`, `/tmp/pi-rust-repin3/cli-ext/end-turn-child-matrix-final.log`, `/tmp/pi-rust-repin3/cli-ext/end-turn-session-differential-final2.log`, and `/tmp/pi-rust-repin3/cli-ext/end-turn-definition-differential-final2.log`.

VERIFIED: strict all-targets Clippy passes for `pi-coding-agent-tools`, `pi-coding-agent-extensions`, and `pi-coding-agent`. Logs: `/tmp/pi-rust-repin3/cli-ext/end-turn-clippy-tools-final.log`, `/tmp/pi-rust-repin3/cli-ext/end-turn-clippy-extensions-final.log`, and `/tmp/pi-rust-repin3/cli-ext/end-turn-clippy-agent-final2.log`.

## Baseline exclusions

Wrong-typed JavaScript runtime fields remain outside the typed input contract. The port does not emulate custom getters, proxies, or V8 stack text. Blank validation and raw UTF-16 reasons remain covered above.
