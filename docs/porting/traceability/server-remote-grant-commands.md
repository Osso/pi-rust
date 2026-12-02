# `server-remote-grant-commands.ts`

Source: `packages/coding-agent/src/cli/server-remote-grant-commands.ts` at `77cc3aa79`: [admin slice](../deltas/remote-grant-admin.json) and [delivery slice](../deltas/remote-grant-delivery.json). Rust: `crates/pi-coding-agent/src/cli/server_remote_grant_commands.rs`. The [private store](server-remote-grants.md) is unchanged.

| Frozen behavior | Native mapping and proof |
| --- | --- |
| `listRemoteGrants` | `list_remote_grants` returns only `hostId`, `sessionId`, and `createdAt`, in that order. Both mixed pairs compare exact empty and duplicate-containing JSONL lists. The native redaction test verifies omission of foreign fields. |
| `revokeRemoteExecution` | `revoke_remote_execution` rejects missing, empty or non-string IDs with the frozen error. Both mixed pairs verify literal, nonempty IDs, `{}` for a missing pair, removal of both duplicate issuances, preservation of both one-field neighbors, and a successful repeat. |
| Local entries of `localRemoteGrantCommands` and the pre-routing check in `handleCommand` | `dispatch_local_grant_admin` runs before host routing. On each real link, both mixed pairs exercise a local operator with the peer's `hostId` and deny hub-link requests with `client` correlation. Malformed request fields and a corrupt issued record distinguish link denial from validation or a storage error. |
| `grantRemoteExecution` | `grant_remote_execution` validates both IDs, rejects the local host, and requires a hub request path. `server_grant_delivery` compares these errors and pre-routing link denials. |
| `issueAndDeliverRemoteGrant` | `issue_and_deliver_remote_grant` records the new hash before sending and succeeds only on `success: true`. `server_grant_delivery` checks operator and peer bytes, pending delivery, `not_managed` translation, link-close errors, and per-token rollback. |
| `handleStoreRemoteGrant` | `store_remote_grant` validates the delivery and stores only for a managed worker. Both mixed pairs check exact acknowledgments, held bytes before success is forwarded, and rejection for a stopped worker. |
| Hub `createLinkRequestHandler` denial | The [link request handler](server-hub-requests.md) checks the grantor against the registered spoke. Both mixed pairs compare the exact `link_reply` denial for a mismatched grantor and local administration. |

## Combined lifecycle proof

`server_remote::grant_roundtrip` uses an isolated hub and protected spoke (`allowRemoteExecution: false`) with the exact `77cc3aa79` CLI on the TS side. It runs both Rust hub / TS spoke and TS hub / Rust spoke. Pi traffic uses private Unix sockets. The test runner isolates the scripted loopback model responder, and both machines replace `browser-cli` with a stub that accepts only a fixture no-op argument. Assertions do not print bearer values or digests.

| Lifecycle path | Observable test coverage |
| --- | --- |
| Local operator issue and revoke | A tool start from an ungranted managed hub session is refused. A spoke-local issue delivers a held value that matches the sole issued record. The same managed session gets the mock result from the spoke. Local revoke removes the issuance, not the held copy. The next identical tool call is refused at `session_rpc`, not at a new `start_session`. |
| Automatic child grant and cleanup | With opt-in, the spoke parent starts a managed hub child that receives a value matching the sole issuance. The child and its fresh local descendant each get the spoke's mock result. Completion removes the issuance without an operator revoke while the parent is still live. A later start on the spoke presents the same held value and is refused. |

**VERIFIED:** Both cases passed with `cargo test -p pi-coding-agent --test server_remote grant_roundtrip:: -- --test-threads=1` after integration with forwarding commit `2edd485f7`.

This test does not run a real browser or a remote shell command. It does not cover cancellation, reattach, exact store serialization, or isolated-worker cases such as in-flight RPC and read-only access.

The command type is a string on the wire; coercing exotic JSON values to command names remains an excluded malformed-input case. Corrupt or unexpected disk records use the same `server_error` envelope, but keep the native store's redacted diagnostics and field projection instead of exposing Node error paths or record contents. Malformed delivery error bodies return a redacted `server_error` after rollback instead of JavaScript field-access or coercion behavior.
