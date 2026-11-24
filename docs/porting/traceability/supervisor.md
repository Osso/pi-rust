# Supervisor traceability overview

Pinned source: `packages/coding-agent/src/supervisor/` at `258073c32c31095f6c887f64585f3820893aa130`, plus the [session-bound extension](supervisor-session.md). The former `src/supervisor/main.ts` is deleted at this pin; its Rust detached resident was retired. See [retirement record](supervisor-main.md).

| Current source area | Rust proof |
|---|---|
| `client.ts` | [Supervisor client](supervisor-client.md) |
| `ensure-running.ts` | [Supervisor availability](supervisor-ensure-running.md) |
| `request-evaluation.ts` | [Request evaluation](supervisor-request-evaluation.md) |
| `response-tool.ts`, `service.ts` | [Response tool](supervisor-response-tool.md), [service](supervisor-service.md) |
| mail, request wake, inspection | [Supervisor mail and inspection](supervisor-mail.md); core inspection tests are in `crates/pi-coding-agent/tests/supervisor_inspect_session.rs` |
| `extensions/supervisor-session/src/` | [Session-bound extension](supervisor-session.md) |

The session-bound extension uses the shared request-evaluation, mail, wake, service, and inspection modules. Architect console transport remains Architect-only; old Supervisor session IDs remain in resident-session filtering because the pinned source still recognizes them.
