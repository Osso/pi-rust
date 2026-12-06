# Remote grant storage

The server, remote tool sender, and child factories share `crates/pi-coding-agent-storage/src/core/server_remote_grants.rs`. The CLI module re-exports this store. Each caller supplies Pi’s agent directory; the store reads and writes the `ca9ba92c4` format and does not authorize or dispatch requests.

## What it must do

### Files

- [x] Store each held session as `remote-grants/<sessionId>.json`, a JSON map from grantor host IDs to token strings. Updating one host preserves the others. Copying a nonempty map replaces the destination map; a missing or invalid source session is a no-op.
- [x] Mint a distinct token from 32 random bytes, encoded as unpadded base64url. Write one issued record at `remote-grants-issued/<lowercase SHA-256 of the UTF-8 token>.json`. The record contains only `hostId`, `sessionId`, and a UTC millisecond `createdAt`, in that order. Never store the plaintext token in an issued record.
- [x] Write UTF-8 JSON with two-space indentation, JavaScript property order, and one final line feed. On Unix, create private directories (`0700`) and files (`0600`); write to a temporary sibling and replace the destination in one rename.
- [x] List only issued metadata, in filename order, with no token, digest, or extra fields. A missing directory lists no grants. Ignore scratch files and the obsolete `remote-grants-issued.json` aggregate; do not read or migrate it. Parse errors must not echo record contents.

### Revocation

- [x] Rollback removes only the record for the supplied token. Pair revocation removes every issued record whose `hostId` and `sessionId` both match. Neither operation deletes held files or affects a different pair.
- [x] Do not add an expiry or an issuance-kind field. A manual grant ordinarily remains until revoked. [Tracked-child cleanup](agents-core-runtime.md#remote-child-grants-77cc3aa79) uses pair revocation, so it also removes manual grants for that same host and session.

## How it works

- [Current common-pin proof](../porting/repin-ca9ba92c4-proof.md)
- [Historical format proof at `77cc3aa79`](../porting/deltas/remote-grant-storage.json)
- [Export and branch traceability](../porting/traceability/server-remote-grants.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/server_remote_grants.rs` — shared file storage, lookup, listing, and revocation.

## Tests asserting this spec

- `crates/pi-coding-agent/src/cli/server_remote_grants/tests.rs` — `held_grants_round_trip_with_exact_bytes_and_atomic_replacement`, `held_path_validation_and_failed_replacement_leave_storage_intact`, `issued_grants_have_private_metadata_and_exact_token_revocation`, `pair_revocation_preserves_other_hosts_sessions_and_held_tokens`, and `issued_listing_ignores_legacy_and_scratch_files_and_hides_extra_fields` check persisted bytes, permissions, rename, metadata-only listing, token rollback, and pair revocation.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_list_and_revoke_exact_pairs` — exact pair revocation and safe metadata listing.

## Known gaps (current cycle)

None for the final on-disk formats. The [traceability record](../porting/traceability/server-remote-grants.md) classifies non-contract inputs and scratch-file behavior.

## Out of scope

The [server](server.md) and [agents-core](agents-core-runtime.md) specs cover authorization, grant commands, delivery, and child lifecycle. The live mixed-runtime round trips in the server spec exercise those integrations.
