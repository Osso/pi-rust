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

## Grant lifecycle at `77cc3aa7991052cf2c65bff8a839d1aff8e12991`

| Frozen path | Rust mapping | Proof |
|---|---|---|
| New remote child sends the parent's held token for the destination as `start_session.grant`, when present. `grantHostAccess: true` then issues and delivers `store_remote_grant` before attach and the first prompt. Omitted and `false` do not issue a grant. | `start_remote_child`, `issue_and_deliver_child_grant`, `create_remote_child_session_factory` | The inert peer compares the Rust and frozen request sequences and payloads. It checks held-token forwarding, issuance before delivery, and that delivery is complete before prompt. A rejected delivery does not reach attach or prompt. |
| Finished or missing agent revokes every issuance for the exact host/session pair before `stop_session`. Active disposal closes the connection without stopping the worker or revoking the pair. | `dispose_remote_worker`, `revoke_grants_and_stop_worker` | The inert peer checks the pair count at stop. It seeds multiple issuances and retains records for the same host or session on a different pair. Active reattach and disposal retain the existing pair and send no second prompt. |
| Failed delivery or attach revokes the known pair. A failed `start_session` has no child ID to revoke. Failed reattach after the hub opens revokes the known pair; failure opening the hub itself does not. | `close_failed_child_setup`, both remote child factories | Each failure has its own inert reply. The oracle compares the error, requests, and remaining pair metadata. |

`oracle/remote-child-grant-oracle.mts` selects the [approved delta](../delta-lock.json). The `suite_core_1` test `remote_child_grants_match_the_exact_frozen_lifecycle_over_an_inert_transport` uses the actual Rust and frozen clients on one inert Unix socket, with separate temporary grant stores. It normalizes generated agent IDs and checks token validity without printing tokens. RED missed the held token, delivery, and revocation; GREEN checks all nine scenarios. [Daemon receiver checks](server-command.md#approved-77cc3aa79--remote-grant-receiver) and [remote tool grants](remote-host.md#delta-77cc3aa79--held-grants-on-fresh-tool-starts) have separate proofs. This proof does not use deployment or live hosts. Filesystem fault text follows the existing [shared store gap](server-remote-grants.md#classified-differences).
