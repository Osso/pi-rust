# Orchestrator rpc-process

Port of frozen `packages/orchestrator/src/rpc-process.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] On child exit, stop accepting sends and let disposal complete. Do not reject unanswered requests or notify exit listeners until stdout and stderr have drained, including pipes held by descendants. Process errors finish once without waiting for a second close notification.
- [x] Decode worker stdout as UTF-8 records separated by LF or clean EOF. Trim each record with ECMAScript `String.trim`. Dispatch a valid final response before rejecting missing responses; ignore blank records and malformed JSON. Include the drained stderr text in the close error.
- [x] RpcProcessInstance/createRpcProcessInstance: native spawn method; sibling pi --mode rpc and cwd proved by copied embedding test with sandbox fake sibling.
- [x] send; handleLine; handleUiResponse; pending requests: concurrent IDs, events/UI routing, duplicate ID orphan lifetime, exit/disposal errors, EOF-tail and Node UTF-8 decoding: rpc_process.
- [x] setUiRequestHandler/onEvent/onExit and unsubscribes: frozen Set identity, repeated callback deduplication and unsubscribe counts: rpc_process; raw supervisor stream tests.

- [x] Ignore malformed JSON and parsed non-object/array child frames; dispatch a later valid response from the same process.
- [x] Report spawn failures, closed stdin EPIPE, SIGKILL/code errors, dispose pending requests and clean up after fatal errors.

## How it works
- [Module traceability](../porting/traceability/orchestrator-rpc-process.md)

## Implementation inventory
- `crates/pi-orchestrator/src/rpc_process.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/rpc_process.rs`
- `crates/pi-orchestrator/tests/supervisor.rs`
- `crates/pi-orchestrator/tests/rpc_process.rs::child_ignores_invalid_frames_before_a_correlated_response`: malformed JSON and non-object frames do not emit events and later correlated replies arrive.
- `crates/pi-orchestrator/tests/rpc_process.rs::child_spawn_and_closed_stdin_report_exact_errors`: spawn ENOENT, closed stdin EPIPE, fatal error notification and disposal.
- `crates/pi-orchestrator/tests/rpc_process.rs::child_disposal_rejects_a_pending_request_after_child_receipt`: reject pending request on disposal and refuse subsequent calls.
- `crates/pi-orchestrator/tests/rpc_process.rs::child_response_correlation_events_exit_and_disposal`: exact exit code 7 diagnostic.
- `crates/pi-orchestrator/tests/rpc_process.rs::child_signal_error_uses_node_signal_name`: exact SIGKILL diagnostic.

## Known gaps (current cycle)

No current-cycle gap remains for the tested behavior.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.

Event and exit subscriptions follow live Set iteration: callbacks removed before their turn are skipped, and newly appended callbacks are visited during the current emission. Callback code runs without the transport state lock.

Pending-request bulk rejection follows registration order. Replacing a duplicate ID keeps its existing Map position and leaves the overwritten promise pending, matching frozen.
