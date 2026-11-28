# Relay re-pin proof

Pin: `293fea626` (20f811c34, 88c17d82f). The old SSH relay and resident are removed. [Contract](../specs/host-relay.md), [protocol](traceability/host-relay.md), [store](traceability/host-relay-store.md), [link](traceability/server-relay.md).

| Boundary | Evidence target |
|---|---|
| Inner relay object validation, ACK, pause, stop | `suite_core_3 host_relay_protocol::` |
| Reciprocal queue, forward, cursor and import persistence | `suite_core_3 host_relay_store::` |
| Frozen/native link envelope; native hub/spoke connector | `server_daemon` relay tests |
| Removed CLI and old setting | `suite_core_3 host_relay::`, differential settings stale writer |
| Remote Supervisor availability and inspection | `supervisor_ensure_running`, `supervisor_inspect_session` |

Fixtures use isolated DBs and Unix sockets, no real hosts or providers.
