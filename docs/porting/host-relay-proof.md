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

## Verified results (2026-11-28, Node v26.11.1 and Rust)

- `suite_core_3 host_relay`: 22/22; `terminal-supervisor`: 16/16 (includes three non-terminal regressions).
- `server_daemon`: 10/10 (reciprocal mailbox/channel envelopes and real hub/spoke); `server_protocol`: 8/8 (40 MB frame, limit, exact wire), base queue tests 2/2.
- `server_worker_lifecycle`: successful process harness, including 8 MB attachment snapshot and `message_end` with U+2028/U+2029. Existing standalone worker differentials have two pending shared-row differences unrelated to framing: direct-question `review` and configured Supervisor summary `supervisor`. Integration must close them in their respective lanes.
- `rpc_jsonl`: 17/17, stream reader 5/5, package parser/differential 11/11. Terminal/CLI configuration execution 33/33, TUI 5/5.
- Session manager reciprocal/current-pin 97/97; settings current-pin differential 7/7, native 41/41; Supervisor availability 5/5 (isolated child invoked), Supervisor-session extension 22/22, question relay 9/9, relayed interrupt and channel retention fixture each 1/1, config carrier 2/2 (isolated child invoked).
- Touched-crate Clippy (`pi-coding-agent-base`, `-storage`, `-tools`, `pi-coding-agent` all targets, `-D warnings`) passes, including recheck of the agent after final connection change. Format and source inventory pass; manual changed-function readability audit complete (metrics tool unavailable).

Logs: `/tmp/pi-rust-repin5/relay/`.
