# Pi Bug Hunt: Rust worker under the shared TS server

This is the historical Bug Hunt pilot. For the subsequent `osso` Rust daemon and default CLI deployment, see the [agent-server deployment receipt](agent-server-acddd2083-proof.md). The pilot used one server-owned RPC session; do not start a second transcript writer.

## Live verification receipt — 2026-12-02

| Observation | Result |
|---|---|
| Shared TS `pi-server` on `agent-server` | PID `1855180` |
| Bug Hunt session | `8b16b6e4-5ae8-4dc0-96bc-cfb9ea75bde7`, server-owned Rust worker PID `1859042` |
| Normal server attachment | `attach_session`, `get_state`, and detach succeeded with `runtimeInstanceId` |
| Two-way message exchange | `SERVER-RUST-91` and `copper-harbor-057f` |
| Other restored sessions | Seven saved workers restored as TS |

The PIDs are evidence from this receipt, not permanent identifiers. Check current ownership and the current runtime instance before each management operation.

## Isolate acceptance QA

Run the driver, its mock provider and every Pi invocation (including `--version`) inside `python3 scripts/test-sandbox.py -- <driver>`. Set `PI_TEST_SANDBOX_DIR` to a new absolute directory under `target/`. Put fixtures and mock settings there, not in the real agent directory. Remove this directory after the run.

Before starting the driver, copy the deployed executable into the fixture directory and check its SHA-256 against the running process. Use the copy's absolute path inside the sandbox. The installed path under `/home` is not mounted. Start the mock provider on the sandbox's loopback interface. The runner resets `agent/auth.json` to `{}`; create any fake credentials inside the driver.

Before the first Pi launch, put `claude-memory-enrich` and `claude-memory-session-end` in `disabledExtensions` in the fixture's `agent/settings.json`. A private `HOME` alone does not isolate the absolute indexer path. The test sandbox replaces that binary with a stub and isolates networking. Stop if isolation fails.

## Sandboxed real-use rounds — 2026-12-05

These rounds ran on deployed `04d14d172`, using `proxy/gpt-6-luna`, a disposable HOME and a private `XDG_RUNTIME_DIR`. No product bugs were found. Do not repeat a round unless a change touches its surface.

| Round | Scenarios | Result |
|---|---|---|
| RPC basics | read, edit, bash, explore subagent, `compact`, stats | Pass. `compact` on a small session gives the frozen "Nothing to compact". |
| RPC control | abort during bash (child killed), steer, follow-up, resume in a new process, second writer refused | Pass. The transcript has no forks. |
| Daemon | disposable `pi server`: start, attach, prompt, detach, reattach, stop, resume | Pass. The daemon exits cleanly. |
| Load | `seq 1 3000000`, 25 MB read, grep and find over 3000 files | Pass. Output is truncated, RSS about 86 MB. |
| TUI | prompt, Escape abort, widths 30/50/200, `/compact`, `/tree`, `/resume`, `/session`, Ctrl+D | Pass. No line is wider than the pane. |
| Stateful | `manage_goal`, `loop` start/stop, `spawn_agent`/`steer_agent`/`agent_viewer`/`close_agent` | Pass. With no reachable Supervisor, goal set fails after the frozen 3-minute restart grace. |

The claude-bridge provider is not covered, because the sandbox has no Claude credentials. Allison's production bridge was checked live on `031025152`.

## Operator guidance

Use the normal server attachment workflow for the same UUID. See the installed `~/.local/share/pi/docs/server.md` and [server contract](../specs/server.md). Detach without stopping the worker. Before sending work, confirm the UUID, server ownership, Rust worker runtime, and normal extension startup.

For a runtime change, first keep Bug Hunt idle with no active child agents. Use the shared server's management protocol and the current `runtimeInstanceId` to stop the existing worker. Confirm its exit before starting a replacement for the same UUID. If a request times out, inspect ownership before retrying. Never edit the transcript, shared control database, or restore manifest to transfer ownership. Do not restart the shared daemon for an individual worker change.

## Native add-on evidence

The four add-ons use their normal configured paths and native registrations: `prompt-url-widget.ts`, `redraws.ts`, `tps.ts`, and `lt-watch.ts`. Do not substitute a reduced extension set.

| Capability | Evidence | Limit |
|---|---|---|
| Resume TS history with Rust | `f6628c643`, `rpc_persisted_branch::typescript_branch_resumes_in_real_rpc_without_inference` | Disposable TS-created branches in real Rust RPC. |
| Native add-on ports | `3ace6cf17`, `b1c7661bf`, `566ac9f5a`, `aeae9645e`; [widget](traceability/prompt-url-widget.md), [TPS](traceability/local-tps.md), [watcher](traceability/lt-watch.md) | Individual tests do not prove live integration. |
| Normal extension set with all four add-ons | `788136dae`, `bug_hunt_addons_load_together_with_the_normal_extension_set` | Startup fixture. |

## Historical temporary TUI procedure

The earlier cutover stopped the server worker and ran the installed Rust binary in a transient user systemd service with a private tmux socket. The same transcript returned `amber-bridge-367d` with mailbox nonce `CUTOVER-419`, and all four native add-ons loaded. That was an external-terminal ownership test, not the current server-owned setup. The SSH/tmux attach command, Ctrl+b d detach sequence, and temporary-service rollback procedure no longer apply.
