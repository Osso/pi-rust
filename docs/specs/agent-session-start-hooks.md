# Agent-session run-start hooks

The `before_agent_start` extension hook prepares prompt additions for each new AgentSession run. The pinned source is `packages/coding-agent/src/core/agent-session.ts`; see the [AgentSession traceability map](../porting/traceability/agent-session.md#before_agent_start-runs-for-new-runs-e731bb033).

## What it must do

- [x] Run `before_agent_start` for ordinary prompts, triggered custom-message turns, `continue()`, idle steering, queued follow-ups after `agent_end`, and manual-compaction resumes.
- [x] Apply each run's system-prompt override and custom messages to that run. Do not reuse additions from an earlier run.
- [x] Pass an empty prompt to the hook for non-prompt starts. Ordinary prompts pass their prompt text.
- [x] Add hook messages to the same first request as an idle steering message, including in one-at-a-time steering mode.
- [x] Do not rerun the hook for a retry or resend that continues the current run.

## How it works

- [AgentSession traceability](../porting/traceability/agent-session.md#before_agent_start-runs-for-new-runs-e731bb033)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — prepares hook additions and passes them to new AgentSession runs.
- `crates/pi-coding-agent/tests/agent_session_before_agent_start.rs` — covers custom-message turns, `continue()`, idle steering, one-at-a-time hook messages, and `agent_end` follow-ups.
- `crates/pi-coding-agent/tests/agent_session_manual_tool_compaction.rs` — covers hook additions on manual-compaction resume.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_before_agent_start.rs` — four behavioral tests for the listed run starts and combined one-at-a-time request.
- `crates/pi-coding-agent/tests/agent_session_manual_tool_compaction.rs::manual_compaction_during_tool_execution_resumes_and_reports_retry_like_frozen` — manual-compaction resume.
- Pinned `packages/coding-agent/test/suite/before-agent-start-run-starts.test.ts` — custom-message turns, `continue()`, idle steering, one-at-a-time hook messages, and `agent_end` follow-ups.

## Known gaps (current cycle)

None for this delta. The Rust behavioral tests (4/4), pinned-source test (4/4), and manual-compaction resume test (1/1) pass. Other `agent-session.ts` deltas remain open in the coverage row.

## Out of scope

TypeScript extension execution is not part of the Rust extension runtime. Same-run retries and resends do not start a new hook cycle.
