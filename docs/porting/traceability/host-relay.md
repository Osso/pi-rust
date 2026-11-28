# Host relay protocol

Frozen: `packages/coding-agent/src/core/host-relay.ts` at `293fea626` (`20f811c34`). Native: `crates/pi-coding-agent-storage/src/core/host_relay.rs`. [Contract](../../specs/host-relay.md).

| Export / branch | Native mapping and proof |
|---|---|
| `HostRelayOptions`, `HostRelay`, `RelayFrame`, `startHostRelay` | `HostRelayOptions`, `HostRelay`, `RelayFrame`, `start_host_relay`: known host, peer, role; immediate scan and default 2 s timer; stop cancels the timer and disables delivery. `real_hub_and_spoke_daemons_transfer_mail_and_channel_messages_over_one_link`. |
| Object/type validation, safe IDs, nonblank/nullable text, route and sequence checks | `parse_frame`, `check_mailbox_route`, `check_channel_route`; frozen protocol matrix `route_validation_acknowledgements_and_pause_match_frozen`, including unexpected former hello. |
| One mail and one post in flight, matching acknowledgements, retry | `scan`, `receive_frame`, `acknowledge`; lost hub ACK/reconnect test, reciprocal SQLite store proof. |
| Failure and cooldown | `report_failure` names the step, clears both in-flight records and pauses scan/receive for 30 s; native configurable pause/resume/stop test and frozen protocol errors. |
| Spoke-to-spoke forwarding and channel origin | `two_spokes_forward_mail_replies_and_channels_without_echo`: replies use original sender and channel ACK advances local row cursor; the next post is not skipped. |
| Lossless UTF-16 body and route fields | Unicode line separators in real mail; `surrogate_routes_and_higher_sequence_replay_match_frozen` compares both ACKs, canonical SQL bytes and durable cursor. |
| Removed standalone transport | No nested hello, stdin/EOF reader, direct SSH client, resident startup or setting remains. `removed_relay_commands_fail_before_starting_a_session` checks exact error and status for both old commands. |

The outer JSONL and link lifetime now belong to [server relay](server-relay.md) and [server wire](server-wire.md). Existing Node scheduling and OS fault gaps apply; no new deviations. See [proof ledger](../host-relay-proof.md).
