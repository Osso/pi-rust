# Capability signing

pi server signs short-lived, one-use capability tokens for tool processes of its sessions. niri (computer use), Browser (every daemon command) and Secrets Broker (every Enpass CLI command) verify a token with the pi server public key that the user pinned once. This replaces niri's `PI_COMPUTER_USE` environment gate and Browser's `/proc` picker check. User decisions 2026-12-15 (relayed by Maintenance): "when a session(agent) sends a request via pi server it knows the session sent it"; "pi server use its own to sign the capabilities"; verifiers trust the server key only, approve a pi server once and keep no per-session allowlist; session approval lives in pi server. Source: `crates/pi-coding-agent/src/cli/server_capability*.rs`. How it works: [wiki](../wiki/systems/capability-signing.md) (stub).

## What it must do

### Keys
- [ ] pi server has one Ed25519 signing key pair. Only Secrets Broker and pi server handle the private key. It must not reach a worker, a tool process, an environment variable, a capability reply or a log.
- [ ] Per-session keys are not part of the verifier contract. pi server knows the requesting session from its own process registry (see Identity) and names it inside the signed payload, so a per-session key adds no fact a verifier can check: both keys would be held by the same process. Verifiers keep no per-session state.
- [x] Key storage (user decision 2026-12-15): pi server requests its Ed25519 PKCS#8 key once at startup from Secrets Broker. The same record gives the same fingerprint after a restart. There is no key file or automatic key generation. If the broker or key is unavailable or invalid, pi server still starts. Fingerprint and signing requests return `unavailable` with an explicit error until the next successful startup. Tests: `broker_reloads_the_same_signing_key`, `unavailable_broker_fails_without_creating_a_key`, `missing_broker_keeps_capability_socket_available_with_explicit_errors`.
- [x] Before requesting the key, pi server disables process dumps (`PR_SET_DUMPABLE = 0`). If that fails it must not load the key. Workers start with normal dump settings after exec. Test: `signing_process_disables_dumps_but_exec_workers_do_not_inherit_it`.
- [ ] Secrets Broker permits only the direct service peer matching the configured UID, exact system unit `pi-server@<user>.service`, cgroup, current MainPID and installed executable path to obtain that service’s single 48-byte Ed25519 PKCS#8 v1 key through a sealed descriptor. Agent and Terminal grants cannot authorize this operation. The executable remains user-managed. This does not protect against its replacement by the same user.
- [ ] Rotation: the administrator replaces the service’s key record in Secrets Broker and restarts pi server. Verifiers must reject an unknown fingerprint until the user approves the new public key. Remove the old pin to stop accepting tokens under the old key.

### Public key and fingerprint
- [x] Fingerprint = `SHA256:` + unpadded standard base64 of SHA-256 over the 32 raw public key bytes (the OpenSSH format), for example `SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU`. Tests: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`.
- [x] `pi server key fingerprint` prints exactly two lines: the fingerprint, then `ed25519 <standard base64 public key> <host id>`. It asks the running pi server of the user and fails with exit 1 and a message on stderr when none answers. A human compares the first line with the fingerprint that Browser or niri shows before approving. Test: `server_capability::tests::cli_prints_the_fingerprint_lines_and_a_token`.
- [x] Wire: `{"type":"public_key"}` on the capability socket → `{"status":"ok","host":"<host id>","algorithm":"ed25519","publicKey":"<standard base64, 32 bytes>","fingerprint":"SHA256:…"}`. Test: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`.
- [ ] Pinning by trusted manual entry (the required path): the human copies both lines of `pi server key fingerprint` into the verifier's settings UI. The verifier checks that the line 2 key (32 bytes after base64 decoding) hashes to the line 1 fingerprint, then stores that key as pinned. It stores the public key and fingerprint itself. There is no public key file, because a tool can replace a file that the session user can write. Contract-owner decision 2026-12-15: Browser runs in a bwrap user namespace, and there reading `/proc/<host pid>/exe` fails with EACCES.
- [ ] Fetching over the socket is OPTIONAL. A verifier may get the key with `{"type":"public_key"}` on the capability socket of its own host. If it does, it checks the peer with `SO_PEERCRED` before it uses the reply: uid = the session user, `/proc/<pid>/exe` = the installed pi binary, argv `server` (the attestation rule in [session grants](session-grants.md)). Then it shows the fingerprint to the human for approval.

### Which server signs
- [ ] The pi server that signs is the one of the host where the requesting process runs: the server whose live worker (or recorded detached runner) is an ancestor of that process. A tool process on aso, including a `host=aso` tool call or a hub-dispatched child of a main session on agent-server, gets an aso token from the aso user's pi server. A tool process on agent-server gets an agent-server token. The payload `host` names the signer; a verifier on aso accepts only keys it pinned.

### Signing requests
- [x] Host tools use `$XDG_RUNTIME_DIR/pi/project-models/capability.sock`. Managed project tools reach the same Unix stream socket at `/opt/pi-project/models/capability.sock` through the existing directory mount. One JSON request line (≤ 4 KiB), one reply line, 2 s deadline. Test: `capability_cli_reaches_the_shared_filesystem_socket`.
- [x] A managed project peer must descend from a live registered project worker. Its `SO_PEERCRED` UID must match that worker’s project mapping. Use the worker session ID, name and local root, never a claimed session. Reject unknown UIDs and cross-project mismatches without a token. Each capability requires its own live flag. Test: `project_peer_must_own_the_attested_worker_and_hold_the_flag`.
- [x] Sign request: `{"type":"sign","verifier":"niri"|"browser"|"enpass"|"deploy","op":{"<key>":"<string>",…}}`. pi server identifies the requester only from `SO_PEERCRED` pid and that process's start time, with the attestation ancestry rule ([session grants](session-grants.md)): never from request fields or environment. Test: `server_capability::tests::unattested_or_archived_requester_gets_unknown_session`.
- [x] Verifier names and their capability: `niri` → `computer-use`; `browser` → `browser`. `browser` signs every Browser daemon command (user decision 2026-12-14, relayed by Browser; the picker capability is removed): `op` has exactly the keys `command`, `tab`, `instance`, `argument`, each a non-empty string (`tab` and `instance` may be the literal `none`), and `argument` is a 64-character lowercase hex SHA-256 of the command argument. `niri` needs non-empty `action`; other niri keys are allowed when their values are strings; they are signed and the verifier must check them. `enpass` → `enpass` (user request 2026-12-17, relayed by the Secrets Broker session): Secrets Broker verifies it for every Enpass CLI command; `op` has exactly the keys `command` (the non-empty subcommand) and `argument` (64-character lowercase hex SHA-256 of the argv). At most 16 keys. Test: `server_capability::tests::malformed_sign_requests_get_invalid_request`.
- [x] Approval (user decision 2026-12-15, "Separate browser flag"): `niri` (`computer-use`) is granted when the session's effective computer use flag is on ([computer use](computer-use.md)); `browser` is granted when the session's effective browser use flag is on ([browser use](browser-use.md)). Each flag gates only its own verifier. `enpass` has no session flag: any attested active session gets a token, because the token only names the session and operation; Secrets Broker verifies it and asks the human through its standard approval before it grants, denies unsigned requests and never approves automatically. Test: `server_capability::tests::enpass_signs_for_any_attested_active_session_without_a_session_flag`. Both use the same inheritance: the Desktop toggle (`set_computer_use`, `set_browser_use`), sub-agents at any depth, and for remote tool sessions and remote children the live flag of the originating session plus the explicit grant. The flag is read at each request. When it is off the reply is `not_allowed` with the message `Computer use is off for session <id>` or `Browser use is off for session <id>`. Test: `server_capability::tests::niri_follows_computer_use_and_browser_follows_browser_use`.
- [x] Reply: `{"status":"ok","token":"pcap1.…"}`, or `{"status":"error","code":"…","message":"…"}`. Codes: `invalid_request` (malformed JSON, unknown verifier, bad or missing op keys), `unknown_session` (the process is not attested to an active session of this server), `not_allowed` (the capability is off for the session; for a remote tool session that this host admitted without a remote grant, the message adds `this host has no remote grant for its origin <host>/<session id>`, test `server_capability::tests::remote_tool_session_without_a_remote_grant_names_the_missing_grant_and_its_origin`), `unavailable` (no signing key or control DB error). An error reply never contains a token. Tests: `server_capability::tests::malformed_sign_requests_get_invalid_request`, `server_capability::tests::niri_follows_computer_use_and_browser_follows_browser_use`, `server_capability::tests::unattested_or_archived_requester_gets_unknown_session`.
- [x] Tool path: `pi server capability sign --verifier <niri|browser|enpass|deploy> --op <key>=<value>…` (repeatable `--op`, value may contain `=`) sends the sign request and prints the token and a newline on stdout, exit 0. On an error reply it prints `pi server: <code>: <message>` on stderr, exit 1. The tool passes the token to its verifier; a token is never a key. Test: `server_capability::tests::cli_prints_the_fingerprint_lines_and_a_token`.

### Release Manager (`deploy`)

- [x] `verifier` and `capability` are `deploy`. Only a live managed project worker or its descendants may request a token. The server selects the unique project mapped to the socket peer UID and checks it against the registered worker. A path, environment variable or caller field cannot supply identity. An attested unmanaged session gets `not_allowed`. Only `type`, `verifier` and `op` are accepted in the request. Only deploy tokens add the top-level string `projectId` to the payload below.
- [x] Every operation requires nonempty string `action` and `hostId`. The table lists all additional required fields. No other fields are accepted. Digests are `sha256:` plus 64 lowercase hex digits over the exact immutable target manifest bytes, including artifact hashes for releases.

| Action | Additional fields |
|---|---|
| `app.publish`, `app.stage`, `app.activate`, `app.rollback` | `appId`, `releaseDigest` |
| `app.restart`, `app.stop`, `app.status`, `app.logs` | `appId` |
| `host.status` | None |
| `host.activate`, `host.rollback` | `configDigest` |
| `host.confirm` | `operationId` of the pending switch |

Release Manager checks the pinned signer and host, exact operation, manifest and current project/target/action policy. It consumes the nonce atomically at job admission under the verifier rules below. Signing does not authorize a deployment by itself. Tests: `deploy_signs_only_for_a_unique_managed_peer_and_rejects_claimed_identity`, `deploy_operation_accepts_only_the_fields_for_each_action`.

### Token
- [x] Format: `pcap1.<payload>.<signature>`, both parts unpadded base64url. `signature` = Ed25519 over the bytes `pi-capability-v1\n` (ASCII, 17 bytes, domain separation) followed by the exact payload bytes. Verifiers verify the bytes they received; they never re-serialize JSON. Test: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`.
- [x] Payload: one UTF-8 JSON object with exactly these fields: `v` (1), `host` (signer host id), `fingerprint` (signer key fingerprint), `verifier`, `capability`, `sessionId` (attested session id), `sessionName` (that session's display label), `rootRef` (`<host>/<session id>` of the session tree root), `op` (the signed operation, string values), `nonce` (16 random bytes, unpadded base64url), `issuedAtMs`, `expiresAtMs` (Unix ms; `expiresAtMs` = `issuedAtMs` + 60000). Tests: `server_capability::tests::signed_browser_token_names_the_attested_session_and_verifies_with_the_public_key`, `server_capability::tests::each_token_has_a_fresh_nonce`.

### Verifier rules (niri, Browser and Release Manager)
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
- `crates/pi-coding-agent/src/cli/server_capability_token.rs` (`tests`) — sealed broker key delivery, stable fingerprint and broker failure.

## Known gaps (current cycle)
- [ ] niri and Browser adopt the verifier rules and remove the `PI_COMPUTER_USE` and `/proc` checks (other projects).

## Out of scope
- Later: evaluate post-quantum signing separately. Browser and niri currently pin Ed25519 public keys.
- Per-session keys and verifier allowlists (user decision 2026-12-15).
