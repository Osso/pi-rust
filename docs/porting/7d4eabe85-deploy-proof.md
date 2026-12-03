# `osso` on `agent-server` and `aso`: release `7d4eabe85`

Verified 2026-12-03. Source `7d4eabe8542a1b23709d3ed8a01b91b020fc913d`. It follows the [`acddd2083` agent-server](agent-server-acddd2083-proof.md) and [`acddd2083` aso](aso-acddd2083-proof.md) deployments and adds:

- Pyrun bridge: obsolete requests from a terminal job with matching ownership are consumed; foreign or stale requests still fail (`392dff505`).
- `search_parent_session_history` streams the parent transcript in two passes instead of loading it (`358a2977d`).
- Retired extension runners no longer emit errors or `tool_result` events (`e40e30ba3`).
- Daemon restore runs up to four sessions concurrently, and default workers use the executable path recorded at daemon start (`c4532958c`, `a695033b3`).

| Check | Observed result |
| --- | --- |
| agent-server release | `~/.local/bin/pi-rust` SHA-256 `5d69a36ae072415038b6da3362a85811ab131acdb386fcd575101486fcfdac71`. Rollback hardlink `rollback-before-7d4eabe85` (`3e2917e70f99eca105b97e8e9b1021b083281bc263eca65c0ee74fa0c75ea934`). |
| agent-server sessions | Install and restart ran in one `systemd-run --user` unit. Daemon PID `1872863`, `NRestarts=0`. All seven manifest sessions had workers after 14.5 s and passed observer attach / `get_state` / detach after 60.2 s (previous release: 180 s and 187 s). Log: `/var/tmp/osso/pi-server-bughunt-cutover/deploy-restart-7d4eabe85.log`. |
| agent-server follow-up | The stale bridge request row was gone. The decomp session had no new "stale or foreign" errors, and its worker stayed near 241 MB RSS. |
| aso release | Deployed by the host owner in two steps: `358a2977d`, then `7d4eabe85`, with `358a2977d` retained for rollback. SHA-256 `c05253840808ae7e9fcce50325072a5bcdadc2e5009f2a0dfb1b4c1df315cabf`, daemon PID `1715475`. All four baseline sessions kept UUID, cwd and transcript, and passed observer attach / `get_state` / detach. `/fast` returned `ultra`. Desktop PID unchanged. Receipt: `/var/tmp/osso/pi-server-bughunt-cutover/aso-rust-7d4eabe85-receipt.json` (SHA-256 `48947070b4a4e5002fff0c41f06ce9fb11e5a23aa5cd25eaad540537dd2c2c7a`). |
| Workspace | Formatting, source inventory and strict Clippy passed at merge. `cargo nextest run --workspace --all-targets --no-fail-fast`: 8,587 passed, 19 failed, 189 skipped. The run's unit had a `PATH` without `~/.local/bin`, so `pyrun-jsonl` was missing. With the normal login environment, the 19 failed tests passed. Logs: `target/nextest-7d4eabe85{,-rerun}.log`. |

Remote tool execution stayed disabled on both hosts. Allison was outside this deployment.
