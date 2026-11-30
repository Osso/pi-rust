# `extensions/agents-core/src/remote-child-session.ts`

Frozen `293fea626`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/remote_child_session.rs`; integration in `spawn_attach_runtime.rs`, `registration.rs` and existing dispatch/lifecycle pipeline.

| Source operation | Rust mapping | Proof |
|---|---|---|
| `createRemoteChildSessionFactory`, `attachRemoteChild`, `describeParentAddress` | remote factory, start/attach through shared `HubConnection`; `start_session.parent` carries the local host, parent session, and agent IDs | `server_remote` runs both mixed native/frozen directions and verifies hidden child listings, parent agent summary, assignment, parent session/host, target cwd, direct ID resume and stop. `repin_session_storage` proves the `parentSession` header and sub-agent metadata in both read directions. |
| `RemoteChildSession.prompt`, `rpc`, `waitForSettledRun`, `waitForIdle` | event-count watch; initial prompt then `agent_settled`, recovery reads state without re-prompting; update messages after get_messages | local daemon restart/reattach fixture checks one remote user message, summary and completion mailbox. |
| `abort`, `dispose`, `stopWorker` | only cancelling lifecycle sends abort; terminal child stops its worker, active child closes the client connection without ending the worker | same lifecycle fixture verifies worker survives parent process teardown and is ended on completion; `close_agent` aborts a held remote model request. |
| `createRemoteAttachedSessionFactory` | factories restored from `AgentTranscriptMetadata.host`, no local path; attach without parent suffix | persisted transcript is unchanged after parent resumes. |

Remote children have no local mutation/steering adapter, matching the frozen worker contract. Persistence: [multi-agent-snapshots](multi-agent-snapshots.md). Hub protocol: [remote-host](remote-host.md). No external providers or live hosts are required.

**Re-pin `50383689c`:** remote children carry a parent reference to the target server. The target hides sub-agent sessions from ordinary listings, but it can find and resume them by ID. `server_remote` covers native/frozen parent and worker directions, active and resumed hidden listings, direct resume and stop. `server_command` compares malformed-parent and parent-plus-resume errors with the frozen source; `repin_session_storage` proves header and control-DB values both ways.

**Verified after server and relay integration:** both reciprocal child lifecycle tests pass. The tests keep the remote provider request pending across the parent restart, verify no second request, compare the restored transcript and result, observe the completion message, and cancel a second child. See [remote verification](../remote-successor-proof.md).
