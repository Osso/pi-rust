# AgentSession interrupt

An interrupt aborts the current run and submits the queued user input with the explicit interrupt message. Rust implements this behavior in `AgentSession::interrupt`; RPC mode calls that method. See [traceability](../porting/traceability/agent-session-interrupt.md).

## What it must do

- [x] Submit the interrupt through the RPC process path.
- [x] For a blocked turn, compare the Supervisor interrupt time to the last user message timestamp (zero if absent). Do not copy message content to check freshness. See [blocked-turn mailbox](../porting/traceability/blocked-turn-mailbox.md).
- [x] Capture steering and follow-up messages before abort; preserve queued user text and image order, and exclude converted assistant or tool-result messages.
- [x] Join nonblank queued text followed by the explicit message with `\n\n`, then trim the result.
- [x] Submit image-only queued input even when text is empty. If no text or images remain, abort without a replacement prompt.
- [x] Reserve external input before abort, pass the original input source and steering behavior to the replacement prompt, and release the reservation on accepted preflight and on every exit.

## How it works

- [Traceability](../porting/traceability/agent-session-interrupt.md)
- [RPC mode](rpc-mode.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: queue conversion, abort, replacement prompt and reservation handling.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/input.rs`: RPC interrupt dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_interrupt_preserves_queued_images`: RPC interrupt response and queued image delivery.
- `crates/pi-coding-agent/tests/agent_session_interrupt.rs`: direct session queue, image-only, empty-input and failed-preflight cases.


## Out of scope

- Interactive editor-draft collection uses a separate path.
- Other RPC commands and their behavior.
