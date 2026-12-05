# `server-daemon.ts`

Source: `packages/coding-agent/src/cli/server-daemon.ts` at pin `0da55c1d3`.

## Coverage matrix

| Frozen export or branch | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| `defaultHubCommand` | `cli::server_daemon::default_hub_command` | `default_hub_command_matches_frozen_server_daemon` compares the complete SSH argv. | None. |
| `runServer` setup and shutdown | `load_server_settings`, `initialize_server_state`, `bind_server_listener`, `launch_configured_spoke`, `run_server`, `serve_until_shutdown`, `terminate_workers` | `server_daemon` starts the real CLI and checks directory mode `0700`, socket mode `0600`, hello, SIGTERM cleanup and socket removal. `server_protocol` compares stale-socket handling with the pin. `parity_daemon_ignores_an_empty_hub_setting` checks that an empty hub does not launch the spoke command; `worker_start_failure_and_daemon_shutdown_send_sigterm` observes worker SIGTERM delivery before a current-thread daemon exits. `server_remote::tool_owner_stop_finishes_before_daemon_shutdown` holds an owner-dead worker alive after removal from daemon ownership and checks that shutdown waits for its process to exit. | None on Unix. |
| Private socket creation and readiness ([`5df006477`](../delta-lock.json)) | `bind_private_server_socket`, `run_internal_server_socket_bind_worker` | `private_socket_creation_and_umask_restoration` checks `SO_ACCEPTCONN` in the child before exit and in the daemon after handoff. It checks mode `0600` under `0027`, `0427`, and `0627`, no attribute change after creation, and an unchanged daemon umask during and after success and `EADDRINUSE`, without connecting. The unchanged restart and hub-home tests exercise real CLI startup; `server_worker_lifecycle` exercises the same bind worker from a non-`pi` host. | The Unix implementation uses a child process, not a shared mask. Linux runtime proof only. |
| Per-session executable setting (post-pin) | `load_server_settings` reads `workerExecutables` from `get_global_settings`; `load_worker_executables` validates the whole map before binding. | `daemon_rejects_malformed_global_worker_executables_before_listening` checks exit 1, exact stderr (including an escaped key), and no socket for null, array, non-string and relative-path input. [Worker selection proof](server-worker.md). | No wire change. |
| Connection dispatch and hub-link validation | `serve_connection`, `release_connection`, `finish_connection_writer`, `read_socket_frames`, `dispatch_socket_frame`, `register_link` | Process tests compare hello, invalid-link, duplicate-host and no-hub responses; hub tests cover routed frames and tagged events. `register_link` carries optional spoke home in the link, and `dispatch_link_frame` validates `link_load` and updates the hub. Reciprocal native/frozen `server_remote` moves exercise the registered link's move receive requests. | None on Unix. |
| Home, load sampling and spoke reports | `launch_configured_spoke`, `load_timer`, `dispatch_link_frame`; `server_hub::set_load`; `server_spoke_link::start_load_reports` | `server_daemon::hub_reports_machine_home_and_routes_directory_listing_to_spoke` checks hello and linked-spoke home across real daemons. `server_remote::server_allow_remote_execution_refusal_interoperates_in_both_directions` checks load over frozen/native spokes and hubs. The hub samples initially and every 5 seconds; spokes send immediately on link acknowledgement and every 5 seconds. | **GAP:** load sampling uses Linux `/proc/stat` and `/proc/meminfo`; non-Linux machines omit load. See [server-load](server-load.md). |
| Update publishing and polling | `create_update_publisher`, `publish_updates`, `collect_update_snapshots`, `session_update_events`, `question_update_events`, `broadcast` | `server_worker_lifecycle` compares exact start/prompt/stop/delete checkpoint frames in order and checks every raw session revision against its stream position. It compares exact question revisions 1–2, first-message summaries, ended-session removal, unanswered-question cancellation, client release and abrupt worker exit. | **GAP (Node/Tokio scheduling):** the 500ms timer may observe a live external/terminal session before worker registration or while waiting for stop; exact interleaving of these transient snapshots is not compared. The oracle checks intervening frames against the allowed states and verifies all raw revision increments. |
| `runStdioConnector` and `handleServerCommand` | `run_stdio_connector`, `connector_stdin_is_file`, `copy_connector_streams`, `read_connector_stdin`, `handle_server_command` | Process tests exercise `server`, `server --stdio` and `server --link`; the pinned daemon oracle compares missing-socket and invalid-usage stderr and exit status. `parity_stdio_connectors_exit_when_socket_closes_with_stdin_open` checks peer closure without stdin EOF. `stdio_connector_drains_the_socket_after_file_stdin_eof` checks that a regular-file EOF half-closes the socket and the connector copies the daemon's reply until socket EOF. Pipe stdin closure and stdout broken pipe still end the connector. | None on Unix. |

**Approved deviation (2026-12-04):** daemon polls local and hub-routed tool owner process identities; only established death invokes `end_worker`, never socket/link closure or an unknown response. `server_remote::tool_owner_death_reaps_local_and_relayed_workers_only` and `tool_owner_alive_survives_control_socket_reconnect` cover this behavior. Each remote owner probe has its own timeout; a timeout closes the probe connection without discarding confirmed deaths (`tool_owner_probe_timeout_does_not_discard_other_deaths` holds a live link open without responding). The owner timer stops polling on daemon shutdown and awaits in-flight worker stops.

**Approved platform gap:** the port uses Unix-domain sockets; Windows server socket behavior is not implemented or tested. `sqlite.ts` remains outside this lane. No dependency was added.

## Rust-only federation socket

`load_server_settings` reads merged federation settings; `run_server` launches the isolated federation listener and joins its tasks on shutdown. The existing bind worker also accepts a federation mode, with child umask `0117` instead of `0177`. The normal server socket and dispatcher are unchanged. See [server federation traceability](server-federation.md) for the separate wire and process proofs.

## Test files

- `crates/pi-coding-agent/tests/server_daemon.rs` — daemon startup, connector, link validation, usage errors and frozen helper comparisons.
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs` — real process polling, lifecycle and frozen daemon comparisons.
- `crates/pi-coding-agent/tests/server_protocol.rs` and `server_hub.rs` — framing, socket and hub behavior.

## Private socket creation — `5df006477`

Directory preparation and stale-socket handling still use the inherited mask. The daemon retains a nonblocking Unix stream socket and passes a duplicate as the child's stdin. The `pi` executable dispatches the private entry point before Tokio starts. The child sets its own umask to `0177`, binds, and calls `listen` with the existing backlog before it exits. The daemon adopts the listening descriptor without a second `listen`. A bind or listen errno produces the existing listen diagnostic; a child launch or unexpected exit error fails startup without another bind path. There is no socket `chmod` or daemon umask change.

In `4e9e9dad4`, the child returned after `bind` and the daemon waited for child exit before calling `listen`. The child now makes both syscalls in sequence without that wait between them. `handle_server_command` takes the bind worker executable from its caller. The CLI uses itself; the lifecycle test runs its daemon in the harness but uses the Cargo-built `pi` for bind worker dispatch. This requires a filesystem that supports pathname Unix sockets and a worker-capable executable, not Linux-specific syscalls or extra privileges. The isolated test uses Linux inotify and procfs and does not connect.

### Gate `b7678e082`: test fixture readiness

- **VERIFIED:** `gate-b7678e082-nextest.log` records `ConnectionRefused` (errno 111) at `tests/server_daemon.rs:101` in `actual_ask_questions_dialog_marks_review_and_session_answers_remove_the_entry`. This was the fixture’s first connect, before the dialog.
- **VERIFIED:** `daemon_readiness_waits_for_listen_after_bind` holds a child process after `bind` until its parent releases it through stdin. A connection at that point returns `ConnectionRefused`. The old path-existence check failed the assertion “bind alone is not ready”. In `7e7c7e0e3` the check stays pending, then returns the connection that reads `ready` from that child. The fixture retries only `NotFound` and `ConnectionRefused`, within its existing 10-second deadline. The daemon code did not change.
- **VERIFIED:** Seven exact `server_daemon` process tests passed: the boundary regression, the original four-case dialog, empty hub settings, SIGTERM with a half-closed client, daemon/stdio hello, duplicate hub links, and spoke reconnect. These were targeted runs, not a full gate rerun.

## Re-pin 293fea626 — relay lane

- 20f811c34: `SocketLink` owns a hub-side relay after link registration and releases it before disconnect. Client-free relay envelopes bypass `ServerHub.accept`. Real hub/spoke daemon mail/channel and actual frozen adapter wire tests in `server_daemon.rs`.

- Native EOF discrepancy found by both relay process tests: offline `ServerHub` inventory retains its writer callback, preventing sender-count closure. `serve_connection` explicitly finishes the output queue; queued frames drain while retained callbacks no longer keep the socket alive. `finish_drains_queued_frames_and_closes_while_a_sender_is_retained` covers the queue.

## Final frames at EOF — `0da55c1d3`

`dispatch_socket_frame` starts command dispatch inline, before `release_connection` clears attachments. Socket EOF drains frames already queued for output, but does not wait for suspended commands. `final_daemon_frames_dispatch_before_socket_eof_releases_control` observes the final prompt at the real worker's provider and checks that a subsequent client can take control after a final attach followed by EOF.

Daemon shutdown interrupts that drain and waits for the cancelled writer to drop the socket, not for the client to read. `sigterm_closes_half_closed_client_without_draining_reply` verifies process exit and socket removal after the daemon sees a client's write-side EOF and while the client leaves a large `list_sessions` reply unread.

## Re-pin 293fea626 — server lane

`66cd23341` throttles each published session update to 2 s, retaining the prior published snapshot until the next eligible call; removal is immediate. `84ef135ac` terminates a connector on piped stdin closure or stdout broken pipe as well as socket closure. `stdio_connector_exits_when_either_client_stream_closes_while_socket_stays_open` covers both client boundaries.

**VERIFIED:** the real daemon tests cover process restart with active Pyrun, changed agent activity, expired question dialogs, and connector disconnect. Existing daemon hub command fixture moved upstream to `server-wire.ts` in the separate relay lane.

Bug hunt 2026-11-29: missing socket ancestors are created with mode 0700 like Node `mkdirSync({ recursive, mode })`. Proof: `parity_daemon_ignores_an_empty_hub_setting` runtime-directory mode.
Discrepancy (frozen bug, not ported) 2026-11-29: an invalid configured `hubCommand` (e.g. `[]` with a remote hub) throws after listen; TS reports `pi server: ...`, sets exit code 1 and keeps serving without signal handlers. Rust reports the same error and exits 1; the stale socket is removed at next start.

Approved `b06cd0ccc` requires no publisher logic change: ordered summaries already form the snapshot fingerprint and the payload of `session_updated`. The real mixed hub/spoke summary-model tests observe the initial omission and later added main model, verify order alongside a separate child model, and compare the forwarded frame and cached list byte-for-byte. [Proof](../deltas/session-summary-model.json).

Approved `4f65f9034` uses the same publisher, polling interval, two-second per-session throttle, revision counter and event envelopes. The live mixed-link tests wait for the idle update after responding to the held model request without making a list request to trigger publication; they compare the forwarded `session_updated` and ordered hub cache in both directions. See [turn activity proof](../deltas/turn-activity.json).

## Re-pin `057ff305b` — global server settings

The post-pin worker map validation above is now part of the common pin. `load_server_settings` reads the map from global settings before bind; the merged hub/remote settings are equivalent to global here because the manager is created with `project_trusted: false`, no overrides and no sandbox-profile override. State propagation and restore lookup match the new source. The setting parser is traced in [server-settings](server-settings.md); downstream mapped failure text is covered in [server-launch](server-launch.md).
