# Traceability: `agent-session-interrupt.ts`

Frozen source: `packages/coding-agent/src/core/agent-session-interrupt.ts` at locked pin `258073c32` (36 lines). Contract: [AgentSession interrupt](../../specs/agent-session-interrupt.md).

| Frozen export / branch | Rust mapping | Behavioral proof |
|---|---|---|
| `interruptSession` clears all queues before abort, converts queued content to LLM messages, and retains only user messages. | `AgentSession::interrupt` calls `Agent::clear_all_queues`; `collect_interrupted_user_input` converts queued messages and excludes assistant/tool-result messages. | `agent_session_interrupt::interrupt_combines_queued_text_images_and_explicit_text_in_order` queues an assistant message and verifies it is absent from the replacement request; current test run pending. |
| Text extraction filters blank parts, preserves steering-before-follow-up order, appends the explicit message, joins with `\n\n`, and trims only the joined ends. | `collect_interrupted_user_input` builds the replacement text. | The combined queue test checks exact order, whitespace-only filtering, and outer trimming; current test run pending. |
| Image blocks keep their order and are submitted when the text is empty. | `collect_interrupted_user_input` returns images separately; `AgentSession::interrupt` passes them to `PromptOptions`. | `agent_session_interrupt::interrupt_preserves_an_image_only_follow_up_when_text_is_empty`; `differential_rpc_mode::rpc_interrupt_preserves_queued_images_like_frozen`; current test runs pending. |
| Empty text and image content abort without a replacement prompt. | `AgentSession::interrupt` returns through `abort` when both are empty. | `agent_session_interrupt::interrupt_without_user_input_aborts_without_replacement_prompt`; current test run pending. |
| Reserve external input, abort, submit with the original source and steering behavior, then release on accepted preflight and in `finally`. | `AgentSession::interrupt` reserves before abort, supplies the callback/source/steering mode, and releases after the prompt result. | Normal and failed-preflight reservation checks in `agent_session_interrupt.rs`; current test run pending. |
| RPC interrupt delegates queue capture to the session method. | `rpc_mode::input::dispatch_prompting` calls `AgentSession::interrupt` with an empty message and does not pre-clear the agent queue. | The actual-source process regression checks image-only follow-up content; current test run pending. |

VERIFIED: With the prior Rust RPC pre-clear, the actual-source process regression records only the initial provider request on the Rust side, while the frozen source starts a replacement request. The regression fails at the expected native-request count (`/tmp/claude/rpc-interrupt-red.out`).

Current focused proof is pending. The RPC aborted-event comparison uses normalized parsed values because the approved native AssistantMessage ordering is fixed rather than source-construction-specific. The replacement user content, image blocks, `inputSource`, and parsed provider contexts are compared exactly.

VERIFIED: The parsed Node and Rust provider contexts in `/tmp/claude/cargo-rpc-interrupt.out` match for both requests. The replacement context in both contains the initial user, the aborted assistant, and the queued image-only user message. The earlier raw-log comparison was invalid because the harness adds different `runtime` values (`node` and `rust`); the test now compares parsed `context` values.
