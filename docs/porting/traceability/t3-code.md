# `t3-code` traceability

Source: `packages/coding-agent/extensions/t3-code/src/index.ts` at `258073c32`.
Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/t3_code.rs`.

| Source behavior | Rust item | Proof |
|---|---|---|
| Skip registration when `T3_PI_MCP_EXTENSION_PATH` is absent or empty | `t3_code_extension` reads the process environment before registering a handler | Module review; RPC/TUI behavior test |
| At session start, delegate tool approvals to the configured extension only in RPC mode | `t3_code_extension` session-start handler checks `ExtensionMode::Rpc` and calls `ExtensionApi::delegate_tool_approvals_to` | `bundled_commands::t3_code_delegates_approval_only_in_rpc_mode` |

The extension is registered after `session-id`, matching `createFirstPartyExtensionFactories` in `packages/coding-agent/src/main.ts`.