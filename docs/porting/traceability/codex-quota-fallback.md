# codex-quota-fallback.ts

Pin: [source-lock](../source-lock.json). Contract: [spec](../../specs/provider-restriction-recovery.md).

Rust no longer has an ordered Codex fallback helper. The shared AI quota classifier remains in `pi-ai/src/utils/retry.rs`. See the [AgentSession trace](agent-session.md#session-level-codex-quota-fallback-removed).
