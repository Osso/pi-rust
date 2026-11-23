# Traceability: `packages/agent-core/src/steering-interruption.ts`

Reference: `258073c32`. Rust: `crates/pi-agent-core/src/agent/steering_interruption.rs`.

| Frozen export / branch | Rust item | Behavioral proof |
|---|---|---|
| `STEERING_INTERRUPTION_NOTE` | `STEERING_INTERRUPTION_NOTE`, re-exported from `pi-agent-core` | Thinking/text interruption tests assert the exact note in the next request context |
| `updateBlockOpen` | `update_block_open` | Agent event reduction updates block state on text/thinking start/end; covered by `agent::steering_waits_for_a_thinking_block_and_replays_its_completed_content` and `agent::steering_waits_for_a_text_block_and_replays_its_completed_content` |
| `hasToolCall` | `has_tool_call` | `agent::steering_aborts_before_a_block_and_during_a_tool_call` |
| `endsInterruptibleBlock` | `ends_interruptible_block` | Thinking/text tests verify the request stays active until block end and the completed content is retained |

The typed Rust API excludes malformed JavaScript runtime inputs per the established typed-input rule. No new dependency or public helper export was added beyond the source module's interruption-note constant.
