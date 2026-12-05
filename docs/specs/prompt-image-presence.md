# Prompt image presence

Agent-session prompt images follow frozen `agent-session.ts`: omission and an explicit empty image array have distinct extension-visible values. See the [module trace](../porting/traceability/agent-session.md).

## What it must do

- [x] Preserve omitted, empty and populated images in input-extension events.
- [x] Preserve absence, explicit empty images and an input transform to empty images through `before_agent_start`; preserve populated image content in user messages.
- [x] Preserve optional images through real RPC stdin/stdout `prompt`, `steer`, and `follow_up` commands and registered input extensions.
- [x] Omit images in the input hook for text-only steering and follow-up messages delivered from the interactive compaction queue.
- [x] Preserve optional images at initial print/interactive prompt callers.

## How it works

- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: optional prompt images and extension-event propagation.
- `crates/pi-coding-agent/src/modes/{rpc/rpc_mode.rs,rpc/rpc_mode/input.rs,print_mode.rs}`: RPC and print boundaries.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` and `crates/pi-coding-agent/src/main.rs`: initial-image propagation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_prompt_images.rs`
- `oracle/agent-session-input-images.ts`: actual frozen extension handlers.
- `crates/pi-coding-agent/tests/differential_rpc_mode.rs`: real RPC image-presence differential.
- `crates/pi-coding-agent/tests/support/interactive_audit_native.rs`: compaction-queue delivery to the input hook.
- `crates/pi-coding-agent/tests/differential_print_mode.rs::print_json_sends_initial_images_with_the_initial_message`: frozen and native print-json emit the same user message with the initial image.
- `crates/pi-coding-agent/tests/support/interactive_startup.rs::startup_cli_prompts_open_separate_turns`: interactive startup sends the initial image with the first prompt and none with the later CLI prompt.

## Known gaps (current cycle)

None.

## Out of scope

Image decoding, provider validation and wrong-typed JavaScript inputs are not changed.
