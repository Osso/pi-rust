# Capability signing

pi server signs short-lived, one-use capability tokens for tool processes of its sessions. niri (computer use) and Browser (every daemon command) verify a token with the pi server public key that the user pinned once. This replaces niri's `PI_COMPUTER_USE` environment gate and Browser's `/proc` picker check. User decisions 2026-12-15 (relayed by Maintenance): "when a session(agent) sends a request via pi server it knows the session sent it"; "pi server use its own to sign the capabilities"; verifiers trust the server key only, approve a pi server once and keep no per-session allowlist; session approval lives in pi server. Source: `crates/pi-coding-agent/src/cli/server_capability*.rs`. How it works: [wiki](../wiki/systems/capability-signing.md) (stub).

## What it must do

### Keys
- [ ] pi server has one Ed25519 signing key pair. The private key never leaves the pi server process: it is never given to a worker, a tool process, an environment variable, a reply or a log.
- [ ] Per-session keys are not part of the verifier contract. pi server knows the requesting session from its own process registry (see Identity) and names it inside the signed payload, so a per-session key adds no fact a verifier can check: both keys would be held by the same process. Verifiers keep no per-session state.
- [x] Key storage (user decision 2026-12-15): file `capability-signing.key` in the Pi state root (`~/.local/state/pi/` of the server user's real home, outside any project sandbox bind). It contains a PKCS#8 v1 Ed25519 document with mode 0600, and the server creates it with mode 0600 (directory 0700) when it is missing. The key survives restarts, so the fingerprint stays stable. A file that is not a regular file, does not have mode exactly 0600 or does not parse fails capability signing with an explicit error on stderr. pi server never replaces or regenerates over an existing file. Storage is one source (`CapabilityKey::load`), and the wire contract does not depend on it. **Accepted risk until the Secrets Broker phase:** an unsandboxed tool process runs as the same uid, so it can read this file and forge tokens. Tests: `server_capability_token::tests::key_file_is_created_0600_and_reloads_with_the_same_fingerprint`, `server_capability_token::tests::corrupt_or_exposed_key_file_fails_and_is_kept`.
- [ ] Rotation: the user deletes the key file and restarts pi server, which creates a new key. Old tokens then fail verification. A verifier shows an unknown fingerprint to the user for a new approval; it never trusts it on its own.

### Public key and fingerprint
- [x] Fingerprint = `SHA256:` + unpadded standard base64 of SHA-256 over the 32 raw public key bytes (the OpenSSH format), for example `SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU`. Tests: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`.
- [x] `pi server key fingerprint` prints exactly two lines: the fingerprint, then `ed25519 <standard base64 public key> <host id>`. It asks the running pi server of the user and fails with exit 1 and a message on stderr when none answers. A human compares the first line with the fingerprint that Browser or niri shows before approving. Test: `server_capability::tests::cli_prints_the_fingerprint_lines_and_a_token`.
- [x] Wire: `{"type":"public_key"}` on the capability socket → `{"status":"ok","host":"<host id>","algorithm":"ed25519","publicKey":"<standard base64, 32 bytes>","fingerprint":"SHA256:…"}`. Test: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`.
- [ ] Pinning by trusted manual entry (the required path): the human copies both lines of `pi server key fingerprint` into the verifier's settings UI. The verifier checks that the line 2 key (32 bytes after base64 decoding) hashes to the line 1 fingerprint, then stores that key as pinned. It stores the public key and fingerprint itself. There is no public key file, because a tool can replace a file that the session user can write. Contract-owner decision 2026-12-15: Browser runs in a bwrap user namespace, and there reading `/proc/<host pid>/exe` fails with EACCES.
- [ ] Fetching over the socket is OPTIONAL. A verifier may get the key with `{"type":"public_key"}` on the capability socket of its own host. If it does, it checks the peer with `SO_PEERCRED` before it uses the reply: uid = the session user, `/proc/<pid>/exe` = the installed pi binary, argv `server` (the attestation rule in [session grants](session-grants.md)). Then it shows the fingerprint to the human for approval.

### Which server signs
- [ ] The pi server that signs is the one of the host where the requesting process runs: the server whose live worker (or recorded detached runner) is an ancestor of that process. A tool process on aso, including a `host=aso` tool call or a hub-dispatched child of a main session on agent-server, gets an aso token from the aso user's pi server. A tool process on agent-server gets an agent-server token. The payload `host` names the signer; a verifier on aso accepts only keys it pinned.

### Signing requests
- [ ] Capability socket: abstract Unix stream socket `@pi-capability-<uid>` (uid of the pi server user). One JSON request line (≤ 4 KiB), one reply line, 2 s deadline. A peer whose `SO_PEERCRED` uid is not the server's uid is closed without a reply.
- [x] Sign request: `{"type":"sign","verifier":"niri"|"browser","op":{"<key>":"<string>",…}}`. pi server identifies the requester only from `SO_PEERCRED` pid and that process's start time, with the attestation ancestry rule ([session grants](session-grants.md)): never from request fields or environment. Test: `server_capability::tests::unattested_or_archived_requester_gets_unknown_session`.
- [x] Verifier names and their capability: `niri` → `computer-use`; `browser` → `browser`. `browser` signs every Browser daemon command (user decision 2026-12-14, relayed by Browser; the picker capability is removed): `op` has exactly the keys `command`, `tab`, `instance`, `argument`, each a non-empty string (`tab` and `instance` may be the literal `none`), and `argument` is a 64-character lowercase hex SHA-256 of the command argument. `niri` needs non-empty `action`; other niri keys are allowed when their values are strings; they are signed and the verifier must check them. At most 16 keys. Test: `server_capability::tests::malformed_sign_requests_get_invalid_request`.
- [x] Approval (user decision 2026-12-15, "Separate browser flag"): `niri` (`computer-use`) is granted when the session's effective computer use flag is on ([computer use](computer-use.md)); `browser` is granted when the session's effective browser use flag is on ([browser use](browser-use.md)). Each flag gates only its own verifier. Both use the same inheritance: the Desktop toggle (`set_computer_use`, `set_browser_use`), sub-agents at any depth, and for remote tool sessions and remote children the live flag of the originating session plus the explicit grant. The flag is read at each request. When it is off the reply is `not_allowed` with the message `Computer use is off for session <id>` or `Browser use is off for session <id>`. Test: `server_capability::tests::niri_follows_computer_use_and_browser_follows_browser_use`.
- [x] Reply: `{"status":"ok","token":"pcap1.…"}`, or `{"status":"error","code":"…","message":"…"}`. Codes: `invalid_request` (malformed JSON, unknown verifier, bad or missing op keys), `unknown_session` (the process is not attested to an active session of this server), `not_allowed` (the capability is off for the session), `unavailable` (no signing key or control DB error). An error reply never contains a token. Tests: `server_capability::tests::malformed_sign_requests_get_invalid_request`, `server_capability::tests::niri_follows_computer_use_and_browser_follows_browser_use`, `server_capability::tests::unattested_or_archived_requester_gets_unknown_session`.
- [x] Tool path: `pi server capability sign --verifier <niri|browser> --op <key>=<value>…` (repeatable `--op`, value may contain `=`) sends the sign request and prints the token and a newline on stdout, exit 0. On an error reply it prints `pi server: <code>: <message>` on stderr, exit 1. The tool passes the token to niri or Browser; a token is never a key. Test: `server_capability::tests::cli_prints_the_fingerprint_lines_and_a_token`.

### Token
- [x] Format: `pcap1.<payload>.<signature>`, both parts unpadded base64url. `signature` = Ed25519 over the bytes `pi-capability-v1\n` (ASCII, 17 bytes, domain separation) followed by the exact payload bytes. Verifiers verify the bytes they received; they never re-serialize JSON. Test: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`.
- [x] Payload: one UTF-8 JSON object with exactly these fields: `v` (1), `host` (signer host id), `fingerprint` (signer key fingerprint), `verifier`, `capability`, `sessionId` (attested session id), `sessionName` (that session's display label), `rootRef` (`<host>/<session id>` of the session tree root), `op` (the signed operation, string values), `nonce` (16 random bytes, unpadded base64url), `issuedAtMs`, `expiresAtMs` (Unix ms; `expiresAtMs` = `issuedAtMs` + 60000). Tests: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`, `server_capability::tests::each_token_has_a_fresh_nonce`.

### Verifier rules (niri and Browser)
- [ ] Accept a token only when all hold: prefix `pcap1`; the signature verifies with a pinned key whose fingerprint equals the payload `fingerprint`; `v` = 1; `verifier` = its own name; `capability` matches it; `op` equals the operation it is about to perform key for key (no missing or extra keys); `issuedAtMs` − 5000 ≤ now ≤ `expiresAtMs` and `expiresAtMs` − `issuedAtMs` ≤ 60000; `issuedAtMs` ≥ the verifier's own start time; `nonce` not seen.
- [ ] One use is enforced by the verifier: it keeps every accepted nonce in a seen set until that token's `expiresAtMs`, and rejects a token whose nonce is in the set. The start-time rule covers a verifier restart, which empties the set. pi server does not track tokens after it signs them.
- [ ] A rejected token gives an explicit error that names the failed rule; the operation does not run.

## How it works
- [docs/wiki/systems/capability-signing.md](../wiki/systems/capability-signing.md) (stub)

## Implementation inventory
- `crates/pi-coding-agent/src/cli/server_capability.rs` — socket, requester identification, approval, signing.
- `crates/pi-coding-agent/src/cli/server_capability_token.rs` — key source, fingerprint, token encoding.
- `crates/pi-coding-agent/src/cli/server_capability_cli.rs` — `pi server key fingerprint` and `pi server capability sign`.

## Tests asserting this spec
- `crates/pi-coding-agent/src/cli/server_capability/tests.rs` — socket, attestation, approval, token layout and signature, CLI.
- `crates/pi-coding-agent/src/cli/server_capability_token.rs` (`tests`) — key file creation, reload and refusal.

## Known gaps (current cycle)
- [ ] Follow-up phase: move the signing key into Secrets Broker once pi server can read secrets at startup. That closes the same-uid read risk of the key file.
- [ ] Tools in a bwrap sandbox with a private network namespace cannot reach the abstract socket.
- [ ] niri and Browser adopt the verifier rules and remove the `PI_COMPUTER_USE` and `/proc` checks (other projects).

## Out of scope
- Per-session keys and verifier allowlists (user decision 2026-12-15).
