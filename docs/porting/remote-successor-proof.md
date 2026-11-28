# Remote-worker re-pin proof

Source: `4d836f6c5` → `293fea626`. Verified Rust code/test tree: `1c5e02704`, including the server and relay lanes through `f01ee5b6d`. All 12 remote-owned source rows are closed; the seven shared rows retain their integration-owner status.

## Delta coverage

| Frozen commits | Behavior | Evidence |
|---|---|---|
| `eee8af1b5` | Remote child host/cwd validation, fresh remote model session, pathless transcript with host ID, restart reattachment, settlement and cancellation | [Agents-core](traceability/agents-core.md), [remote child](traceability/remote-child-session.md), [snapshot persistence](traceability/multi-agent-snapshots.md); mixed parent/worker actual daemon tests in both directions. |
| `0cc3331b7` | Shared hub transport; remote Bash, browser and Pyrun tools; active-tool RPC with guarded Pyrun recursion | [Remote host](traceability/remote-host.md), [tool call](traceability/agent-session-tool-call.md), [RPC information](traceability/rpc-info.md); both native/frozen tool directions and exact RPC success/failure response lines. |
| `1f08db623` | Reuse one worker per session/agent/host/cwd; close on abort, failure and main-session shutdown | Both mixed child/model and direct tool fixtures; named context survives consecutive calls, abort closes the worker and discards its old context. |
| `da40d2590` | Cache identity ignores per-call owner; browser worker starts in target home; direct RPC Pyrun runs without a detached owner | Model-turn context reuse, direct calls, stable tab ID and target home in both directions. |
| `1297a20c6` | Exclude tool workers from session summaries and restart ownership; retain explicit start/attach/RPC/stop responses | Frozen/native summary comparison with and without tool sessions. Each engine materializes both transcripts, writes only ordinary ownership, restarts and reopens only the ordinary worker. |
| `7684706ef` | Child runtime omits automatic main-only delegation guidelines | [System prompt](traceability/coding-agent-system-prompt.md); frozen text comparison and three runtime-role SDK cases. |

The shared `server-wire` implementation moved into `pi-coding-agent-base` with parent approval (`cd4d3e668`, integrated as `4cdd6d7a8`). The remote client uses the merged LF-only frame decoder and write queue, not another implementation. The restored-worker ownership guard is `58785974d`.

## Post-integration verification

Commands below use `cargo test -p pi-coding-agent`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, and `PI_TEST_NODE_DIR` pointing to Node 26.11.1. Log files are in `/tmp/pi-rust-repin5/remote/`. All server, worker, browser and model fixtures use private directories and local endpoints, with no live provider or host.

| Test target and filter | Passed | Log |
|---|---:|---|
| `server_remote`, `server_worker` (all) | 8 | `merged-server-remote.log` |
| `sdk` `session_role_controls_spawn_agent_delegation_prompt` | 1 | `sdk-child-prompt2.log` |
| `suite_core_1` `registration_exposes_the_source_tools_and_commands` | 1 | `spawn-metadata.log` |
| `suite_core_1` `differential_agents_core_deterministic` | 2 | `agents-core-metadata-final.log` |
| `suite_modes` RPC call/info differentials and `rpc_types::` | 18 | `rpc-info-final.log` |
| `suite_core_4` `shallow_copy_nested_extras_roundtrip_through_frozen_control_db` | 1 | `transcript-final.log` |
| `differential_system_prompt` | 1 | `system-prompt-final.log` |
| `agent_session` `tool_call::` | 6 | `programmatic-call-final.log` |
| `server_daemon` `default_hub_command_matches_frozen_server_wire` | 1 | `hub-command-final.log` |
| `suite_tools` `bash_tool::`; `differential_bash_core` | 27 | `local-tools-final.log`, `bash-core-final.log` |
| `suite_extensions` Pyrun and browser cases; `pyrun_registration`; `browser_cli_availability` | 32 | `extensions-final.log`, `pyrun-registration-final.log`, `browser-availability-final.log` |
| `suite_core_1` `agents_core_runtime::spawn_agent`; `suite_core_5` `system_prompt::` | 11 | `spawn-final.log`, `prompt-native-final.log` |
| **Total** | **109** | **0 failures** |

The two ignored entries are existing isolated child-process entry points (Bash spill failure and system-prompt probe). The post-merge summary test initially failed when its test compared `JsObject` using scalar-key `serde_json` serialization; it now uses lossless serialization and matches the frozen result. The new SDK test also accounts for the mandatory `end_turn` tool. Neither correction weakens a behavior assertion.

**VERIFIED:** strict all-target Clippy passes for `pi-coding-agent-{base,storage,tools,core,extensions,interactive}` and `pi-coding-agent` (`final-clippy2.log`). The changed Rust sources and fixtures were audited manually for readability, effect visibility, nesting and warning suppressions; neither readability metrics executable was installed. No added warning suppression or unsafe block. Formatting and source inventory are checked at the checkpoint.

No new dependency or semantic deviation was introduced. Existing approved Windows and runtime-fault/scheduling gaps apply. Interactive mutation/steering adapters for remote children are absent in the frozen contract as well. The parent owns the final workspace gate and status closure of the shared rows.
