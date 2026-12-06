# RPC client

The client follows frozen `packages/coding-agent/src/modes/rpc/rpc-client.ts` and the declared protocol in `rpc-types.ts` at the [common source pin](../porting/source-lock.json). Branch proofs are mapped in [traceability](../porting/traceability/rpc-client.md).

## What it must do

- [x] Spawn the configured executable (default `node`) with the frozen CLI argument order, environment, startup checks, including rejection with the signal-specific process-exit error when a child is signal-killed before startup completes (even if its code is null), stop escalation and pending-request errors. A failed asynchronous spawn retains a process identity until stop; another start must reject, and stop then permits a fresh attempt. Concurrent stops share one termination attempt/result. Cancelling an already-polled waiter does not cancel the owned stop operation; caller-cancelled public SDK results follow the approved native cancellation boundary. ESRCH is a non-emitted false kill result; other child errors consume the frozen once-error observer, and a repeated unhandled error reaches the shared native uncaught authority. Captured stderr remains available when a closed/unrecognized host descriptor discards its mirror; FILE/stream write errors and default fatal exit statuses match Node.
- [x] Preserve parsed external JSON envelopes, property presence, raw UTF-16 and unknown properties through correlation and event delivery. Queue request lines in FIFO order without awaiting OS stdin backpressure; asynchronous stdin errors use Node text and reject every pending request. Hold every option string as JsString until Node's OS UTF-8 conversion; validate raw file/argv/cwd/env strings and preserve synchronous native constructor/code fields without retaining a child.
- [x] Preserve complete UTF-16 error messages and native own fields through `RpcClientError::message/value`; `Display` performs only Node's actual OS UTF-8 encoding.
- [x] Apply frozen success truthiness and Error construction before decoding a declared getter result; distinguish missing data from explicit null.
- [x] Wait for `agent_settled` after retries and queued work; subscribe before prompting and remove the terminal subscription during notification. Dispatch a snapshot of listeners so self-unsubscription does not skip later listeners.
- [x] Keep `promptAndWait` collection timeouts observed while the prompt acknowledgment is pending, and cancel the collector when the prompt rejects.
- [x] Ignore client input frames that are not objects with a string `type`; return matching string-ID responses raw and send other valid frames to listeners.
- [x] `detach_running_tool` sends the new command and returns the `detached` boolean.
- [x] Propagate unsuccessful RPC responses from void command helpers. Send extension UI responses without an RPC acknowledgment and wait for the stdin write callback.
- [x] Accept binary64 millisecond timeouts and normalize them through the shared Node timer authority. Callback failures use `Result<(), CallbackError>`; frozen's encompassing line-dispatch catch swallows them literally, without uncaught routing.
- [x] Expose only the frozen declared commands and return types; retain unknown properties and order in declared model reference/info records.
- [x] Deliver every RPC event as a raw event record, including `agent_updated` and optional-message `working_status` events.

## How it works

- [Client and protocol traceability](../porting/traceability/rpc-client.md)
- [Protocol types traceability](../porting/traceability/rpc-types.md)

## Implementation inventory

- `crates/pi-coding-agent/src/modes/rpc/rpc_client.rs`: correlation, events and typed getters; `rpc_client/process.rs`: private child spawn, stdin/stderr pumps and exit; `rpc_client/error.rs`: error type.
- `crates/pi-coding-agent/src/modes/rpc/rpc_types.rs`: native declared wire records; the old-only available-thinking-level query is excluded.
- `crates/pi-coding-agent/src/modes/rpc/rpc_client_models.rs`: declared ModelReference/ModelInfo fields plus raw ordered extras.
- `crates/pi-ai/src/types/model_properties.rs`: shared raw-property/order authority; decode/serialize visibility only is approved for client records.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_rpc_client.rs::rpc_client_honors_the_runtime_executable_and_argument_order`: the private runtime receives the configured executable arguments and environment.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::every_typed_getter_decodes_native_server_responses_without_loss`: typed getters decode native server responses without loss.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::rpc_client_decodes_detachment_from_native_server`: the client decodes the detach response.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::rpc_client_export_path_retains_unpaired_units`: export response paths preserve unpaired UTF-16 units.
- `crates/pi-coding-agent/tests/rpc_client.rs`: native process/lifecycle and command behavior.
- `crates/pi-coding-agent/src/modes/rpc/rpc_client.rs::tests::signal_only_startup_rejects_and_caches_send_error`: a private child exits by TERM, USR2 or KILL (including delayed startup); the startup error and later request error preserve the exact signal name and null exit code.
- `crates/pi-coding-agent/tests/rpc_types.rs`: declared DTO wire contracts.

## Known gaps (current cycle)

- Approved typed return boundary: external values that cannot inhabit a declared getter type reject explicitly, including foreign-server extras no frozen server emits. Successful decoding preserves the parsed value on reserialization. Native-server getter responses are covered by the process test above; foreign-server rejected fields are listed in traceability.
- Other accepted native runtime/language boundaries are listed once in [client traceability](../porting/traceability/rpc-client.md#discrepancies-and-approved-runtimelanguage-boundaries).

## Out of scope

- Live providers, host state, and unapproved semantic deviations.
- Accepted [shared child envp ordering gap](../porting/traceability/child-process.md#open-shared-spawn-item): native kernel environment ordering differs, without a new backend or test exclusion.
- Injected EINVAL/ENOSYS for fixed TERM/KILL returns the native Result error without preserving Node's orphan timer; the codes are unreachable on supported platforms absent fault injection (main ruling2026-10-24).
