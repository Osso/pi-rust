# MCP permission prompt

The MCP permission prompt asks a configured tool to approve or deny a tool call. The source is `packages/coding-agent/src/core/permissions/mcp-permission-prompt.ts`; see the [traceability map](../porting/traceability/coding-agent-mcp-permission-prompt.md).

## What it must do

- [x] Accept updated permission rules as strings or objects with a string `ruleContent`; reject the decision if any rule entry is malformed.
- [x] Return an explicit allow result for an approval or matching stored allow rule. The session must treat that result as final and skip later Supervisor or native approval review.
- [x] Apply permission updates and replace approved input before allowing the call. Propagate persisted-rule write failures as handler errors. If the prompt makes no decision, continue to normal approval review.

## How it works

- [Traceability map](../porting/traceability/coding-agent-mcp-permission-prompt.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/permissions/mcp_permission_prompt.rs` — parse prompt decisions and return handler results.
- `crates/pi-coding-agent-core/src/core/agent_session.rs` — connect the prompt handler to session approval review.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/permissions_prompt.rs` — parser, handler, rule-store behavior, and writer-error propagation in `suite_core_4`.
- `crates/pi-coding-agent/tests/agent_session.rs::mcp_permission_allow_skips_supervisor_review`
- `crates/pi-coding-agent/tests/agent_session.rs::mcp_permission_allow_skips_native_approval_selector`
- `crates/pi-coding-agent/tests/agent_session.rs::mcp_no_decision_still_reaches_supervisor_review`

## Known gaps (current cycle)

- None for the pinned permission-prompt delta.

## Out of scope

- Settings-file serialization and persistence are outside this prompt-handler contract.
