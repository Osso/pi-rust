# Prompt image presence

Agent-session prompt images follow frozen `agent-session.ts`: omission and an explicit empty image array have distinct extension-visible values. See the [module trace](../porting/traceability/agent-session.md).

## What it must do

- [x] Preserve omitted, empty and populated images in input-extension events.
- [x] Preserve absence, explicit empty images and an input transform to empty images through `before_agent_start`; preserve populated image content in user messages.
- [x] Omit images in the input hook for text-only steering and follow-up messages delivered from the interactive compaction queue.
- [x] Preserve optional images at initial print/interactive prompt callers.
- [x] Preserve optional images through real RPC stdin/stdout `prompt`, `steer`, and `follow_up` commands and registered input extensions.
- [x] When a user message with images starts and the current model accepts only text, the TUI shows `Warning: <model> does not support images; it saw a placeholder instead` and print mode writes the same line to stderr before the initial prompt; stdout and the provider request do not change (Supervisor-approved 2026-12-08, QA r83). Tests: `ui_tests::startup_notices_and_activity::image_prompt_for_a_text_only_model_shows_a_warning`, `print_mode_wire::print_text_warns_on_stderr_when_the_model_cannot_see_initial_images`.

## How it works

- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: optional prompt images and extension-event propagation.
- `crates/pi-coding-agent/src/modes/{rpc/rpc_mode.rs,rpc/rpc_mode/input.rs,print_mode.rs}`: RPC and print boundaries.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` and `crates/pi-coding-agent/src/main_runner.rs`: initial-image propagation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_prompt_images.rs`
- `crates/pi-coding-agent/tests/support/interactive_audit_native.rs`: compaction-queue delivery to the input hook.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::print_json_sends_initial_images_with_the_initial_message`: the JSON stream includes the user message with the initial image.
- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_input_images_preserve_absent_empty_and_populated_extension_input`: the input extension receives absent, empty and populated images for all three RPC commands.
- `crates/pi-coding-agent/tests/support/interactive_startup.rs::startup_cli_prompts_open_separate_turns`: interactive startup sends the initial image with the first prompt and none with the later CLI prompt.

## Known gaps (current cycle)

None for the requirements above.


## Out of scope

Image decoding, provider validation and wrong-typed JavaScript inputs are not changed.
