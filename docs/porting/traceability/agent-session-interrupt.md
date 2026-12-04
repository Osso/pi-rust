# Traceability: `agent-session-interrupt.ts`

Related session cleanup: [conditional assistant tail removal](agent-session.md#conditional-assistant-tail-removal) retains surviving message identities and does not search behind newer messages. The interruption predicates and queue ordering remain unchanged.

Frozen source: `packages/coding-agent/src/core/agent-session-interrupt.ts` at locked pin `258073c32` (36 lines). Contract: [AgentSession interrupt](../../specs/agent-session-interrupt.md).

| Frozen export / branch | Rust mapping | Behavioral proof |
|---|---|---|
| `interruptSession` clears all queues before abort, converts queued content to LLM messages, and retains only user messages. | `AgentSession::interrupt` calls `Agent::clear_all_queues`; `collect_interrupted_user_input` converts queued messages and excludes assistant/tool-result messages. | `agent_session_interrupt::interrupt_combines_queued_text_images_and_explicit_text_in_order` queues an assistant message and verifies it is absent from the replacement request; the `interrupt_` target passes 4/4. |
| Text extraction filters blank parts, preserves steering-before-follow-up order, appends the explicit message, joins with `\n\n`, and trims only the joined ends. | `collect_interrupted_user_input` builds the replacement text. | `interrupt_combines_queued_text_images_and_explicit_text_in_order` checks exact order, whitespace-only filtering, and outer trimming; the `interrupt_` target passes 4/4. |
| Image blocks keep their order and are submitted when the text is empty. | `collect_interrupted_user_input` returns images separately; `AgentSession::interrupt` passes them to `PromptOptions`. | The direct image-only test and `differential_rpc_mode::rpc_interrupt_preserves_queued_images_like_frozen` pass (4/4 direct; 1/1 frozen-source RPC). |
| Empty text and image content abort without a replacement prompt. | `AgentSession::interrupt` returns through `abort` when both are empty. | `interrupt_without_user_input_aborts_without_replacement_prompt` passes in the 4/4 direct target. |
| Reserve external input, abort, submit with the original source and steering behavior, then release on accepted preflight and in `finally`. | `AgentSession::interrupt` reserves before abort, supplies the callback/source/steering mode, and releases after the prompt result. | Normal and failed-preflight reservation checks pass in the 4/4 direct target. |
| RPC interrupt delegates queue capture to the session method. | `rpc_mode::input::dispatch_prompting` calls `AgentSession::interrupt` with an empty message and does not pre-clear the agent queue. | `differential_rpc_mode::rpc_interrupt_preserves_queued_images_like_frozen` passes 1/1, including normalized provider-message history and the `rpc` input source. |

VERIFIED: With the prior Rust RPC pre-clear, the actual-source process regression records only the initial provider request on the Rust side, while the frozen source starts a replacement request. The regression fails at the expected native-request count (`/tmp/claude/rpc-interrupt-red.out`).

Focused verification: `agent_session` interruption tests pass 4/4; the locked-source `suite_modes` RPC regression passes 1/1; scoped Clippy and `cargo fmt --all -- --check` pass. The RPC aborted-event comparison uses normalized parsed values because the approved native AssistantMessage ordering is fixed rather than source-construction-specific.

VERIFIED: Both Node and Rust provider message histories retain the aborted assistant and then contain the image-only replacement user message. The RPC regression compares normalized `context.messages`, exact replacement content, images, and `inputSource`; the outer harness runtime labels are not part of that comparison. No Agent-core change was needed.
