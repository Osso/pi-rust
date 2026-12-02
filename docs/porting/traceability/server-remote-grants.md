# `server-remote-grants.ts`

Source: `packages/coding-agent/src/cli/server-remote-grants.ts` at the exact [`77cc3aa79` delta](../deltas/remote-grant-storage.json). Rust: `crates/pi-coding-agent-storage/src/core/server_remote_grants.rs`, re-exported by the CLI. The Rust `RemoteGrantStore::new` takes an explicit agent directory. The TS oracle uses the pinned module's default `getAgentDir()` with `PI_CODING_AGENT_DIR` set to that same private directory.

| Frozen export or shared behavior | Native mapping and proof |
| --- | --- |
| `storeHeldRemoteGrant`, `readHeldRemoteGrant` | `store_held_remote_grant`, `read_held_remote_grant`: reads and overwrites across runtimes, exact UTF-8 and escapes, numeric and insertion-order keys, per-host replacement. Invalid read returns no token; invalid write returns the frozen session-ID error. |
| `copyHeldRemoteGrants` | `copy_held_remote_grants`: TS and Rust copy the other's map; a populated destination is replaced. Invalid/missing source makes no write; invalid destination fails when there is a map to copy. No child dispatch. |
| `issueRemoteGrant`, `findIssuedRemoteGrantHash`, `isIssuedRemoteGrantHash` | `issue_remote_grant`, `find_issued_remote_grant_hash`, `is_issued_remote_grant_hash`: reciprocal reads of generated records, 32-byte base64url tokens, SHA-256 file names, exact metadata bytes and ISO timestamp. Empty, absent, and revoked tokens do not resolve. |
| `listIssuedRemoteGrants` | `list_issued_remote_grants`: equal ordered metadata in both runtimes on mixed directories. Missing directory yields an empty list. Native allowlist ignores foreign fields; malformed JSON fails without record text or the digest. |
| `revokeRemoteGrantToken` | `revoke_remote_grant_token`: each runtime removes the other's issuance twice without removing the same pair's other issuance or the held copies. |
| `revokeRemoteGrants` | `revoke_remote_grants`: each runtime removes both writers' records for the exact pair and retains both neighboring pairs. [Manual grant lifetime and the tracked-child exception](../../specs/server-remote-grant-storage.md#revocation). |
| `writePrivateJson` and file selection | Both writers produce Unix `0700` directories and `0600` files; the old open file still has its original contents after replacement. A failed native rename leaves the destination intact. No reads or migrations of the old aggregate; scratch files are not records. |

## Classified differences

- The pinned listing casts parsed JSON without projecting it. A foreign record can contain extra fields. The native listing exposes only the three metadata fields and omits raw file contents from parse errors, per the no-secrets requirement. Both runtimes emit identical valid records.
- Scratch names are not part of the final format. The native writer uses a fresh private sibling and removes it on write or rename failure. The pinned writer uses a PID suffix and can leave a scratch file on failure. Both replace the final file in one rename.
- The typed store does not reproduce wrong-typed JavaScript inputs, inherited object members, non-digest hash lookup arguments, Windows permission behavior, or incidental OS/Node error text for filesystem faults.

The storage oracle does not import the grant command, server, hub, or child runtime. The integration proofs for [grant commands](server-remote-grant-commands.md), [receiver authorization](server-command.md#approved-77cc3aa79--remote-grant-receiver), [child lifecycle](remote-child-session.md#grant-lifecycle-at-77cc3aa7991052cf2c65bff8a839d1aff8e12991), and [remote tool starts](remote-host.md#delta-77cc3aa79--held-grants-on-fresh-tool-starts) use this store without changing its formats.
