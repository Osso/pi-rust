# Federation (Rust-only)

User-approved 2026-12-04; no frozen TypeScript module or wire fixture exists. Contract: [server federation](../../specs/server-federation.md). The ordinary host relay retains its [frozen proofs](host-relay.md) and [store proofs](host-relay-store.md).

| Surface | Native behavioral proof |
| --- | --- |
| `FederatedAddress`, `parse_federated_address`, `FederationSettings`, `parse_federation_settings` | `host_relay_protocol::federation_address_and_settings_validation` |
| `local_federation_user`, `federated_identity`, `send_agent_message` allowlist and own-user normalization | `agents_core_runtime::federation_tool_*` |
| `start_federation_relay`, `FederationRelayOptions`, exact peer polling, mailbox ACK, ordinary relay selection | `host_relay_protocol::federation_outbound_selects_only_peer_and_acknowledges_mail` |
| Inbound identity rewrite, actual prompt header, replay cursor and deleted-row replay | `host_relay_protocol::federation_inbound_rewrites_sender_deduplicates_and_formats_header` |
| Rejected frames stop the relay and invoke `on_error`; daemon must close the link | `host_relay_protocol::federation_rejects_disallowed_frame_and_stops_receive` |
| Spoke → hub → spoke → local federation queue, origin host preserved | `host_relay_protocol::federation_cross_host_route_enters_local_federation_queue` |
| Offline recipient notice routed back to peer as system mail | `host_relay_protocol::federation_not_running_notice_routes_back_as_system_mail` |

Federation reuses existing mailbox rows, 24-hour expiry, per-peer persistent sequence counters, and the lossless mailbox/ACK frame format. Its inbound store key is namespaced by authenticated peer identity; it does not invoke inspection or question-answer imports. Protocol errors are fatal to the federation link (normal hub/spoke pause behavior is unchanged). Daemon listener, peer-credential authentication, and dialer are Slice B.
