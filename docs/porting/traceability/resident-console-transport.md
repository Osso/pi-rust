# resident-console-transport traceability

Pinned source: `packages/coding-agent/src/core/resident-console-transport.ts` at `258073c32c31095f6c887f64585f3820893aa130`. Rust: `crates/pi-coding-agent-tools/src/core/resident_console_transport.rs`.

The pinned `ResidentConsoleService` type contains only `"architect"`. The Rust enum now matches it. The shared transport remains in use by `architect/main.ts`; the detached Supervisor service variant is removed.

| Source behavior | Rust mapping and proof |
|---|---|
| Protocol version and Architect service | `RESIDENT_CONSOLE_PROTOCOL_VERSION`, `ResidentConsoleService`; protocol/service-name test |
| Server start/close, stale-socket recovery, line dispatch, attach/probe validation, and owner transfer | `ResidentConsoleServer`; active/stale, mismatch, attach, and ownership tests |
| Prompts and ordered event fan-out | `enqueue_prompt`, `ServerState.sequence`; prompt/event and reciprocal frozen-wire tests |
| Client connect, snapshot parsing, pending prompt settlement, and disconnect | `ResidentConsoleClient`, `parse_attach_response`, `handle_client_line`, `ClientState::finish`; missing-socket, attach, rejection, disconnect, and lossless tests |
| `isRecord` excludes arrays; `parseJsonRecord` rejects non-object lines with the pinned error text | Rust JSON access rejects non-object values; `requires_attach_and_rejects_invalid_messages`, `rejects_non_object_attach_responses`, and `rejects_non_object_runtime_responses` |
| Optional identity fields remain in the wire snapshot | `ResidentConsoleIdentity`, `ResidentConsoleSnapshot`; identity and exact-UTF-16 tests |

`differential_resident_console.rs` tests both client/server directions against the pinned TypeScript transport. `resident_console_drift.rs` covers identity and non-displacing probe behavior. `lossless_resident_console.rs` covers raw UTF-16 snapshots, events, and prompt text.

## Differences and limits

- Rust models `Entry` and `Event` with `Serialize`/`DeserializeOwned`; the wire shape is unchanged.
- Host prompt callbacks return boxed futures.
- Malformed nested payloads, extreme numeric values, OS edge cases, and Node scheduling differences remain the approved runtime/input gap.
- Preserved source behavior: a `probed` snapshot can satisfy attach and an `attached` snapshot can satisfy probe; response tags are not correlated with request type.

VERIFIED (2026-11-25): Architect transport proof passes in `suite_core_2 differential_resident_console` (2/2 reciprocal frozen-wire tests), `suite_core_3 lossless_resident_console` (2/2), and `suite_core_4 resident_console` (27/27 command and transport tests). The non-object cases include both arrays and `null` for attach and runtime JSON records. The documented runtime/input gaps remain.
