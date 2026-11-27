# server-command.ts

Source: `packages/coding-agent/src/cli/server-command.ts` at pin `4d836f6c5`.

## Partial port

| Frozen behavior | Rust mapping | Proof and remaining work |
| --- | --- | --- |
| Worker/client/attachment/subscription state | `cli::server_command` | Lossless IDs, ordered maps, worker pipes, client links, direct-question state, and exit notification. Worker behavior is traced in [server-worker](server-worker.md). |
| Protocol response envelope and local dispatch | `cli::server_command_handlers::{handle_command, dispatch_local}` | `server_command` passes the frozen unknown-command, unsupported-version, answer, and session-admin cases. Response frames preserve the frozen key order. Successful hello and list responses still need a source comparison. |
| Hub forwarding and list subscriptions | `forward_to_spoke` | Native behavior covers an online forward and an offline failure. `server_command` passes both cases. Hub request routing and snapshots are covered in [server-hub](server-hub.md); a combined command/hub frozen case remains. |
| Start, stop, delete | `handle_start_session`, `handle_stop_session`, `handle_delete_session` | The real-worker test covers command-driven start/stop; the frozen admin test covers delete success and persistence. Validation branches remain to be checked. |
| Attach, detach, session RPC | `handle_attach_session`, `handle_detach_session`, `handle_session_rpc` | The real-worker test passes snapshot acquisition, merged `get_agents` RPC forwarding, direct answer delivery, client release, and stop. `server_command` covers observer rejection. The full read-only allowlist and stale-runtime matrix remain to be checked. |
| Questions and session administration | `server_question_handlers` and `server_session_admin` | See [server-question-handlers](server-question-handlers.md) and [server-session-admin](server-session-admin.md). |

`server-command.rs` remains partial until the focused tests and whole-module audit pass. The socket daemon and spoke-link lifecycle are separate modules and are not part of this trace.

## Tests

- `crates/pi-coding-agent/tests/server_command.rs` — frozen dispatch, answer-error, admin response, and database-state comparisons; native remote-routing behavior.
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs` — real worker-process start, attach snapshot, `get_agents` RPC, direct-answer stdin delivery, client release, and stop.
- `crates/pi-coding-agent/tests/server_hub.rs` — frozen hub route, reply, event, reconnect, and cached-list behavior.
