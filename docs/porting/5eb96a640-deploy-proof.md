# `agent-server` / `osso`: Vertex release `5eb96a640`

Activated on December 4, 2026 (UTC). Release `5eb96a640dee9c06dc881935077983ca247392ee` follows [`1137c46a0`](1137c46a0-deploy-proof.md) and changes Gemini 4 thinking options on Vertex.

| Check | Receipt |
| --- | --- |
| Installed executable | VERIFIED: `/home/osso/.local/bin/pi-rust` SHA-256 `17b60fb696e1ca6cacc7f3ade4bd9ef0bae3477ada968ebac98593b34f0f5845`. The running daemon's executable inode matched the installed file. |
| Daemon and sessions | VERIFIED: `pi-server.service` was active and running, with PID `1241259` and `NRestarts=0`. The activation log records seven restored sessions and successful observer attach / `get_state` / detach checks for all seven. |
| Rollback | VERIFIED: `rollback-before-5eb96a640` has SHA-256 `2eb15dfc8e920df802ed9cb8e26a682d0b21a6e05a14a4436327dec3126dac70`, the installed hash in the [`1137c46a0` receipt](1137c46a0-deploy-proof.md). |
| Post-install wire smoke | VERIFIED: A sandboxed copy with the installed SHA-256 sent `thinkingLevel: LOW` for `off`, `minimal`, and `low`; `MEDIUM` for `medium`; and `HIGH` for `high`. The local `gemini-4-neon` fixture recorded no `thinkingBudget` or `MINIMAL` value. This checks the CLI request bytes, not live Vertex on `agent-server`. |

Activation, baseline, rollback, and post-install wire evidence are in `/var/tmp/osso/pi-server-bughunt-cutover/`: `activate-5eb96a640.log`, `baseline-5eb96a640.json`, `rollback-before-5eb96a640`, and `5eb96a640-post-install-wire-smoke.log`.

## Test status and scope

- VERIFIED: Workspace check and Clippy completed. Nextest was cancelled: 4,726 passed, 8 failed, 6 ended with `SIGTERM`, 3,879 did not run, and 189 were skipped. Nextest grouped the 8 failures and 6 signal terminations as 14 failures in its summary.
- VERIFIED: The eight failed cases passed individually in ordinary scope. This does not clear the interrupted cases or establish a full workspace pass. Evidence: `vertex-neon-workspace-{check,clippy,nextest}.log` and `vertex-neon-scope-*.log` in `/home/osso/.worktrees/pi-rust-vertex-neon-release/target/`.
- The earlier live Vertex check on `aso` used a private build. In a separate activation receipt, the `aso` owner reported installed SHA-256 `fe95c7f50466fc1b17abefd30dd7c8a68206d974064546ef9aee25a02e5a368d`, PID `3752360`, `NRestarts=0`, and seven restored sessions with intact transcript prefixes and successful observer checks. Receipt on `aso`: `/var/tmp/osso/aso-rust-5eb96a640-receipt.json`. The coordinator subsequently reported a live Neon reply from each installed `osso` CLI. Neither host's activation switched Allison to Rust.
