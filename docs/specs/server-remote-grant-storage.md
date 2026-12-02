# Remote grant storage

The standalone grant store in `crates/pi-coding-agent/src/cli/server_remote_grants.rs` reads and writes the final TypeScript format at `77cc3aa79`. The caller supplies Pi's agent directory. Storage does not authorize or dispatch a request.

## What it must do

### Files

- [x] Store each held session as `remote-grants/<sessionId>.json`, a JSON map from grantor host IDs to token strings. Updating one host preserves the others. Copying a nonempty map replaces the destination map; a missing or invalid source session is a no-op.
- [x] Mint a distinct token from 32 random bytes, encoded as unpadded base64url. Write one issued record at `remote-grants-issued/<lowercase SHA-256 of the UTF-8 token>.json`. The record contains only `hostId`, `sessionId`, and a UTC millisecond `createdAt`, in that order. Never store the plaintext token in an issued record.
- [x] Write UTF-8 JSON with two-space indentation, JavaScript property order, and one final line feed. On Unix, create private directories (`0700`) and files (`0600`); write to a temporary sibling and replace the destination in one rename.
- [x] List only issued metadata, in filename order, with no token, digest, or extra fields. A missing directory lists no grants. Ignore scratch files and the obsolete `remote-grants-issued.json` aggregate; do not read or migrate it. Parse errors must not echo record contents.

### Revocation

- [x] Rollback removes only the record for the supplied token. Pair revocation removes every issued record whose `hostId` and `sessionId` both match. Neither operation deletes held files or affects a different pair.
- [x] Do not add an expiry or an issuance-kind field. A manual grant ordinarily remains until revoked. **Exception:** when later tracked-child cleanup uses pair revocation, it also removes any manual grant for that same host and session. The storage slice does not wire or run that cleanup.

## How it works

- [Source lock and storage proof](../porting/deltas/remote-grant-storage.json)
- [Export and branch traceability](../porting/traceability/server-remote-grants.md)

## Implementation inventory

- `crates/pi-coding-agent/src/cli/server_remote_grants.rs` — local storage, lookup, listing, and revocation.

## Tests asserting this spec

- `crates/pi-coding-agent/src/cli/server_remote_grants/tests.rs` and `oracle/remote-grant-storage-oracle.mts` — reciprocal file reads, exact bytes, permission and rename checks, safe listing, and both kinds of revocation.

## Known gaps (current cycle)

None for the final on-disk formats. The [traceability record](../porting/traceability/server-remote-grants.md) classifies non-contract inputs and scratch-file behavior.

## Out of scope

Network and remote execution, authorization policy, admin commands, grant delivery, child dispatch and lifecycle integration. The existing refusal path is unchanged.
