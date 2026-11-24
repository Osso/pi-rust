# Detached Supervisor main retirement

**VERIFIED —** pinned source `258073c32c31095f6c887f64585f3820893aa130` deletes `packages/coding-agent/src/supervisor/main.ts`. The Rust detached runtime, `supervisor` command branch, and `--supervisor` resident-console path are retired. The earlier `4f9e6f8a4` proof in Git history is historical only; it does not establish parity with the pinned source.

The replacement contract is the session-bound extension: [spec](../../specs/supervisor-session.md) and [traceability](supervisor-session.md). Shared request-evaluation, service, response-tool, client, mail, wake, and inspection modules remain separate. The Architect console and legacy Supervisor-session filtering are preserved.

**VERIFIED —** The deleted module's instruction evaluator, reviewer, and veto helpers remain in `crates/pi-coding-agent-tools/src/supervisor/request_evaluation.rs`; `SupervisorSessionServer` calls them. **VERIFIED —** The detached session constructor, file-access gate, console snapshot/runtime, signal handler, and old request-loop functions were removed only after a repository-wide Rust caller search found no current call sites.
