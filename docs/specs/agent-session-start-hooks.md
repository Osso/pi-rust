# Agent-session run-start hooks

The `before_agent_start` extension hook prepares prompt additions for each new AgentSession run. The pinned source is `packages/coding-agent/src/core/agent-session.ts`; see the [AgentSession traceability map](../porting/traceability/agent-session.md#before_agent_start-runs-for-new-runs-e731bb033).

## What it must do

- [x] Run `before_agent_start` for ordinary prompts, triggered custom-message turns, `continue()`, idle steering, queued follow-ups after `agent_end`, and manual-compaction resumes.
- [x] Apply each run's system-prompt override and custom messages to that run. Do not reuse additions from an earlier run.
- [x] Pass an empty prompt to the hook for non-prompt starts. Ordinary prompts pass their prompt text.
- [x] Show and store the message of a prompt before its start hooks run, so a slow hook (such as the memory lookup) does not hide it. The run is active while the hooks work. The first model request waits for them, uses their model, thinking level and tool changes, and has their messages after the prompt.
- [x] Add hook messages to the same first request as an idle steering message, including in one-at-a-time steering mode.
- [x] Do not rerun the hook for a retry or resend that continues the current run.

## How it works

- [AgentSession traceability](../porting/traceability/agent-session.md#before_agent_start-runs-for-new-runs-e731bb033)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — prepares hook additions and passes them to new AgentSession runs.
- `crates/pi-coding-agent/tests/agent_session_before_agent_start.rs` — covers custom-message turns, `continue()`, idle steering, one-at-a-time hook messages, and `agent_end` follow-ups.
- `crates/pi-coding-agent/tests/agent_session_manual_tool_compaction.rs` — covers hook additions on manual-compaction resume.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_before_agent_start.rs` — four behavioral tests for the listed run starts and combined one-at-a-time request; `before_agent_start_keeps_one_hook_cycle_across_session_retry` verifies one hook cycle and preserved prompt additions after a transient provider failure.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_user_steering.rs::user_message_is_shown_and_stored_while_a_start_hook_still_runs`
- `crates/pi-coding-agent/tests/agent_session_manual_tool_compaction.rs::manual_compaction_during_tool_execution_resumes_and_reports_retry_like_frozen` — manual-compaction resume.

## Known gaps (current cycle)

The native retry test counts hook calls across a session retry. Same-run resends do not yet have a separate hook-count test.

## Out of scope

TypeScript extension execution is not part of the Rust extension runtime. Same-run retries and resends do not start a new hook cycle.
