# Attach latency and proxy cooldown — `b0a919857`

Release: `b0a919857a419ac96ae49587e565ddbdfa55b310`, 2026-12-03. Previous [deployment](7d4eabe85-deploy-proof.md).

| Boundary | Evidence |
|---|---|
| Reported attach | The host owner traced `attach_session_agent(name)` from 17:57:38.366 to 18:01:14.821 UTC (216.455 s). The directory was marked indexed at 18:01:14.751 UTC. The cold backfill read transcripts before discarding those already in metadata. The worker performed by-name lookup on its executor. A Desktop RPC timed out during the interval; its log does not identify the session. |
| Attach regressions | A private custom directory containing an 8 MiB indexed transcript reduced reads from 9,165,024 to 824,795 bytes; missing transcripts were still imported. The blocked-read tests cover executor responsiveness during history, ID and name lookups. In an isolated release-binary A/B on `agent-server`, cold-root CLI session lookup took a median of **170 ms before, 21 ms after** (three runs per binary). All six runs used the same 64 metadata-indexed transcripts (67,143,680 bytes), a missing session ID, and a cleared directory-index marker; each returned the expected not-found error and restored the marker. This measures the shared listing path, not a live Desktop attach. |
| Cooldown | The installed agent-server CLI received a synthetic structured Anthropic 429 from a loopback HTTP server with a model-wide reset of 1h22m45s and two provider retries configured. It made one request, exited with an error, and showed the 60s cap, model, UTC reset time and relative delay, without the per-credential list. No external provider request. |
| Integration | Ten selected lease/backfill/cooldown tests passed, as did strict Clippy for the four affected packages, workspace formatting, and inventory (906 rows). The earlier workspace run on `e669b47ba` had 8,594 passes, 13 failures and 189 skips; all 13 passed in a targeted rerun. This is not a clean full-suite run on the release. |
| agent-server `osso` | `pi-server.service` PID `667105`; installed SHA-256 `89eae201452e91c60f248d7f8e23f44a43c39f9d82e85a0747de43a20785d615`. Seven baseline sessions kept their UUID, cwd and transcript; each got a new runtime and passed observer attach/get_state/detach. Rollback hardlink retained. Unit `pi-deploy-b0a919857` exited 0. |

Local evidence: `/var/tmp/osso/pi-server-bughunt-cutover/activate-b0a919857.log`, `/tmp/pi-rust-b0a919857-nextest-canonical.log`, and `target/cooldown-green.log`. Allison is outside this rollout.
