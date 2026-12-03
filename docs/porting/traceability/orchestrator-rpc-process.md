# Orchestrator rpc-process

Source: `packages/orchestrator/src/rpc-process.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/rpc_process.rs`.
Status: **done** (realistic-input user-observable parity). Prior-pin proof: [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| RpcProcessInstance/createRpcProcessInstance | native spawn method; sibling pi --mode rpc and cwd proved by copied embedding test with sandbox fake sibling |
| send; handleLine; handleUiResponse; pending requests | concurrent IDs, events/UI routing, duplicate ID orphan lifetime, exit/disposal errors, EOF-tail and Node UTF-8 decoding: rpc_process |
| setUiRequestHandler/onEvent/onExit and unsubscribes | frozen Set identity, repeated callback deduplication and unsubscribe counts: rpc_process; raw supervisor stream tests |
| spawn/stdin/exit/dispose | six real spawn failure messages, closed stdin EPIPE, SIGKILL/code errors, disposal pending rejection and fatal→serve cleanup: errors/rpc_process/supervisor |

Duplicate in-flight IDs intentionally keep the overwritten original resolver pending through disposal; orphan senders release only with instance lifetime.

## Re-pin audit — 258073c32

The pinned source now ignores malformed JSON and parsed non-object/array child frames. Native dispatch ignores these frames and continues reading.

**VERIFIED (Node v26.11.1 + Rust):** `rpc_process::malformed_child_frames_are_ignored_before_a_valid_response` compares a real child that writes malformed JSON, an array, null, a string, then a valid response; both source and native resolve the response. The full `rpc_process` target passes 11/11 and `supervisor` passes 8/8. The old fatal-on-malformed supervisor fixtures were removed because they no longer describe pinned behavior. Log: `/tmp/pi-rust-repin2/cli/logs/orchestrator-rpc-process-supervisor-current-pin-node-26.11.1.log`.

Proof is bounded to the listed representable runtime/serialization cases; no exhaustive platform or mutation-coverage percentage is claimed.

## EOF, close, and stderr snapshots — `440651182`, `8ab6a4817`

The pinned wrapper accumulates decoded text from `stderr.setEncoding("utf8")`. For a live snapshot, Rust uses the shared Node decoder's prefix rule: it waits for the width indicated by the lead byte, even if the partial sequence is already invalid. Once stderr reaches EOF, Rust decodes all collected stderr bytes.

| Phase | Behavioral proof |
|---|---|
| Child exits; descendant still owns the pipes | `verifier_regressions::inherited_pipes_deliver_final_reply_before_close` compares pinned TS and Rust. A new send fails with `RPC process is not running. Stderr: late diagnostic `: the live snapshot omits the pending bytes `ED A0`. Existing requests and exit listeners remain live. |
| Stdout ends before stderr | The same fixture splits valid `中` across writes in the final stdout reply and omits LF. Both wrappers resolve the reply before stderr closes. See the [line-reader trace](orchestrator-rpc-lines.md). |
| Both pipes close | The descendant writes a full `中` to stderr before it closes. The pending request and exit listener get the same error: `RPC process exited (code=7 signal=null). Stderr: late diagnostic ��中`. The two U+FFFD characters come from `ED A0`, not from `中`. A child-process error uses the immediate finish path instead. |
| Valid scalar split across stderr writes | The `stderr_utf8` case in `rpc_process::child_jsonl_eof_and_utf8_decoding_match_frozen_node_streams` splits a valid `中` across stderr writes and compares the final error with pinned TS. |
| Explicit disposal | `disposal_waits_for_exit_but_not_for_inherited_pipe_eof` holds the pipes past SIGTERM; `dispose` returns before the exit listener runs. |

RED for `440651182`: Rust rejected the final reply at exit. A second RED exposed a premature U+FFFD in the post-exit send error. The native wrapper separates exit from close; `8ab6a4817` extends the live snapshot rule to already-invalid partial sequences.

## Historical verifier correction (2026-10-21; exit timing superseded by `440651182`)

`child_exit_is_not_delayed_until_inherited_pipes_close` now notifies in 20ms vs frozen 19ms with a 900ms descendant holding both descriptors. `frame_whitespace.rs` proves 31 child-output padding cases vs Node trim+JSON.parse. Current actual-source fixtures prove inherited-pipe pending rejection/disposal and live event/exit callback mutation; no callback-snapshot gap remains for these APIs.

Prior unconditional done claim withdrawn. Seven regression mutants (exit EOF, queue abort, four trim sites, successful-body read) were killed by behavioral failures, not compiler failures.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).

Runtime-services whole-module audit: actual frozen listener mutation RED `/tmp/runtime-services-red-rpc-listeners.log` shows JS Set skips a listener removed by the prior callback and visits a listener added by that callback; old Rust snapshots instead called the removed callback and missed the addition. Native event/exit iteration now looks up the next live registration after each callback, outside the state lock. Both event and exit callback traces are compared with the pinned module. GREEN at 7fc5b494b (`/tmp/runtime-services-green-rpc-listeners.log`).

Pending rejection order RED `/tmp/runtime-services-red-rpc-pending-order.log`: eight real child-acknowledged requests are disposed together; frozen Map rejects in registration order while native HashMap wakes waiters in hash order. Pending requests now use insertion-ordered IndexMap, with order-preserving removal and replacement semantics. Test compares observable completion order against frozen; GREEN at f20758e60 (`/tmp/runtime-services-green-rpc-pending-order.log`).

Inherited-pipe proof at 5e0fc66c1 compares pending/not-running error text and prompt rejection/disposal while a descendant holds stdout/stderr for 900 ms (`/tmp/runtime-services-rpc-pipes.log`). Focused duplicate-ID, routing/disposal, EOF/UTF-8 tests also pass at this revision; prior callback and pending-order proofs remain valid. Warning-mode orchestrator clippy exits0 with no orchestrator warnings (`/tmp/runtime-services-clippy-orchestrator.log`). Changed-line manual Rust/JS readability audit passed; metric executable unavailable. Gap: OS-fault shapes, timer/numeric extremes and independent-producer scheduling oddities remain outside scope.
