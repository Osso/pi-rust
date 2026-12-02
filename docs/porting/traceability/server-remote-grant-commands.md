# `server-remote-grant-commands.ts`

Source: `packages/coding-agent/src/cli/server-remote-grant-commands.ts` at the [approved `77cc3aa79` admin delta](../deltas/remote-grant-admin.json). Rust: `crates/pi-coding-agent/src/cli/server_remote_grant_commands.rs`. The [private store](server-remote-grants.md) is unchanged.

| Frozen behavior | Native mapping and proof |
| --- | --- |
| `listRemoteGrants` | `list_remote_grants` returns only `hostId`, `sessionId`, and `createdAt`, in that order. Both mixed pairs compare exact empty and duplicate-containing JSONL lists. The native redaction test verifies omission of foreign fields. |
| `revokeRemoteExecution` | `revoke_remote_execution` rejects missing, empty or non-string IDs with the frozen error. Both mixed pairs verify literal, nonempty IDs, `{}` for a missing pair, removal of both duplicate issuances, preservation of both one-field neighbors, and a successful repeat. |
| Local entries of `localRemoteGrantCommands` and the pre-routing check in `handleCommand` | `dispatch_local_grant_admin` runs before host routing. On each real link, both mixed pairs exercise a local operator with the peer's `hostId` and deny hub-link requests with `client` correlation. Malformed request fields and a corrupt issued record distinguish link denial from validation or a storage error. |
| Hub `createLinkRequestHandler` denial | Existing `LinkRequestHandler` is unchanged. Both mixed pairs compare the exact spoke-to-hub `link_reply` denial. |
| `grantRemoteExecution`, `issueAndDeliverRemoteGrant`, `handleStoreRemoteGrant` | Out of scope. No issuance, delivery, or execution-related path is wired by this slice. |

The command type is a string on the wire; coercing exotic JSON values to command names remains an excluded malformed-input case. Corrupt or unexpected disk records use the same `server_error` envelope, but keep the native store's redacted diagnostics and field projection instead of exposing Node error paths or record contents.
