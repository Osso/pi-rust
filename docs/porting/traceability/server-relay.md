# Server relay

Frozen: `packages/coding-agent/src/cli/server-relay.ts` at `293fea626`; native `crates/pi-coding-agent/src/cli/server_relay.rs`.

| Source branch | Mapping and proof |
|---|---|
| `startLinkRelay` | Uses `get_control_db_path` for host state, the server's host ID, known peer and role; starts `start_host_relay`. |
| Relay send/receive | `LinkRelay` wraps/unwraps `{type:"relay",frame}` without client tags; `hub_relay_wire_interoperates_with_the_pinned_link_adapter_in_both_directions` transfers frames between real native socket and actual frozen adapter, checks exact ACK bytes, durable mail and channel origin in both directions. |
| `stop` | Explicit stop or ownership drop disables its host relay. The daemon and spoke release their relay on socket/child close; real local connector integration exercises both sides. |

See [host relay contract](../../specs/host-relay.md) and [spoke lifecycle](server-spoke-link.md). No new gaps; no external SSH in tests.
