# `extensions/agents-core/src/remote-host.ts`

Frozen `293fea626`. Rust: `crates/pi-coding-agent-tools/src/core/remote_host.rs` (beneath Bash and both bundled extensions); shared JSONL framing: `crates/pi-coding-agent-base/src/server_wire.rs`.

| Source operation | Rust mapping | Proof |
|---|---|---|
| `HubConnection.open/request/onFrame/onClose/close` | `HubConnection`, shared request map, frame decoder and close watch; local Unix socket or configured stdio connector; hello version 1 | `server_remote` uses the local hub socket and configured connector from the spoke, with mixed native/frozen daemons in both directions; existing server-wire differential. |
| `normalizeRemoteHost` | `normalize_remote_host` | `spawn_agent_validates_remote_host_cwd_and_context`; local-host and offline-host tool cases. |
| `startRemoteToolSession`, `callRemoteToolOnSession`, `stopRemoteToolSession` | matching native functions using `toolSession: true`, control attachment and nested `call_tool` | `server_remote` exercises native and frozen peers, actual tool output, hidden worker summaries and shutdown. |
| Cache key and acquisition | `remote_tool_session_key`, `acquire_remote_tool_session`, shared pending open; `(session, multiAgentAgentId or main, host, cwd)` | browser tab identity, direct and model-turn Pyrun context reuse across calls. |
| `runRemoteTool` | `run_remote_tool`, `call_or_abort`, `forget_session` and `close_remote_tool_session`; omit host / explicit local host bypasses the hub | mixed peers, unknown host, caller-local Bash branch, cancellation and cleanup. |
| `stopRemoteToolSessions` | `stop_remote_tool_sessions`, main-only extension shutdown hook | private machine session directory has no live workers after stopping the caller; abort closes the worker and a subsequent named Pyrun call starts with fresh context. |

Windows-only socket/process behavior, scheduling races between abort and settlement, and pathological stream/spawn diagnostics remain within the approved runtime gaps. The Rust connector and daemon share the existing frame transport rather than duplicate it. No live host, browser, provider or user state is used in proof.

**Verified after server and relay integration:** `server_remote` passes 5/5 (four reciprocal native/frozen daemon cases and the restart check on both engines), `server_worker` passes 3/3, and `default_hub_command_matches_frozen_server_wire` passes. See [remote verification](../remote-successor-proof.md).
