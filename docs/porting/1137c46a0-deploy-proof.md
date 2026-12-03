# Warm RPC message-count release

The release is `1137c46a0429ad09560b61a4936bb4912eac9161`, a direct child of `57b57dc2b`. It changes only the RPC message count and its agent accessor. Development commit `cfc768046` has the same patch. Later storage and protocol changes are not in this release.

| Check | Evidence |
|---|---|
| Wire value | The exact release and pinned TypeScript process returned counts 4, 8 and 11 after successive prompts. See [RPC trace and private 4 MiB timing](traceability/rpc-mode.md). |
| `agent-server`, `osso`, 2026-12-03 | The daemon changed from PID `850610` to `1438966`. Installed SHA-256 `2eb15dfc8e920df802ed9cb8e26a682d0b21a6e05a14a4436327dec3126dac70`; `NRestarts=0` after activation. All seven fresh baseline UUIDs passed observer attach/get_state/detach, kept cwd and transcript path, and acquired new runtime IDs. The daemon and seven workers matched the installed executable inode. |
| `aso`, `osso`, 2026-12-03 | The owner activated the same revision, SHA-256 `3fecbda86ddee572dcc8da5b775cce9d95864cd9a59301c1815787a316e27a50`, PID `2100279`, and reported `NRestarts=0`, the same three UUIDs/cwds/transcript paths and one writer per session. The transferred receipt records all three observer checks, `/fast`, attach by name, and remote execution disabled. Receipt: `aso-rust-1137c46a0-receipt.json`, SHA-256 `95ec0e7b879ef8e8b26909e659b9d922fd812057ea6912b6a9f5b6b197d1d270`. |

On `aso`, the owner reported warm RPC medians of 0.484 ms (old), 0.064 ms (new), 0.055 ms (new), and 0.730 ms (old). Each run returned 256 on all 36 requests; each median excludes five warmups.

The installed `agent-server` binary also returned 256 on all 36 private-fixture requests after activation (31 measured, median 0.037 ms).

Local evidence: `/var/tmp/osso/pi-server-bughunt-cutover/{activate-1137c46a0.log,baseline-1137c46a0.json,count-1137c46a0-smoke.json}`. The previous executable is retained as `rollback-before-1137c46a0`. The RPC measurement is not an end-to-end Desktop attach measurement.
