# Federation (Rust-only)

User-approved 2026-12-04; no frozen TypeScript module or wire fixture exists. Contract: [server federation](../../specs/server-federation.md). The ordinary host relay retains its [frozen proofs](host-relay.md) and [store proofs](host-relay-store.md).

| Surface | Native behavioral proof |
| --- | --- |
| `FederatedAddress`, `parse_federated_address`, `FederationSettings`, `parse_federation_settings` | `host_relay_protocol::federation_address_and_settings_validation` |
| `local_federation_user`, `federated_identity`, `send_agent_message` allowlist and own-user normalization | `agents_core_runtime::federation_tool_*` |
| `start_federation_relay`, `FederationRelayOptions`, peer-user polling, mailbox ACK, ordinary relay selection | `host_relay_protocol::federation_outbound_selects_only_peer_and_acknowledges_mail` |
| Inbound identity rewrite, actual prompt header, replay cursor and deleted-row replay | `host_relay_protocol::federation_inbound_rewrites_sender_deduplicates_and_formats_header` |
| `is_federable_mail`, nonempty body and ordinary message kinds; outbound ineligible rows deleted and reported | `host_relay_protocol::federation_mail_contract_requires_ordinary_nonempty_body`, `host_relay_protocol::federation_outbound_drops_ineligible_row_and_continues` |
| Explicit store link kind and independent counters | `host_relay_protocol::hub_id_with_at_sign_relays_plain_host_mail`, `host_relay_protocol::federation_and_host_links_use_independent_sequences` |
| Rejected frames stop the relay and invoke `on_error`; daemon must close the link | `host_relay_protocol::federation_rejects_disallowed_frame_and_stops_receive` |
| Spoke → hub → spoke → local federation queue, origin host preserved | `host_relay_protocol::federation_cross_host_route_enters_local_federation_queue` |
| Peer user at another host: `U@LOCAL` allow entry, federation selection of `U@*`, link ownership by `relayLink`, inbound forward to own spoke, reply round trip | `agents_core_runtime::federation_tool_queues_allowlisted_address_and_normalizes_own_user`, `host_relay_protocol::federation_outbound_selects_only_peer_and_acknowledges_mail`, `host_relay_protocol::federation_reply_reaches_peer_user_on_its_spoke_and_returns` |
| Offline recipient: mail stored, no system notice crosses back | `host_relay_protocol::federation_offline_recipient_gets_mail_without_a_return_notice` |
| Oversized outbound mail dropped and reported; next mail delivered | `host_relay_protocol::federation_drops_oversized_outbound_mail_and_delivers_the_next_message` |

Federation reuses existing mailbox rows, 24-hour expiry, separate `fed-in:` / `fed-out:` persistent sequence counters, and the lossless mailbox/ACK frame format. Imported message IDs and store keys are namespaced by authenticated peer identity; it does not invoke inspection or question-answer imports. Protocol errors are fatal to the federation link (normal hub/spoke pause behavior is unchanged). Daemon listener, peer-credential authentication, and dialer: [server federation](server-federation.md).

The registration differential explicitly replaces only the frozen `send_agent_message.parameters.properties.toHost.description` with the approved Rust-only address description after asserting the exact frozen text.
