# AgentSession interrupt

The frozen `interruptSession` module aborts the current run and submits the queued user input with the explicit interrupt message. Rust implements this behavior in `AgentSession::interrupt`; RPC mode calls that method. See [traceability](../porting/traceability/agent-session-interrupt.md).

## What it must do

- [ ] Capture steering and follow-up messages before abort; preserve queued user text and image order, and exclude converted assistant or tool-result messages.
- [ ] Join nonblank queued text followed by the explicit message with `\n\n`, then trim the result.
- [ ] Submit image-only queued input even when text is empty. If no text or images remain, abort without a replacement prompt.
- [ ] Reserve external input before abort, pass the original input source and steering behavior to the replacement prompt, and release the reservation on accepted preflight and on every exit.

## How it works

- [Traceability](../porting/traceability/agent-session-interrupt.md)
- [RPC mode](rpc-mode.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: queue conversion, abort, replacement prompt and reservation handling.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/input.rs`: RPC interrupt dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_interrupt.rs`: direct session queue, image-only, empty-input and failed-preflight cases.
- `crates/pi-coding-agent/tests/differential_rpc_mode.rs`: frozen-source RPC process path.

## Known gaps (current cycle)

- [ ] Run the focused direct-session and frozen-source RPC tests after the current implementation change.

## Out of scope

- Interactive editor-draft collection uses a separate path.
- Other RPC commands and their behavior.
