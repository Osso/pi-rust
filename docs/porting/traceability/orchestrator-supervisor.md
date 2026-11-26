# Orchestrator supervisor

Source: `packages/orchestrator/src/supervisor.ts` at the [source lock](../source-lock.json), 361 lines at `e731bb033`. Rust: `crates/pi-orchestrator/src/supervisor.rs`.
The 2026-10-25 common-pin whole-module audit remains historical; the e731bb033 re-pin is recorded below. [Native boundary approvals](../orchestrator-proof.md) and [lossless integration](lossless-orchestrator.md).

| Export/branch | Audit and behavioral proof |
| --- | --- |
| OrchestratorSupervisor/supervisor; update/get/list live and persisted records | One native supervisor with weak Radius coordinator; owned shallow-record equivalents; existing spawn/list/status/stop persistence and frozen lifecycle proof |
| setStatus/updateRecord; bind/clear RPC resources | Field insertion/undefined omission, lastSeenAt, resource ids, event/exit subscriptions and UI-handler lifetime; current UI stack semantics are recorded below |
| recoverAfterRestart; failSpawn; unexpected exit; shutdown | Ordered recovery and disconnect before persistence, error→stopped failed spawn, unexpected exit→error and live removal, snapshot of shutdown ids audited; native failure/recovery tests |
| openRpcStream/handleRpc | Captured process, shared callback Set identity, response-before-metadata-refresh and response return; the old single-handler behavior is superseded by the e731bb033 stack semantics below |
| metadata refresh | Exactly new_session, switch_session, fork, clone, set_session_name, prompt; get_state success classifier and optional sessionFile omission audited; existing child initial-state and RPC tests. No new exhaustive fixture matrix required by lighter proof |
| Radius resource acquisition/cleanup | Register after session sync; the earlier disconnect-failure disposal behavior is superseded by the e731bb033 `finally` behavior below |

## Successor proof

`/tmp/runtime-successor-orchestrator.log`: 10 existing supervisor tests PASS; two native runtime-services tests PASS; eight IPC tests PASS, including both frozen wire directions and the existing approved coalesced-frame delta comparison; one exact-UTF-16 real IPC test PASS; two existing protocol/storage/config differentials PASS. No new frozen differential or matrix was added.

The new native `enabled_radius_serve_registers_serves_ipc_and_disconnects_in_order` covers real fake-child spawn, machine/Pi registration, persisted metadata, IPC list and ordered Pi/machine disconnect. `radius_disconnect_failure_preserves_frozen_stop_finally_and_skipped_rpc_disposal` proves the failure boundary without leaving an owned child running.

## Re-pin audit (2026-11-26) — dialog stack and cleanup finally

VERIFIED — source pin `e731bb033` stores every open RPC stream's dialog handler and routes each dialog to the newest handler. Closing a stream removes only that handler, so a remaining stream can receive later dialogs. On cleanup, a Radius disconnect failure no longer skips RPC child disposal; `stopInstance` still removes the live and stored record and returns the Radius error when disposal succeeds. The source regression tests are in `packages/orchestrator/test/supervisor-stop.test.ts`.

Rust changes and native tests are drafted in `crates/pi-orchestrator/src/supervisor.rs`, `crates/pi-orchestrator/tests/supervisor.rs`, and `crates/pi-orchestrator/tests/runtime_services.rs`. Proof is pending.

## Discrepancies / gaps

- Historical discrepancy, superseded at e731bb033: a failed Radius disconnect previously skipped child disposal while stopInstance removed the record. The re-pin disposes the child in the cleanup `finally` path.
- GAP: malformed/adversarial records, cycles, numeric extremes and exceptional OS/runtime/scheduling fault shapes use the approved input/runtime gap. Exact UTF-16 carriers remain intact.

No realistic-input implementation difference was found in the successor audit; no production supervisor change was needed.
