# Supervisor response tool

This contract covers the structured `supervisor_response` tool from the pinned `response-tool.ts`. See [response-tool traceability](../porting/traceability/supervisor-response-tool.md).

## What it must do

### Schema and execution
- [x] Expose the supported response kinds and optional reason, instructions, advisory answer, and question-answer map. Do not offer a `set` decision or an `objective` field.
- [ ] During goal review, the gate must reject invalid `supervisor_response` arguments and request correction in the same turn. It must not accept the invalid response as a decision or use a fallback. A valid decision remains final.
- [x] Return the untrimmed advisory answer only when it is nonblank; otherwise return the standard acknowledgement. Preserve the input as tool details and terminate the request turn.
- [x] Tell the model to call the tool once as its final action for request messages, and to answer user chat in plain text.

### Rendering
- [x] Show the decision kind and configured text fields in the tool call.
- [x] For question answers, show answer values only. Do not show question text or evidence reasons in the call display.
- [x] Render no second result line after the decision call.

## How it works
- [Supervisor request routing](../wiki/systems/supervisor.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/response_tool.rs` — shared schema, execution, and rendering.
- `crates/pi-coding-agent/src/supervisor/response_tool.rs` — compatibility re-export.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/supervisor_response.rs`

## Known gaps (current cycle)
None.

## Out of scope
- Request queue service and session tool allow-list; see the Supervisor-session spec.
