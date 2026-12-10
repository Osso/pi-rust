# Session grants

Session grants let one approval of a Secrets Broker scope (for example `mysql-gc:prod`) or of a network destination cover a whole pi session tree until the session is archived or revoked. User decisions 2026-12-09: pi server attests sessions; a grant lasts until archive or revoke; it covers the root session and all descendants (local and hub-dispatched sub-agents, `host=aso` tool calls); network grants use a picker (default `host:port`, widen to all ports, local network or all networks).

## Current state (VERIFIED 2026-12-09, aso)

- The broker keys grants by process. It climbs from the requester to the outermost `pi` (comm) ancestor, which is `pi server`, so one approval covers every session under that server until it exits. Grants are memory-only.
- appfw keys allow rules by executable (+ port; any host for 80/443) and stores them permanently in `~/.config/appfw/rules.d/user.toml`.
- `PI_SESSION_ID`/`PI_TOOL` are environment labels. A process can forge them; config-guard and appfw show them only.
- session-dialog has no clickable controls: Enter = allow, Esc = deny, with a countdown.
- Local sub-agents run inside their parent's worker process. A hub-dispatched child gets only its direct parent (`--subagent-of pi-host://<host>/<session>/<agent>`), not the root.

## Requirements

### Identity (pi-rust)
- [x] Each session records its root session reference `<host>/<session id>`: itself for a main session; the dispatcher's root for a hub-dispatched child (carried in the dispatch request as an optional `rootRef` field; an older sender without it falls back to the direct parent); the caller's root for the remote worker that runs its `host=<machine>` tool calls (`start_session` with `toolSession` carries `rootRef`; live finding 2026-12-09: before this, a `host=aso` tool attested as its own aso session). Stored in the control DB with an additive migration. Tests: `session_control_db::session_root_reference_survives_metadata_refresh_and_archive`, `session_attestation::dispatch_root_is_persisted_across_two_generations_and_legacy_sender`, `remote_child_grants::remote_child_grants_follow_exact_delivery_and_revocation_lifecycle`, `session_attestation::tool_session_records_the_caller_root`, `tool_session_grants::native_gap_remote_tool_sender_grant_only_on_fresh_start`.
- [x] `pi server` answers attestation requests on a dedicated socket: given `pid` + process start time, return `{session id, root session ref, session label, state}` when the pid is a live worker of this server, a detached runner recorded for one of its sessions, or a descendant of either; otherwise `unknown`. State is `active`, `archived` or `deleted`. The reply never depends on the requester's environment. Tests: `server_attest::tests::attestation_listener_checks_live_processes_and_untrusted_frames`, `server_attest::tests::detached_runner_and_its_descendant_are_attested_without_a_live_worker`.
- [x] Attestation clients verify the server through `SO_PEERCRED`: uid of the session user, `/proc/<pid>/exe` equal to the installed pi binary, argv `server`. Broker: `verified_pi_server` before the request and after the reply (secrets-broker `src/attestation.rs:83-90,167-195`); `pi_binary` must be the path `/proc/<pid>/exe` reports (`~/.local/bin/pi-rust`, not the libexec symlink).
- [x] Wire: abstract Unix stream socket `@pi-attest-<uid>` (the broker user cannot reach `$XDG_RUNTIME_DIR/pi`). One JSON request line `{"pid":<u32>,"startTime":<u64 clock ticks, /proc/<pid>/stat field 22>}`, one reply line `{"status":"known","sessionId":"…","rootRef":"<host>/<session id>","label":"…","state":"active|archived|deleted"}` or `{"status":"unknown"}`; a second request form `{"rootRef":"…"}` returns `{"state":…}` for grant re-checks. For a root on another host (a hub-dispatched tree) the state comes from this host's sessions of that tree: `active` while one is not archived, `archived` when all are, `deleted` when there are none (test `session_control_db::foreign_root_state_follows_the_local_sessions_of_the_tree`). Malformed or oversized requests return `{"status":"error"}`. Bounded: 4 KiB request, 2 s timeout. Test: `server_attest::tests::attestation_listener_checks_live_processes_and_untrusted_frames`.

### Approval in Pi Desktop (user decision 2026-12-10)
- [ ] For a requester attested as a pi session, the broker's approval prompt is shown in Pi Desktop (wherever it runs, e.g. the travel laptop through the hub), not on aso's screen. The user's words: "pi desktop shows the approval dialog".
- [ ] The prompt travels through pi server: the broker sends it to the verified local pi server, which publishes it to connected Pi Desktop clients and returns the answer (allow once / allow for this pi session / deny).
- [ ] Trust: any client of pi server may answer. The user accepts this until sandboxes are active, which then stop agents from reaching the pi server socket ("it's all security theatre till we activate the sandboxes").
- [ ] Superseded: the cross-host broker relay (unlock/browser fill over the hub) is dropped; agents on agent-server use `host=aso` tools, which attest as their root session.

### Secrets Broker (secrets-broker, authd, session-dialog)
- [x] When the requester descends from a pi process, the broker asks pi server for attestation. A known session makes the principal `PiSession{root ref}`; `unknown` keeps today's process principal (secrets-broker `src/caller.rs:119-125`, `src/attestation.rs:197-221`).
- [x] The approval dialog offers: allow once (today's process grant), allow for this pi session (labelled with the session name and root ref), deny. Live check on aso 2026-12-09: the user ran the requested test (session choice, repeat run, /grants list and revoke) and reported "it works".
- [x] Session grants are persisted by the broker (state file, mode 0600, owner secrets-broker) keyed by root ref and scope, and survive broker, pi server and worker restarts (secrets-broker `src/session_grants.rs:13-54,138-150`).
- [x] A session grant is removed when pi reports the root `archived` or `deleted`, or on revoke. The broker re-checks the root state before using a grant (`revalidate_session_or_expire`, secrets-broker `src/engine/sessions.rs:41-54`; there is no periodic sweep).
- [x] New broker operations for pi server (verified as above): list session grants for a root, revoke one or all (secrets-broker `src/daemon.rs:150-168`). Any verified pi server may name any root; acceptable for this single-user host.

### Network (appfw, session-dialog)
- [ ] appfw asks pi server for attestation of the connecting process (same rule as the broker).
- [ ] The network dialog is a picker. Defaults: destination `host:port` and lifetime "this pi session" when the process is attested, else "always". Keys widen the destination: port → all ports; address → local network (the subnet of the outgoing interface) → all networks. Lifetimes: once, this pi session, always.
- [ ] Session rules are stored by appfw outside `user.toml`, keyed by root ref, and are removed on archive, delete or revoke. "Always" keeps today's permanent per-executable rule.
- [ ] appfw gets a control socket for pi server: list and revoke session rules.

### pi-rust user surface
- [x] `/grants` lists the session tree's broker and network grants and revokes one, all of a source, or all grants on the current host. It uses the shared extension selector in TUI and RPC; standalone sessions report that pi server is required. An absent daemon is shown as not available. Tests: `server_session_grants_resolves_child_root_and_routes_list_revoke_unavailable`, `network_lists_and_revokes_exact_root_and_rule`, `grants_command_lists_sources_and_revokes_selected_scope`, `grants_command_revokes_all_sources`.
- [x] Archive and delete revoke the session's grants (broker and appfw) before the records are removed, only for the local root of the tree. Revocation is best effort; an absent daemon is logged. Test: `archive_idle_archive_and_delete_revoke_only_roots_before_removal`.

Server JSONL request: `{"type":"session_grants","id":"request-id","sessionId":"session-id","action":"list|revoke","source":"broker|network"}`. Revoke one broker scope with `scope`, or one network rule with `ruleId` (`id` is reserved for request correlation). Omit the selector to revoke all of that source. Successful data has `status: "ok"` and `grants`, `rules`, `scopes`, or `removed` depending on the operation; absent daemon data has `status: "unavailable"`. The server resolves the root reference from metadata and owns the daemon connection.

## Open points
- A same-user process could bind the attestation socket name first; clients reject it by the peer check, so attestation fails closed (falls back to per-process grants).

## Cross-host (agent-server)

agent-server has no broker, authd, appfw or session-dialog. User decision 2026-12-09: the broker stays on aso and agent-server tools reach it through the pi hub link; no daemons are installed on agent-server.

- [ ] agent-server pi server serves a local broker relay socket that speaks the broker client protocol. It identifies the caller from `SO_PEERCRED` and its own attestation (session, root ref); a caller-supplied root ref is ignored. An unattested caller is refused.
- [ ] The request goes to aso's pi server over the hub link (`hostId` of the broker host from settings) with its own deadline. aso's pi server, a verified broker peer, sends a relayed operation carrying the remote host, root ref, session label, consumer executable path and the inner request. aso accepts only root refs whose host is the linked agent-server.
- [ ] The broker treats a relayed request as `PiSession{root ref}` asserted by the verified pi server, checks the scope consumer path against the claimed executable, never auto-approves it, and shows host, root ref, session label and consumer in the dialog. Audit records the remote identity.
- [ ] Relayed operations are unlock and browser fill only (user decision 2026-12-09). MySQL and SimpleFIN descriptor operations are refused for relayed callers with a clear error; secrets never cross the hub link.
- [ ] The dialog for a relayed request offers "allow for this pi session" or "deny" only; there is no "allow once" (user decision 2026-12-09).
- Consumers on agent-server find the relay through the client's default socket path or an environment override; bwrap sandboxes need the socket bound in.
