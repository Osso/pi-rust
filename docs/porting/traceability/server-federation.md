# Rust-only server federation daemon

Contract: [Server federation](../../specs/server-federation.md). This is an approved Rust-only feature, not a frozen TypeScript module.

| Behavior | Rust mapping | Proof |
| --- | --- | --- |
| Optional merged server settings; no directory provisioning; normal server remains available on missing directory | `server_daemon::load_server_settings`, `server_federation::launch_configured_federation`, `server_daemon::bind_federation_listener` | Native daemon test `missing_directory_disables_federation_without_stopping_server` |
| Bind `<user>.sock` with mode `0660`, no shared umask mutation, stale socket handling, remove on shutdown | `server_daemon::bind_federation_listener`, shared inherited-fd bind worker with mask `0117`, `server_federation::run_federation` | `private_socket_creation_and_umask_restoration` verifies both socket types under three masks and no chmod after creation; `server_federation` daemon tests check mode, local setgid directory group inheritance without changing directory permissions, and shutdown removal. Stale handling shares the existing `remove_stale_socket` tests. |
| Same-host authenticated hello, allowlist, self/version/host rejection, 5-second deadline | `read_peer_user`, `accept_hello`, `authenticate_hello`, `dial_hello` | `receiver_allowlist_rejects_mail_and_hello`, `invalid_hello_is_rejected_and_idle_handshake_stops_on_shutdown` (idle hello timeout and cancellation); real different-UID credential and passwd-name check is a gap below. |
| Mail-only envelopes, fatal relay errors, no normal daemon dispatch | `run_link`, `receive_relay_frames` | `federation_link_closes_on_channel_or_server_command` checks closure and no mailbox or channel import; relay storage owns semantic mailbox and ACK filtering. |
| One dialer per same-host allowlist identity, bounded reconnect, relay writes, ACK and shutdown | `local_peers`, `dial_peer`, `run_link`, `start_link_relay`, `accept_peers` | `mutual_allowlists_deliver_and_ack_mail` starts sender before peer exists and checks receipt, exact sender identity and deletion on ACK. All real daemon tests stop and await the daemon; the idle-handshake test checks open connection shutdown. |

**Gap:** Native process tests run the two test identities under one UID (`PI_SERVER_USER`). They cannot exercise the other-UID `SO_PEERCRED`/passwd lookup path or prove cross-UID group access with a provisioned `root:pi-federation` directory. No privileged host setup was performed.
