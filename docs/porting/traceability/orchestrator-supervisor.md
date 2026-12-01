# Orchestrator supervisor

Source: `packages/orchestrator/src/supervisor.ts` at the [source lock](../source-lock.json), 361 lines at `e731bb033`. Rust: `crates/pi-orchestrator/src/supervisor.rs`.
The 2026-10-25 common-pin audit is historical. The e731bb033 re-pin is complete; see the current behavioral proof below. [Native boundary approvals](../orchestrator-proof.md) and [lossless integration](lossless-orchestrator.md).

| Export/branch | Audit and behavioral proof |
| --- | --- |
| OrchestratorSupervisor/supervisor; update/get/list live and persisted records | One native supervisor with weak Radius coordinator; owned shallow-record equivalents; existing spawn/list/status/stop persistence and frozen lifecycle proof |
| setStatus/updateRecord; bind/clear RPC resources | Field insertion/undefined omission, lastSeenAt, resource ids, event/exit subscriptions and UI-handler lifetime; current UI stack semantics are recorded below |
| recoverAfterRestart; failSpawn; unexpected exit; shutdown | Ordered recovery and disconnect before persistence, error→stopped failed spawn, unexpected exit→error and live removal, snapshot of shutdown ids audited; native failure/recovery tests |
| openRpcStream/handleRpc | Captured process, shared callback Set identity, response-before-metadata-refresh and response return; the old single-handler behavior is superseded by the e731bb033 stack semantics below |
| metadata refresh | Exactly new_session, switch_session, fork, clone, set_session_name, prompt; get_state success classifier and optional sessionFile omission audited; existing child initial-state and RPC tests. No new exhaustive fixture matrix required by lighter proof |
| Radius resource acquisition/cleanup | Register after session sync; the earlier disconnect-failure disposal behavior is superseded by the e731bb033 `finally` behavior below |

## Historical common-pin proof

VERIFIED — the 2026-10-25 proof at the earlier pin recorded 10 supervisor tests, two runtime-services tests, eight IPC tests, one exact-UTF-16 IPC test, and two protocol/storage/config differentials. Its claim that Radius disconnect failure skipped RPC disposal is superseded by the e731bb033 behavior below. Detailed prior logs are in `/tmp/runtime-successor-orchestrator.log`.

## Re-pin audit (2026-11-26) — dialog stack and cleanup finally

VERIFIED — source pin `e731bb033` stores every open RPC stream's dialog handler and routes each dialog to the newest handler. Closing a stream removes only that handler, so a remaining stream can receive later dialogs. On cleanup, a Radius disconnect failure no longer skips RPC child disposal; `stopInstance` still removes the live and stored record and returns the Radius error when disposal succeeds. The source regression tests are in `packages/orchestrator/test/supervisor-stop.test.ts`.

VERIFIED — Rust stores the open-stream handlers and removes the matching handler on close. The native dialog-routing test proves that the newest stream receives dialogs and that closing it restores the remaining stream. The cleanup regression proves that a failed Radius disconnect still disposes the child and stops the instance. `cargo test --offline -p pi-orchestrator --test supervisor` passed 9/9; `cargo test --offline -p pi-orchestrator --test runtime_services` passed 2/2. `cargo check`, Clippy, formatting, diff check, and source inventory also passed.

## Parity fix at `0da55c1d3`

- `parity_unexpected_exit_logs_radius_http_error_class` uses an owned RPC child and an injected Radius HTTP 503. It checks the exact stderr line with `RadiusHttpError`, removal from the live map, and persisted `error` status.

## Discrepancies / gaps

- Historical discrepancy, superseded at e731bb033: a failed Radius disconnect previously skipped child disposal while stopInstance removed the record. The re-pin disposes the child in the cleanup `finally` path.
- GAP: malformed/adversarial records, cycles, numeric extremes and exceptional OS/runtime/scheduling fault shapes use the approved input/runtime gap. Exact UTF-16 carriers remain intact.

VERIFIED — the earlier-pin audit found no realistic-input difference at that pin; the e731bb033 changes above close the later source deltas.
