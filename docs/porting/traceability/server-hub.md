# server-hub.ts

Source: `packages/coding-agent/src/cli/server-hub.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `ServerHub` construction, listeners, and client IDs | `cli::server_hub::ServerHub::{new, add_listener, add_client}` | `server_hub` tests use the pinned host ID, client IDs, and listener event sequence. |
| `register` and duplicate-host rejection | `ServerHub::register` with generation-tagged `HubLinkToken` | `hub_keeps_snapshots_stale_offline_and_refreshes_after_reconnect` checks initial snapshots, duplicate refusal, and reconnect. Old link tokens cannot mutate a replacement link. |
| `removeClient` and per-link cleanup | `ServerHub::remove_client` | `hub_client_removal_clears_pending_requests_and_closes_spoke_client_state` compares the `client_closed` frame and discarded pending response with frozen source. |
| `forward` and per-link request IDs | `ServerHub::forward` and `track` | `hub_routes_requests_replies_and_events_with_host_tags` checks `hub-3`, request ID restoration, host tagging, and event routing. `hub_tags_spoke_session_and_question_list_responses` checks both list commands and tags every returned row. |
| `accept`, forwarded response, inventory event and snapshot response | `ServerHub::{accept, accept_response, apply_snapshot_event}` | Routing, list-response tags, session/question snapshots, `session_updated`, `session_removed`, `resync_required`, disconnect errors, and client-event host tags are checked against the source oracle. |
| `machines`, `cachedSessions`, `cachedQuestions` | `ServerHub::{machines, cached_sessions, cached_questions}` | Snapshot tests check hub/spoke order, online/offline instance presence, and stale entries before/after reconnect. |
| `reconnectDelay` | `cli::server_hub::reconnect_delay` | `hub_reconnect_delay_matches_the_pinned_jitter_window` compares capped delays and the lower jitter boundary. |
| Hub writes, response data, and snapshot rows | `JsValue` frames and ordered `IndexMap` caches | Object contents and exact values compare through the frozen source; output JSONL serialization is separately traced in [server-wire](server-wire.md). |

No new dependency was added. The daemon still needs to connect these state operations to socket and spoke-link lifecycles.
