# Runtime coordination format

Match frozen `core/runtime-coordination-format.ts` at `4f9e6f8a4`. [Traceability](../porting/traceability/runtime-coordination-format.md) maps all exported/private branches.

## What it must do

- [x] Format mailbox prompts with exact sender/host lines, body whitespace, fallback text and file-reference order/labels.
- [x] Format shared-channel prompts with trimmed bodies, exact sender/host lines, message separators and action-only handling guidance, including an empty message list.

- [x] Preserve the existing mailbox UTF-16 carriers and explicit errors for invalid reference lists/null references.

## How it works

- [Branch map and parity exclusions](../porting/traceability/runtime-coordination-format.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/runtime_coordination_format.rs`: mailbox and channel prompt formatting.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs::runtime_mailbox_delivery_prompts_the_session_and_removes_the_accepted_row`: sender session and body in delivered mailbox prompts.
- `crates/pi-coding-agent/tests/agent_session.rs::shared_channel_delivery_formats_and_queues_messages_after_the_initial_cursor`: sender session and body in delivered channel prompts.
- `crates/pi-coding-agent/tests/session_coordination_tools.rs::mailbox_format_preserves_utf16_units_and_rejects_invalid_refs`: literal prompt preserving host/session/agent/body/file UTF-16 units, exact malformed-reference errors.

## Known gaps (current cycle)

No current-cycle gap remains for the tested behavior.

## Out of scope

Approved adversarial/runtime and beyond-existing-carrier exclusions; see the branch map.
