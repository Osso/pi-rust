# `agent-server`: release `6bd0a4385`

Activated on December 5, 2026 (UTC) for `osso` and `allison`. It fixes two live failures that followed the [federation release](f35ffa1fe-deploy-proof.md):

- `031025152`: the built-in claude-bridge now finds the Claude Code executable in the user's installed bridge package (Allison: "Could not find Claude Code executable").
- `6bd0a4385`: [federation](../specs/server-federation.md) replies reach the peer user's other hosts (Allison could not reply to `osso@aso`).

| Check | Receipt |
| --- | --- |
| Installed executable | VERIFIED: `~/.local/bin/pi-rust` for `osso` and `allison` has SHA-256 `dcc9422b0589cc2cddb672a76cb06172a79b6903ff611c88b520e51a3a8da000`; both `pi-server` daemons were restarted on it. |
| Rollback | VERIFIED: `rollback-before-6bd0a4385` (SHA-256 `652bb09c…`, the `f35ffa1fe` binary). |
| Session restore | VERIFIED: osso 14 of 14 daemon-owned sessions back as `owner=server` after 14.4 s (`deploy-6bd0a4385.log`); allison `b04ecc19`, `1caa649e`, `01a133bd` back as `owner=server`. |
| Federation sockets | VERIFIED: `/run/pi-federation/{osso,allison}.sock` recreated, mode `0660`, group `pi-federation`. |
| claude-bridge | VERIFIED: with Allison's original `claude-bridge.json` (the `pathToClaudeCodeExecutable` workaround removed), `pi -p --model claude-bridge/claude-haiku-5-5` as allison replied `bridge-ok`. |
| Cross-host reply | VERIFIED: a throwaway allison session sent to `osso@aso` (unused session ID). The osso hub counters advanced `fed-in:allison@agent-server` to 2, then `relay-out:aso`, and the hub row was deleted on aso's ACK. aso (still on an older release) returned a not-running notice, which the hub dropped as non-federable (`pi-server` journal). The test session file was deleted. |

Evidence: `/var/tmp/osso/pi-server-bughunt-cutover/deploy-6bd0a4385.{py,log}`.

## remote-agent retired

User decision: every session is attached through `pi server`; there is no `remote-agent` unit anymore. A disposable experiment (VERIFIED, `/var/tmp/osso/dualwriter/`) showed that a `remote-agent` TUI (`pi --session <id>`) and the daemon worker each wrote their own branch of the same transcript. This was the ownership race in the federation release notes.

- All `remote-agent@*` units were disabled and stopped (`retire-remote-agent.{py,log}`). Daemon-owned sessions stayed `owner=server`; `b1aa5ca1` (creatures) was resumed in the daemon.
- `remote-agent` was uninstalled for both users: binary link, `~/.local/share/remote-agent`, `~/.local/state/remote-agent` and `remote-agent@.service` removed; user managers reloaded.

Open: aso runs an older release; until it is updated, aso queues not-running notices for federated senders, which agent-server drops and logs.

## Follow-up: single-writer guard `1bbb60665` and runner fix `5fe156f6e`

- `1bbb60665`: `pi --session` refuses a session that another live Pi process holds. Live check (VERIFIED): `pi --session f8484104-… -p hi` exited 1 with `Error: Session f8484104-… is already open in pi process 1799492. Attach to it through pi server instead.` (1799492 was that session's daemon worker.)
- Incident: `1bbb60665` was installed (SHA `e88889ad…`) without a daemon restart. Running workers then resolved `current_exe()` to `<path> (deleted)`, so every foreground Pyrun and detached Bash/Pyrun runner failed with "runner exited without producing a result" (reported by 623b7b8c, 01a11b35 and b9cc7a05).
- `5fe156f6e` fixes the root cause: runners and the Pyrun proxy launch the executable path captured at startup. Proof: `self_restart_exec_env::detached_runner_uses_startup_path_after_binary_replacement`, which fails without the fix.
- Installed for both users (SHA-256 `b78391bf261373649fe4c20eaceca119e7376ae6edccba86eca464e88eac258f`); both `pi-server` daemons restarted. osso 14/14 sessions restored in 8.2 s (`deploy-5fe156f6e.log`); allison 3/3. Fresh Pyrun, named Pyrun and Bash succeeded afterwards; the affected owners were notified.
- Review follow-up `ccce818ac`: the detached Pyrun runner and bwrap worker also use the startup path; in-memory startup (`--help --session-id`) skips the writer guard. Installed for both users (SHA-256 `4e17b7f2c43fe04038c7f9c757ab86472979aa1590a633d123b8ec9f950ce2af`) together with a daemon restart. osso 14/14 restored in 10.4 s (`deploy-ccce818ac.log`); allison 3/3. Pyrun and Bash checked after the restart. Future installs no longer break runners in sessions that keep running.
- `21a3a7e50`: the first runtime-mailbox registration error now stops startup, like frozen. This closes the race in which two writers started at the same time. Installed for both users without a daemon restart (SHA-256 prefix `12ca5ed37903`). Running workers (old image, shown as `(deleted)`) still launched Bash and Pyrun runners afterwards (VERIFIED), which confirms the `ccce818ac` fix in production. New and restarted sessions use the new binary.
- `04d14d172`: a live in-process child agent's transcript is also refused (Rust-only delta, approved). The full workspace gate at `56a3cbd6c` passed: 8659 passed, 190 skipped, 415 s. Installed for both users without a daemon restart.
- Incident (2026-12-05): the `04d14d172` install for allison omitted the stdin redirect and installed an empty `pi-rust` (SHA `e3b0c442…`). It was found from the printed hash and replaced within about a minute (SHA `0afd7f91…`; `pi --version` ran). No allison runner launched in that window (VERIFIED: no new detached-job directories). Running workers were not affected. Allison installs now go through `install-allison.sh`, which refuses an empty source and any hash mismatch.

## aso: release `04d14d172`

The user approved the deploy ("ok deploy"), and aso's lifecycle session 908c2bce ran it. The user also decided "Retire on aso too": `remote-agent@continuous-improvement` and `remote-agent@pi-desktop` were disabled. On aso, the user kept `ops-on-the-go` and its shared files. aso receipt (VERIFIED by aso): installed and running SHA-256 `2f9dd5ad21426e993f8a76e8e750265d0d3aefd0243388dd0b8e23df6803065d`; one restart (PID 3752360 → 60796); 5/5 server-owned sessions restored with matching paths and cwds; fresh Pyrun passed (6*7=42); fresh offline RPC Bash returned `aso-bash-ok`, exit 0. Restored sessions: 908c2bce, 01a24373, 01a22d4f, 01a1c6f8, 01a23d43. Final receipt `receipt.json` (SHA-256 `3dff0dce…`). `ops-on-the-go` stays enabled and active by the scoped aso answer; no transcript was removed. Evidence: `aso:/var/tmp/osso/aso-release-04d14d172/`. First cutover attempt stopped in preflight (rollback hard link across filesystems) before any change.
