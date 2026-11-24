# Runtime diagnostics traceability

Pinned source: `packages/coding-agent/src/modes/runtime-diagnostics.ts` and its call sites at `258073c32`.
Rust: `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs`, `crates/pi-coding-agent/src/modes/runtime_diagnostics.rs`, and `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`.

## Contract

| TypeScript source | Contract | Rust mapping and proof |
|---|---|---|
| `takeUnreportedDiagnostics` | **VERIFIED:** one report per runtime and exact `(type, message)` pair, including duplicate entries in the same list; preserve diagnostic order. | `AgentSessionRuntime::take_unreported_diagnostics`, shared by runtime clones; focused rebind test pending. |
| `writeDiagnosticsToStderr` | **VERIFIED:** error lines use red `Error: `, warnings use yellow `Warning: `, and other diagnostics use dim text. | `modes::runtime_diagnostics::write_diagnostics_to_stderr`; targeted output test pending. |
| interactive rebind call site (`interactive-mode.ts:625–631`) | **VERIFIED:** after a successful session rebind, show errors, warnings, and other diagnostics through the corresponding UI methods. | Rust `InteractiveMode::install_runtime_hooks`; native UI regression added. **VERIFIED:** the initial probe used `runtime.reload`, which does not invoke the session-replacement callback, so it is not valid proof for this call site. **VERIFIED:** the corrected `new_session` probe still fails to show diagnostic text (`/tmp/pi-rust-repin2/cli/logs/runtime-diagnostics-interactive-post-3.log`). Cause is not established; diagnostic-boundary question is pending. |

The Rust runtime stores report history with the runtime's shared inner state. **INFERRED:** cloned `AgentSessionRuntime` handles share the same report history because they share `Arc<RuntimeInner>`.

**UNVERIFIED:** TypeScript oracle tests require Node v26.11.1; this host has v26.13.0. The current Rust implementation has not passed its post-change test or Clippy gate yet.
