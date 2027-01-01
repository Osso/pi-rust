# Supervisor response tool

The structured `supervisor_response` tool returns a Supervisor decision or answer and ends the request turn.

## What it must do

### Schema and execution
- [x] Expose the supported response kinds and optional reason, advisory answer, and question-answer map. Do not offer a `set` or `pause` decision, or an `objective` or `instructions` field.
- [ ] Accept optional `predictions` metadata for a question escalation. Give one integer per question in request order: `1`–`4` for an offered option position, `0` for custom text, or `-1` to abstain. Omitted metadata or an array of the wrong length supplies no predictions. Ignore invalid slots and slots for questions without options or with multiple selection. The metadata does not change the decision or appear in the reply to the asking session.
- [ ] During goal review, the gate must reject invalid `supervisor_response` arguments and request correction in the same turn. It must not accept the invalid response as a decision or use a fallback. A valid decision remains final.
- [x] In a hosted question request, the [session tool gate](supervisor-session.md#what-it-must-do) must block invalid responses, including answer maps with missing or unrequested keys. Each distinct key must match the exact text of a question in the current request. Use the existing response schema and tool grants.
- [x] Return the untrimmed advisory answer only when it is nonblank; otherwise return the standard acknowledgement. Preserve the input as tool details and terminate the request turn.
- [x] Tell the model to call the tool once as its final action for request messages, and to answer user chat in plain text.
- [x] A completed `supervisor_response` does not start another model request on server restore. See the [server restore rules](server.md#protocol-and-sessions) for batches that have missing or failed results or contain other tools.

### Rendering
- [x] Show the decision kind and configured text fields in the tool call.
- [x] For question answers, show answer values only. Do not show question text or evidence reasons in the call display.
- [x] Render no second result line after the decision call.

## How it works
- [Response-tool traceability](../porting/traceability/supervisor-response-tool.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/response_tool.rs` — shared schema, execution, and rendering.
- `crates/pi-coding-agent/src/supervisor/response_tool.rs` — compatibility re-export.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/supervisor_response.rs`
- `crates/pi-coding-agent/tests/session_continuation.rs::a_completed_supervisor_response_batch_does_not_continue`
- `crates/pi-coding-agent/tests/server_daemon/owned_restore.rs::daemon_restart_sends_no_request_after_a_completed_supervisor_response`

## Known gaps (current cycle)
None.

## Out of scope
- Request queue service and session tool allow-list; see the Supervisor-session spec.
