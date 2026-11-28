# server-daemon.ts

Source: `packages/coding-agent/src/cli/server-daemon.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `defaultHubCommand` | `cli::server_daemon::default_hub_command` | **VERIFIED (pinned TypeScript + Rust):** `default_hub_command_matches_frozen_server_daemon` compares the full SSH argv. |
| `runServer` settings and socket setup | `load_server_settings`, `prepare_socket_directory`, `server_launch::remove_stale_socket`, and `run_server` | **VERIFIED (Rust):** `daemon_socket_and_stdio_connector_match_frozen_hello_response` starts the real CLI, checks directory mode `0700`, socket mode `0600`, sends a hello, sends SIGTERM, and checks socket removal. `server_protocol::stale_socket_removal_matches_the_pinned_typescript_boundary` compares missing, stale, live, and regular-file cases with the source. |
| `registerLink` and link hello validation | `register_link` and `ServerHub::register` | **VERIFIED (Rust process boundary):** `hub_acknowledges_one_link_and_rejects_a_live_duplicate_host` checks success, duplicate host, invalid version, self-host rejection, snapshot requests, and the exact rejection frames. The no-hub case is checked in the daemon socket test. |
| `acceptConnection`, `hubEventScope`, and `broadcast` | `serve_connection`, `read_socket_frames`, `hub_event_scope`, and `broadcast` | **VERIFIED (Rust process boundary):** the hub test subscribes a client, registers a spoke, and checks machine and session events with the spoke host tag. `server_command` and `server_hub` tests cover local dispatch, routing, and cached lists. |
| `createUpdatePublisher` and `questionUpdates` polling | `create_update_publisher`, `publish_updates`, and `collect_update_snapshots` | **VERIFIED (whole-module audit):** session/question snapshots are compared in source order; revisions increment for updates/removals; unanswered questions that disappear are published as cancelled. **GAP:** no process test yet checks these local polling events or their revision sequence. |
| `runStdioConnector` | `run_stdio_connector` | **VERIFIED (Rust process boundary):** `daemon_socket_and_stdio_connector_match_frozen_hello_response` checks both `pi server --stdio` and `pi server --link`; `stdio_connector_missing_socket_error_matches_frozen_command` compares the error and exit code with the pinned handler. |
| `handleServerCommand` | `handle_server_command`, re-exported from `cli` and called by `main.rs` before question/control dispatch | **VERIFIED (Rust process boundary):** the daemon and connector tests invoke the actual `pi` binary and exercise this dispatch before normal startup. |

The port uses Unix-domain sockets. **GAP:** Windows server socket behavior is not implemented or tested. `sqlite.ts` remains outside this lane. No new dependency was added.
