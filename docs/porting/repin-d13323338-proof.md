# Common-pin re-pin proof inventory: `d13323338`

VERIFIED (Git and bytes, 2026-12-02): `d1332333800179a089a50ce60734c3b0fbf1fe56` descends from `bf0730a4e1b198457d92165df7311687ace8b27b`, via Windows package update `3918e901c` and merge `7e8136a45`. Its tree is `4723db081a6b8f5675157f8a6546eb9a15ac9bc0`; all 2,359 tracked blobs and modes match (2,357 raw, two with declared CRLF conversion: `pi-test.bat` and `pi-test.ps1`). The prepared checkout `/home/osso/.worktrees/pi-rust-source-d13323338` is clean. The retired type patch still fails `git apply --check` for both providers; no source patch is used. The tracked model catalog is unchanged.

## Historical evidence

The [bf0730a4e module closure](repin-bf0730a4e-proof.md#integrated-changed-module-closure) is the previous proof. The user reports the bf gate: 8,538 passed, 173 skipped, with two Mistral nextest `LEAK` findings, on the Rust tree before final `5aedc7412` fix. Later focused tests passed (1,145) and the oracle retry passed. These are user-reported historical results, not a clean broad gate on the final bf tree and not execution at `d13323338`. Existing delta locks and historical selectors are unchanged.

## Dependency provisioning

VERIFIED (2026-12-02): this checkout initially had no dependency directories. Installed from its own root `package-lock.json` with `npm ci --ignore-scripts --no-audit --no-fund` (Node 26.13.0, npm 12.2.2; private cache in the Rust worktree). No old dependency tree was copied or linked. Both npm 12.2.2 and a retry with npm 11.6.2 completed but omitted the locked nested `@anthropic-ai/sdk@0.52.0` in `packages/coding-agent/examples/extensions/custom-provider-anthropic/node_modules`, causing `npm ls --all` to report the wrong resolved SDK. To provision that locked entry, `npm pack @anthropic-ai/sdk@0.52.0 --ignore-scripts` fetched its package; the tarball SHA-512 matched the root lock's integrity exactly. Extracted into that exact locked directory and linked the declared CLI in its local `.bin`. No tracked source or lock bytes changed. This is a one-entry installer layout correction, not a substitute version or a source patch; retire it when `npm ci` installs the locked entry correctly.

`npm ls --all --json` then exited 0 without problems. All 400 installed non-link package versions match their lock entries; the remaining 78 entries are optional platform-specific packages, with no missing required entry. Root and `packages/{agent-core,ai,coding-agent}/node_modules` are real directories in the new checkout; `tsgo`, `tsx` and `vitest` resolve within it. The direct `cross-spawn` is 7.1.2 and the `execa`-local copy is 6.0.10, as pinned. Install scripts are not executed; this is a workspace oracle dependency install, not a production npm distribution build.

## Changed path classification

VERIFIED (Git diff): nine modified paths, seven under `packages/`; no additions, renames or deletions. One production module resets to `todo`; none of the other eight paths is a source row.

| Path(s) | Verified change | Classification |
|---|---|---|
| `packages/coding-agent/src/cli/server-command.ts` | `registerStartedWorker` assigns `worker.sessionId` from a truthy `resumeSessionId` before the worker reservation is inserted. | `todo`; [server command trace](traceability/server-command.md#re-pin-d13323338--restore-ownership-pending) |
| `packages/coding-agent/test/suite/server-process.test.ts` | Existing restart/continuation test now sets `PI_TEST_RPC_WORKER_STARTUP_DELAY_MS=2000` at restart and immediately lists the interrupted session with `owner: "server"`, `attachment: "rpc"` before the first `get_state` reply. It retains the continuation and explicitly stopped-session assertions. | Changed test, excluded from source rows; new assertion not yet native-proven. |
| `package.json`, `package-lock.json`, `packages/coding-agent/package.json`, `packages/coding-agent/install-lock/package-lock.json`, `packages/coding-agent/npm-shrinkwrap.json` | Direct `cross-spawn` 7.0.6 → 7.1.2 in all three lock formats, and workspace dev `execa` override 6.0.6 → 6.0.10. | Metadata, not source rows; pinned dependencies installed. Windows-only behavior remains in the approved [child-process gap](traceability/child-process.md); unchanged Linux source uses `nodeSpawn`/`nodeSpawnSync`. No Rust dependency or Windows parity claim. |
| `packages/coding-agent/CHANGELOG.md`, `packages/coding-agent/docs/server.md` | Windows package advisory and known-session reopen ownership, with ownership explicitly distinct from readiness. | Documents, not source rows. |

Existing native `server_daemon.rs` tests `daemon_sigterm_preserves_running_pyrun_and_reopens_interrupted_session` and `daemon_reopens_owned_sessions_and_does_not_restore_explicitly_stopped_sessions` assert ownership after resumed work or after polling for server ownership, respectively. They do not prove the new startup boundary. This checkpoint does not change production or native behavioral tests.

VERIFIED (inventory at regeneration): 903 rows, 210,629 lines; 873 done, 29 gap, 0 partial, 1 todo. See [inventory](inventory.md) and [coverage](coverage.md).

## Infrastructure verification

VERIFIED (2026-12-02, infrastructure commit `a0403ebb9`; protected commands via `scripts/test-sandbox.py` unless indicated):

| Scope | Result |
|---|---|
| `source-inventory.py --write` (unguarded), protected inventory validation | Pass; 902 unchanged rows and the removed appendix match the previous matrix exactly. Only `server-command.ts` resets to todo. |
| `typecheck-reference.mjs check`, `session-name-reference.mjs` | Both resolve the new prepared source checkout. |
| All five `oracle/*.test.mjs` files | 25/25 pass, including strict public-index compilation, negative diagnostics, source import resolution and RPC lifecycle. |
| `test_source_inventory.py`, `test_test_sandbox.py` | 3/3 and 16/16 pass. |
| `cargo fmt --check` (unguarded), `git diff --check` | Pass before infrastructure commit. |

The prepared source remained clean after these infrastructure preflights. No integrated gate or frozen server-process regression run is claimed for that checkpoint.

## Integrated changed-module closure

VERIFIED (Git and test definitions, 2026-12-02): Rust `58f3eb9f4`, integrated in `51b20f0d7`, assigns a nonempty requested session ID in `reserve_starting_worker` before insertion, leaving the actual worker ID check in `verify_worker_start` unchanged. The real-daemon regression `daemon_sigterm_preserves_running_pyrun_and_reopens_interrupted_session` blocks model loading through a FIFO at restart, checks ownership and attachment before releasing the worker, then verifies continuation and runtime identity. `daemon_restore_rejects_a_worker_reporting_a_different_session_id` verifies the mismatch warning, forgotten ownership and absence of a server-owned row. The [server restore trace](traceability/server-restore.md) records the RED ownership mismatch and passing native restart proof; this closure uses that integrated proof and does not rerun it. The changed assertion is now covered at the real process boundary. Unchanged branches retain their earlier module proof.

Coverage at closure: 903 rows, 210,629 lines; 874 done, 29 gap, 0 partial, 0 todo. No new broad gate is claimed.
