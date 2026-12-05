# `agent-server` / `osso` + `allison`: federation release `f35ffa1fe`

Activated December 5, 2026 02:25 UTC (user approval "Now", 2026-12-04). Release `f35ffa1fe0d2025d3a6d34024665ec23aeca287e` follows [`5eb96a640`](5eb96a640-deploy-proof.md). It adds [server federation](../specs/server-federation.md), tool-worker owner liveness, and the test-suite fixes from December 4.

| Check | Receipt |
| --- | --- |
| Gate | VERIFIED: complete workspace nextest run at `53a433650` (8,653 passed, 190 skipped, 422.6 s). `f35ffa1fe` adds only a behavior-neutral extraction in `server_daemon.rs`; its 4 owner tests and `pi-coding-agent` Clippy `-D warnings` passed. |
| Installed executables | VERIFIED: `/home/osso/.local/bin/pi-rust` and `/home/allison/.local/bin/pi-rust` SHA-256 `652bb09c7975ebeda973ce1bab859f8d7e357bd3d9b46a127a6469b993c49856`; both `pi-server` daemons run that executable. |
| Host setup | VERIFIED: group `pi-federation` (gid 952: `osso`, `allison`); `/etc/tmpfiles.d/pi-federation.conf` creates `/run/pi-federation` `root:pi-federation` mode `3770`. `user@1000` and `user@1001` were restarted once by the root transient unit `pi-federation-restart`; both daemons now carry group 952. |
| Settings | VERIFIED: osso `server.federation.allow = ["allison@agent-server"]`; allison `server.federation.allow = ["osso@agent-server"]`. Backups: `{osso,allison}-settings-before-federation.json`. |
| Sockets | VERIFIED: `/run/pi-federation/osso.sock` and `allison.sock`, both `srw-rw----` with group `pi-federation`. |
| Live cross-UID delivery | VERIFIED: a mail to a nonexistent Allison session arrived in her control DB as `federated:osso@agent-server:2`, `kind:"message"`, `senderHost:"osso@agent-server"`; osso's outbound row was acknowledged and deleted (`fed-out:allison@agent-server` = `fed-in:osso@agent-server` = 2). The probe row was then removed. An earlier test message (`federated:osso@agent-server:1`) reached Allison's live session `b04ecc19` with header `host: osso@agent-server`; her agent took one turn and replied "No action taken." |
| Sessions | VERIFIED: Allison's 3 sessions (`b04ecc19`, `1caa649e`, `01a133bd`) were reopened by her daemon. osso's daemon reopened 4 of 6 saved sessions plus one new one; `623b7b8c` and `40fcbe4f` were skipped with "it has a live writer" because `remote-agent@wow-retail-decompile.service` and the wow-ui-sim remote-agent started standalone `pi --session` writers for them first (PIDs 1627583, 1627582). Both sessions are live, outside the daemon. |
| Rollback | `/var/tmp/osso/pi-server-bughunt-cutover/rollback-before-f35ffa1fe` (SHA-256 `17b60fb6…5845`, the `5eb96a640` binary); worker baseline `baseline-federation-f35ffa1fe.json`. |

## Known limits

- Different-UID handshake is proven live only for the osso ↔ allison pair on this host; cross-host `user@host` federation (through the hub) is covered by tests, not live.
- remote-agent units race the daemon's session restore after a user-manager restart. This is pre-existing startup ordering, not a federation change.
