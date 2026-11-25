# Runtime diagnostics traceability

Pinned source: `packages/coding-agent/src/modes/runtime-diagnostics.ts` and its call sites at `258073c32`.
Rust: `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs`, `crates/pi-coding-agent/src/modes/runtime_diagnostics.rs`, and `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`.

## Contract

| TypeScript source | Contract | Rust mapping and proof |
|---|---|---|
| `takeUnreportedDiagnostics` | **VERIFIED (pinned source):** return the first occurrence of each exact `(type, message)` pair once per runtime, preserving first-occurrence order, including when duplicates occur in one list. | `AgentSessionRuntime::take_unreported_diagnostics`, shared by runtime clones; focused rebind proof is pending. |
| `writeDiagnosticsToStderr` | **VERIFIED (pinned source):** error lines use red `Error: `, warnings use yellow `Warning: `, and other diagnostics use dim text. | `modes::runtime_diagnostics::write_diagnostics_to_stderr`; Rust output proof is pending. |
| interactive rebind call site (`interactive-mode.ts:625–631`) | **VERIFIED:** after a successful session rebind, show errors, warnings, and other diagnostics through the corresponding UI methods. | Rust `InteractiveMode::install_runtime_hooks`; `runtime_diagnostics_are_reported_once_after_session_rebind` passes 1/1. The test verifies the replacement payload, confirms the rebind consumes it, renders the chat container, and checks error/warning/info output with duplicate warning suppression. **VERIFIED:** an earlier `runtime.reload` probe did not exercise session replacement and is not proof for this call site. Test log: `/tmp/pi-rust-repin2/cli/logs/runtime-diagnostics-interactive-chat-render.log`. |
| print rebind call site (`print-mode.ts:95–106`) | **VERIFIED (pinned source):** take unreported diagnostics from the runtime and write them to stderr before subscribing and binding extensions. | Rust `modes::print_mode::rebind_session` calls the shared take/format helpers; Rust process proof is pending. |
| RPC rebind call site (`rpc-mode.ts:328–330`) | **VERIFIED (pinned source):** write unreported diagnostics to stderr before subscribing and binding; stdout remains reserved for JSONL. | Rust `modes::rpc::rpc_mode::rebind_session` calls the shared take/format helpers. **VERIFIED:** `rpc_runtime_diagnostics_report_only_unreported_messages_across_rebinds` passes 1/1 (`/tmp/pi-rust-repin2/cli/logs/rpc-diagnostics-targeted.log`). |

The Rust runtime stores report history with the runtime's shared inner state. **INFERRED:** cloned `AgentSessionRuntime` handles share the same report history because they share `Arc<RuntimeInner>`.

**UNVERIFIED-host:** the TypeScript oracle requirement is Node v26.11.1; this host has v26.13.0. The targeted RPC rebind process case passed on this host, but that does not satisfy the required Node version. Print proof and main integration remain pending.
