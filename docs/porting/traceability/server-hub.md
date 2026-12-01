# server-hub.ts

Source: `packages/coding-agent/src/cli/server-hub.ts` at pin `0da55c1d3`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `ServerHub` construction, listeners, and client IDs | `cli::server_hub::ServerHub::{new, add_listener, add_client}` | `server_hub` tests use the pinned host ID, client IDs, and listener event sequence. |
| `register` and duplicate-host rejection | `ServerHub::register` with generation-tagged `HubLinkToken` | `hub_keeps_snapshots_stale_offline_and_refreshes_after_reconnect` checks initial snapshots, duplicate refusal, and reconnect. Old link tokens cannot mutate a replacement link. The `home` field is retained across offline/reconnect transitions. |
| `removeClient` and per-link cleanup | `ServerHub::remove_client` | `hub_client_removal_clears_pending_requests_and_closes_spoke_client_state` compares the `client_closed` frame and discarded pending response with frozen source. |
| `forward` and per-link request IDs | `ServerHub::forward` and `track` | `hub_routes_requests_replies_and_events_with_host_tags` checks `hub-3`, request ID restoration, host tagging, and event routing. `hub_tags_spoke_session_and_question_list_responses` checks both list commands and tags every returned row. |
| `accept`, forwarded response, inventory event and snapshot response | `ServerHub::{accept, accept_response, apply_snapshot_event}` | Routing, list-response tags, session/question snapshots, `session_updated`, `session_removed`, `resync_required`, disconnect errors, and client-event host tags are checked against the source oracle. |
| `machines`, `cachedSessions`, `cachedQuestions` | `ServerHub::{machines, cached_sessions, cached_questions}` | Snapshot tests check hub/spoke order, online/offline instance presence, and stale entries before/after reconnect. Home metadata stays present offline. `hub_keeps_snapshots_stale_offline_and_refreshes_after_reconnect` compares valid spoke load, home, and load omission after disconnect with the source oracle. **VERIFIED (Rust process boundary):** the daemon test checks link handshakes, home, load, and subscribed hub events in [server-daemon](server-daemon.md). |
| Hub writes, response data, and snapshot rows | `JsValue` frames and ordered `IndexMap` caches | Object contents and exact values compare through the frozen source; output JSONL serialization is separately traced in [server-wire](server-wire.md). `server_remote::loaded_spoke_machine_records_match_frozen_wire_order` compares the spoke records in `list_machines` and `machine_updated` from native and frozen daemon sockets, replacing only the `lastSeenAt` value. The key order is `hostId`, `status`, `lastSeenAt`, optional `home`, online `serverInstanceId`, then optional online `load`. |

The outbound retry delay belongs to [server-spoke-link](server-spoke-link.md). Linux host load sampling belongs to [server-load](server-load.md). No new dependency was added.
