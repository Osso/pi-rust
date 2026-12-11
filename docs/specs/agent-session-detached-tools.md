# AgentSession detached tools

This spec covers frozen `packages/coding-agent/src/core/agent-session-detached-tools.ts` at pin `258073c32`. It defines headless tool auto-detach configuration, detached-job lifecycle-controller availability, and detached tool-call completion entries. See the [traceability map](../porting/traceability/agent-session-detached-tools.md) for Rust owners and proof.

## What it must do

- [x] Accept no auto-detach override when `PI_HEADLESS_TOOL_AUTO_DETACH_MS` is absent. Accept only positive safe integers when it is set, and use the frozen error text for invalid values.
- [x] Provide a detached-job lifecycle controller only when a multi-agent store, its persistence target, and a control database path are available.
- [x] Build a completion entry only for a terminal agent with an originating tool-call ID. Prefer the worker ID, then use the persisted result ID; include summary and error only when present.
- [x] Record the completion after an accepted runtime-mailbox message from that agent. Do not record a duplicate with the same agent and tool-call IDs.
- [x] Preserve the existing custom-entry type, property order, optional fields, and JSONL data when writing and reopening persisted sessions.
- [x] (QA r135 F3) A detached job that finishes while its owner session is closed leaves its notice pending. When the owner is reopened or switched to in the TUI (`-c`, `--session`, `/resume`) or RPC (`--session`, `switch_session`), the bound, idle session delivers the notice at once as an idle-triggered turn, exactly once, without user input, as a live owner's wake does. Print mode is unchanged (pending user decision). Test: `main_process::part_4::rpc_reopen_delivers_a_detached_job_notice_queued_while_the_owner_was_closed`.
- [x] (2026-12-10, user-approved) A `host=<other machine>` bash call that is moved to the background on the remote tool worker notifies the calling session when it finishes: the remote host mails the caller's host, session and agent a plain-text system notice with the job ID, the outcome and the remote output path, as a local detached job notifies its owner session. See [server](server.md) and [host relay](host-relay.md) for the `caller` field and the notice. The notice names the remote server's host ID (`PI_SERVER_HOST_ID`, else the hostname), which the detached bash runner inherits (QA r134 #2): `server_daemon::tool_sessions::a_remote_bash_job_notice_names_the_server_host_id`.
- [x] (2026-12-10, user-approved) A `host=<other machine>` `pyrun_eval` call follows the same path as remote bash. On the tool worker, an RPC `call_tool` gets the execution identity of a model tool call (start time and prepared agent ID), so Pyrun runs as a durable detachable job: it moves to a background job after the worker's auto-detach delay (10 minutes by default) and returns "Pyrun evaluation moved to background as job ..."; the finished job mails the caller as above. Manual background works for remote bash and Pyrun: the caller registers each running `host=` bash or Pyrun call in its own detach registry under its tool-call ID; detaching it ("move to background", `detach_running_tool`, `detach_agent_tool`, or the caller's auto-detach timer) sends `session_rpc` `detach_running_tool` to the worker session, and the pending call returns the worker's background-job result. A worker that has nothing to detach is logged on stderr; the caller's detach reports only that the request was sent.

## How it works

- [Traceability and branch proof](../porting/traceability/agent-session-detached-tools.md).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — reads the auto-detach delay, creates the detached-job controller, builds completion data, and records it after mailbox acceptance.
- `crates/pi-coding-agent-data/src/core/tool_detach_registry.rs` — owns default and configured auto-detach timers.
- `crates/pi-coding-agent-tools/src/core/detached_job_runner.rs` — runs detached-job lifecycle operations.
- `crates/pi-coding-agent-core/src/core/agent_session/active_tool_call.rs` — gives programmatic and RPC tool calls their execution identity.
- `crates/pi-coding-agent-tools/src/core/remote_host.rs` — `run_detachable_remote_tool` registers the caller's detach handle for a remote call.
- `crates/pi-coding-agent/tests/agent_session_headless_lifecycle.rs` — headless delay configuration and validation tests.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs` — controller availability, completion persistence, and de-duplication tests.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_headless_lifecycle.rs` — configured delay and invalid fractional-delay error.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs` — `detached_completion_builder_requires_terminal_agent_and_prefers_worker_call` checks builder fields; `detached_completion_mail_is_persisted_once_with_exact_json` checks exact JSONL data and reopening after duplicate mailbox delivery. `detached_job_lifecycle_controller_requires_persistence_and_control_db` checks controller availability.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs` — default delay and registered-handle timer behavior.
- `crates/pi-coding-agent/tests/server_daemon/tool_sessions.rs` — `a_remote_pyrun_call_auto_detaches_and_its_job_mails_the_caller` (auto-detach of a `call_tool` Pyrun on a tool worker, output file and caller notice) and `a_running_remote_pyrun_call_moves_to_the_background_on_request` (`detach_running_tool` during `call_tool`).
- `crates/pi-coding-agent/tests/remote_job_notice/caller_detach.rs` — `a_caller_moves_a_running_remote_pyrun_call_to_the_background` and `a_caller_moves_a_running_remote_bash_call_to_the_background` (the caller's registry sends `detach_running_tool` to the worker session and returns its result).
- Reciprocal TypeScript execution is obsolete after the oracle-test removal (`5885d8c56`); the persisted format remains a contract.

## Known gaps (current cycle)

The completion test covers accepted duplicate messages, not the absence of a completion entry when a terminal sender's message fails before mailbox acceptance.

## Out of scope

Detached process recovery and lifecycle transitions are covered by the detached-job runner rows. The session-archive `/delete` confirmation remains owned by the extensions lane.
