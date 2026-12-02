# `extensions/agents-core/src/remote-host.ts`

Frozen `293fea626`; re-pin delta `fd7eed296` treats the local server host ID as a local target. Rust: `crates/pi-coding-agent-tools/src/core/remote_host.rs` (beneath Bash and both bundled extensions); shared JSONL framing: `crates/pi-coding-agent-base/src/server_wire.rs`.

| Source operation | Rust mapping | Proof |
|---|---|---|
| `HubConnection.open/request/onFrame/onClose/close` | `HubConnection`, shared request map, frame decoder and close watch; local Unix socket or configured stdio connector; hello version 1 | `server_remote` uses the local hub socket and configured connector from the spoke, with mixed native/frozen daemons in both directions; existing server-wire differential. |
| `normalizeRemoteHost` and `remoteHostTarget` | Private `normalize_remote_host` plus `remote_host_target`; trims and validates a host, then returns no hub target when it matches `serverHostId()` | `agents_core_runtime::spawn_agent_uses_local_factory_for_local_host_with_cwd_and_inherit_context`; `spawn_agent_validates_remote_host_cwd_and_context`. |
| `startRemoteToolSession`, `callRemoteToolOnSession`, `stopRemoteToolSession` | matching native functions using `toolSession: true`, control attachment and nested `call_tool` | `server_remote` exercises native and frozen peers, actual tool output, hidden worker summaries and shutdown. |
| Cache key and acquisition | `remote_tool_session_key`, `acquire_remote_tool_session`, shared pending open; `(session, multiAgentAgentId or main, host, cwd)` | browser tab identity, direct and model-turn Pyrun context reuse across calls. |
| Spawn host selection and `runRemoteTool` | `spawn_attach_runtime::require_spawn_agent_params` and `run_remote_tool` share `remote_host_target`; local host IDs select the local child/tool path, while other IDs use the hub | local-host spawn plus inherited-context test; `server_remote` mixed peers, local Bash branch, cancellation and cleanup. |
| `stopRemoteToolSessions` | `stop_remote_tool_sessions`, main-only extension shutdown hook | private machine session directory has no live workers after stopping the caller; abort closes the worker and a subsequent named Pyrun call starts with fresh context. |

Windows-only socket/process behavior, scheduling races between abort and settlement, and pathological stream/spawn diagnostics remain within the approved runtime gaps. The Rust connector and daemon share the existing frame transport rather than duplicate it. No live host, browser, provider or user state is used in proof.

**Verified after server and relay integration:** `server_remote` passes 6/6: both hub/spoke tool-call directions, tool-session restart exclusion, both remote-child restart directions, and local-host sub-agent listing/restart, `server_worker` passes 3/3, and `default_hub_command_matches_frozen_server_wire` passes. Re-pin `fd7eed296`: the local-host spawn and remote-host validation cases pass, and the registration differential confirms the updated schema description. See [remote verification](../remote-successor-proof.md).

## Delta `77cc3aa79` — held grants on fresh tool starts

| Frozen operation | Rust mapping | Proof |
|---|---|---|
| `openCachedRemoteToolSession` reads the held grant for the current session and normalized target host after the hub hello. | `read_tool_session_grant` uses the [shared held store](server-remote-grants.md). `start_remote_tool_session` adds `grant` only when the store returns a value. A read error closes the open hub without sending a start. | Matching grant, wrong host, wrong session, and a stored empty string. The frame omits `grant` for a missing value; it does not encode `null`. |
| A cached session does not read or resend the grant. A failed call removes the worker from the cache. | The lookup stays inside the fresh-open path. Cache keys, attach, tool calls, and stop are unchanged. | A warm call succeeds with a malformed held map and sends no new start. After an inert RPC refusal, the next start sends the replacement grant. |

`cargo test --offline --locked -p pi-coding-agent --test server_remote tool_session_grants::` selects the [exact delta](../delta-lock.json) with `oracle/remote-tool-grant-oracle.mts`. The frozen sender talks to a native inert peer, then the native sender talks to a frozen inert peer. The test compares exact request JSONL in both directions and checks the decoded results. RED at `53194720b`: the first native start omitted `grant` while the frozen start included it. The fixture uses only synthetic values and a private Unix socket. It runs no workers or tools. The [receiver](server-command.md#approved-77cc3aa79--remote-grant-receiver) and [child lifecycle](remote-child-session.md#grant-lifecycle-at-77cc3aa7991052cf2c65bff8a839d1aff8e12991) retain their separate proofs. Held-store fault diagnostics retain the [existing gap](server-remote-grants.md#classified-differences).
