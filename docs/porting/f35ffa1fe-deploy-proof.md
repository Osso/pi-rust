# `agent-server`: federation release `f35ffa1fe`

Activated on December 5, 2026 (UTC), on the user's order ("Now"). It enables [server federation](../specs/server-federation.md) between `osso` and `allison`.

| Check | Receipt |
| --- | --- |
| Installed executable | VERIFIED: `~/.local/bin/pi-rust` for `osso` and `allison` has SHA-256 `652bb09c7975ebeda973ce1bab859f8d7e357bd3d9b46a127a6469b993c49856`; both `pi-server` daemons run it. |
| Rollback | VERIFIED: `rollback-before-f35ffa1fe`, SHA-256 `17b60fb6…5845` (the [`5eb96a640`](5eb96a640-deploy-proof.md) binary); settings backups `{osso,allison}-settings-before-federation.json`. |
| Host setup | VERIFIED: group `pi-federation` (gid 952: osso, allison); `/etc/tmpfiles.d/pi-federation.conf` creates `/run/pi-federation` as `root:pi-federation` mode `3770`. Both daemons carry gid 952 after the `user@1000`/`user@1001` restart. |
| Settings | VERIFIED: `server.federation.allow` is `["allison@agent-server"]` for osso and `["osso@agent-server"]` for allison. |
| Federation link | VERIFIED: `/run/pi-federation/{osso,allison}.sock` (`0660`, group `pi-federation`); `ss` showed an established connection to each socket. |
| Live delivery | VERIFIED: `send_agent_message` from osso session `f8484104` with `toHost:"allison@agent-server"` reached allison session `b04ecc19`. Its transcript shows sender `osso@agent-server` and message ID `federated:osso@agent-server:1`. |
| Allison sessions | VERIFIED: `b04ecc19`, `1caa649e` and `01a133bd` restored under the new daemon (PID `1626339`, `NRestarts=0`). |

All evidence is in `/var/tmp/osso/pi-server-bughunt-cutover/`: `baseline-federation-f35ffa1fe.json`, `repath-f35ffa1fe.{py,log}` and `rehome-f35ffa1fe.{py,log}`.

## Incidents during activation

- **PATH lost.** The user-manager restart reset osso's service PATH to `/usr/local/bin:/usr/bin`. Pi registers Pyrun only when `pyrun-jsonl` is on PATH, so `pyrun_eval` disappeared from osso sessions. Fix: `~/.config/environment.d/10-local-bin.conf` (allison already had one), `systemctl --user set-environment`, then a `pi-server` restart. All daemon workers now carry `~/.local/bin`.
- **Ownership race.** At each restart, `remote-agent@*` clients running `pi --session <id>` opened their sessions locally before the daemon could restore them. The daemon then logged `not reopening session …: it has a live writer` and dropped the ownership record. Affected sessions: `623b7b8c`, `40fcbe4f` (user-manager restart), and `f8484104`, `b1aa5ca1` (`pi-server` restart). The first three were handed back to the daemon by stopping the unit, running `start_session` with `resumeSessionId`, and restarting the unit. aso verified that `f8484104`'s transcript bytes match. `b1aa5ca1` waits for its owner. The permanent fix is open.
- **Transient units stopped.** The user-manager restart stopped every osso user unit, including transient `systemd-run` jobs of other sessions. Their owners restarted them.
