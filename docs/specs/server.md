# Pi server

Pi server provides a local session host and an optional hub for remote machines. The Rust implementation lives in `crates/pi-coding-agent/src/cli/server_*.rs`.

## What it must do

### Process and wire format
- [x] Encode one JSON object per line and decode fragmented JSONL object frames.
- [x] Match the pinned TypeScript encoder and decoder in both directions for a representative frame.
- [x] Ignore blank lines, accept CRLF, and report malformed or non-object frames.
- [x] Reject an incoming frame above 64 MiB with the frozen error text.
- [x] Resolve `$XDG_RUNTIME_DIR/pi/server.sock` and host identity from the configured environment.
- [ ] Reject an output frame above 64 MiB with the frozen error text.
- [x] Fail with the frozen error when `XDG_RUNTIME_DIR` is missing or empty.
- [ ] Create the socket directory with mode `0700` and the socket with mode `0600`.
- [ ] Remove a stale socket on restart, refuse a live socket, and refuse to replace a regular file.
- [ ] Support the local socket daemon and the `--stdio` / `--link` stream connectors.

### Protocol and sessions
- [ ] Require protocol version 1 in `hello`; return the frozen host, instance, feature, and question-store fields.
- [ ] Support session listing, start, stop, delete, rename, archive, attach, detach, and RPC commands.
- [ ] Keep workers alive when a client disconnects; release them when the worker exits or the daemon shuts down.
- [ ] Include RPC state, messages, agents, event sequence, and runtime identity in attachment snapshots.
- [ ] Limit observers to read-only RPC commands and reject identity-changing RPC commands.
- [ ] Publish session and question revisions and cancel unanswered questions when their worker ends.

### Questions and hub
- [ ] List direct questions on their host and escalated questions on the configured Supervisor host.
- [ ] Accept safe retries of identical direct answers and reject conflicting answers.
- [x] Route commands and events between hub clients and linked spokes.
- [x] Keep last-known spoke snapshots while offline, mark their entries stale, and request a refresh after reconnection.
- [x] Reject duplicate live host links and fail forwarded requests when a spoke disconnects.

## How it works
- [Server wire trace](../porting/traceability/server-wire.md)
- [Server launch trace](../porting/traceability/server-launch.md)
- [Server worker trace](../porting/traceability/server-worker.md)
- [Server hub trace](../porting/traceability/server-hub.md)
- [Server command trace](../porting/traceability/server-command.md)
- [Server question-handler trace](../porting/traceability/server-question-handlers.md)
- [Server session-admin trace](../porting/traceability/server-session-admin.md)
- [Server question utilities trace](../porting/traceability/server-question-utils.md)
- [Server daemon trace](../porting/traceability/server-daemon.md)

## Implementation inventory
- `crates/pi-coding-agent/src/cli/server_wire.rs`: JSONL framing, host ID, and socket path.
- `crates/pi-coding-agent/src/cli/server_launch.rs`: worker arguments and stale-socket handling.
- `crates/pi-coding-agent/src/cli/server_hub.rs`: spoke snapshots, request routing, and hub events.
- `crates/pi-coding-agent/src/cli/server_command.rs` and `crates/pi-coding-agent/src/cli/server_command_handlers.rs`: protocol state, command dispatch, hub forwarding, session lifecycle, attachments, and RPC policy.
- `crates/pi-coding-agent/src/cli/server_daemon.rs`: socket daemon and stream connectors.
- `crates/pi-coding-agent/src/cli/server_worker.rs`: RPC worker lifecycle and session summaries.
- `crates/pi-coding-agent/src/cli/server_spoke_link.rs`: outbound hub link and reconnection.
- `crates/pi-coding-agent/src/cli/server_question_utils.rs`: host selection, question-store access, and question summaries.
- `crates/pi-coding-agent/src/cli/server_question_handlers.rs`: answer validation and delivery.
- `crates/pi-coding-agent/src/cli/server_session_admin.rs`: session rename and archive commands.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/server_protocol.rs`
- `crates/pi-coding-agent/tests/server_command.rs`
- `crates/pi-coding-agent/tests/server_worker.rs`
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs`
- `crates/pi-coding-agent/tests/server_hub.rs`
- `crates/pi-coding-agent/tests/server_question_utils.rs`

## Known gaps (current cycle)
- [ ] Finish command and question-handler branch proof; port daemon and spoke-link lifecycle; verify the aggregate queued-output cap.

## Out of scope
- Recovery of active turns after daemon or host failure; users must resume an ended transcript.
- `pi server --help`; the frozen server contract does not support it.
