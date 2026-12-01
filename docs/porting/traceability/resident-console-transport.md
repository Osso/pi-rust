# resident-console-transport traceability

Pinned source: `packages/coding-agent/src/core/resident-console-transport.ts` at `0da55c1d3`. Rust: `crates/pi-coding-agent-tools/src/core/resident_console_transport.rs`.

The pinned `ResidentConsoleService` type contains only `"architect"`. The Rust enum now matches it. The shared transport remains in use by `architect/main.ts`; the detached Supervisor service variant is removed.

| Source behavior | Rust mapping and proof |
|---|---|
| Protocol version and Architect service | `RESIDENT_CONSOLE_PROTOCOL_VERSION`, `ResidentConsoleService`; protocol/service-name test |
| Server start/close, stale-socket recovery, line dispatch, attach/probe validation, and owner transfer | `ResidentConsoleServer`; active/stale, mismatch, attach, and ownership tests |
| Prompts and ordered event fan-out | `enqueue_prompt`, `ServerState.sequence`; prompt/event and reciprocal frozen-wire tests. `final_resident_prompt_is_acknowledged_before_socket_eof` checks that a write-side close does not lose a synchronously queued prompt or its `prompt_accepted` frame. A pending host future does not delay close. |
| Client connect, snapshot parsing, pending prompt settlement, and disconnect | `ResidentConsoleClient`, `parse_attach_response`, `handle_client_line`, `ClientState::finish`; missing-socket, attach, rejection, disconnect, and lossless tests |
| Events received before the first event listener | `EventDispatchState::unheard_events`; `on_event` replays the buffered events; `delivers_events_received_with_the_attach_response_after_listener_registration` |
| Late disconnect listener registration | `DisconnectState::Closed` retains the close error; `on_disconnect` schedules the callback on the captured Tokio runtime; `notifies_disconnect_listeners_registered_after_the_client_closed` |
| UTF-8 characters split across socket reads | `BufReader::read_line` buffers bytes through the line ending before decoding; `reads_a_snapshot_when_utf8_is_split_between_socket_reads` and `sends_a_prompt_when_utf8_is_split_between_socket_reads` |
| `isRecord` excludes arrays; `parseJsonRecord` rejects non-object lines with the pinned error text | Rust JSON access rejects non-object values; `requires_attach_and_rejects_invalid_messages`, `rejects_non_object_attach_responses`, and `rejects_non_object_runtime_responses` |
| Optional identity fields remain in the wire snapshot | `ResidentConsoleIdentity`, `ResidentConsoleSnapshot`; identity and exact-UTF-16 tests |

`differential_resident_console.rs` tests both client/server directions against the pinned TypeScript transport. `resident_console_drift.rs` covers identity and non-displacing probe behavior. `lossless_resident_console.rs` covers raw UTF-16 snapshots, events, and prompt text.

## Differences and limits

- Rust models `Entry` and `Event` with `Serialize`/`DeserializeOwned`; the wire shape is unchanged.
- Host prompt callbacks return boxed futures.
- A late disconnect callback runs after `tokio::task::yield_now()` instead of a Node `queueMicrotask`; the callback and stored error match, while exact scheduler timing remains an approved Node scheduling gap.
- Malformed nested payloads, extreme numeric values, OS edge cases, and Node scheduling differences remain the approved runtime/input gap.
- Preserved source behavior: a `probed` snapshot can satisfy attach and an `attached` snapshot can satisfy probe; response tags are not correlated with request type.

VERIFIED (2026-11-25): Architect transport proof passes in `suite_core_2 differential_resident_console` (2/2 reciprocal frozen-wire tests), `suite_core_3 lossless_resident_console` (2/2), and `suite_core_4 resident_console` (27/27 command and transport tests). The non-object cases include both arrays and `null` for attach and runtime JSON records.

## Re-pin e731bb033

VERIFIED (2026-11-26): source commits `43ff49364`, `6387b3354`, and `0dd854ae3` add split-UTF-8 streaming, pre-listener event retention, and late disconnect notification. Rust already buffers socket bytes until a complete line, so the split-snapshot and split-prompt tests pass without a decoder code change. The pre-change transport test RED showed the expected event loss and missing late callback (`/tmp/pi-rust-repin3/core-b/resident-console-repin-red.log`); after the state changes, `resident_console_transport::` passes 19/19 (`/tmp/pi-rust-repin3/core-b/resident-console-transport-green.log`). The current-pin reciprocal wire tests pass 2/2 and lossless tests pass 2/2. The documented runtime/input gaps remain.

Bug hunt 2026-11-28 (pin 293fea626): `ResidentConsoleServer::close` now aborts every connection reader, matching frozen close(), which destroys each socket (resident-console-transport.ts:65-73). Before this fix, only the write halves were shut down, so a client still connected could re-attach and enqueue prompts on the closed server. Proof: `close_destroys_open_connections_so_they_cannot_submit_prompts`.
