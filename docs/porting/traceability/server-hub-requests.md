# `server-hub-requests.ts`

Source: `packages/coding-agent/src/cli/server-hub-requests.ts` at the locked source pin plus assigned move deltas.

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| A hub-local request uses ordinary hub forwarding and response correlation. | `cli::server_hub_requests::{HubRequest, create_local_hub_request}` | `native_hub_moves_to_frozen_spoke_and_frozen_spoke_moves_back_to_native_hub` and its reciprocal test exercise probe, prepare, begin, chunk, commit, and response paths. | No standalone forwarding-order comparison. |
| A spoke request uses `link_request`, correlates a response by ID, and remains tied to the link that accepted it. | `LinkRequester::{open, close, receive, request}` | Mixed native/frozen moves exercise requests and responses over the real hub/spoke link in both directions. | Link replacement while a request is pending has no direct move test. |
| A hub accepts `move_session_receive` from a spoke link and rejects other requests. | `LinkRequestHandler::{new, receive, close}` | Real mixed-process move tests exercise the allowed receive path. The [local grant command tests](server-remote-grant-commands.md) compare both admin denials in the `link_reply` envelope. | The `77cc3aa79` grant delivery exception is out of scope. |

## Tests

- `crates/pi-coding-agent/tests/server_remote.rs` — reciprocal native/frozen transfer and response handling.

## Known gaps

- The tests do not inspect each link frame or prove the 1 MiB acknowledgement boundary independently.
