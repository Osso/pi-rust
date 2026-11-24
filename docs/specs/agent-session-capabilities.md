# AgentSession capabilities

Port the frozen `packages/coding-agent/src/core/agent-session-capabilities.ts` contract at the [locked source pin](../porting/source-lock.json). The [traceability map](../porting/traceability/agent-session-capabilities.md) records its native owners and proof.

## What it must do

- [x] Issue an opaque multi-agent execution capability. Only a capability created by the factory may authorize an `orchestrator` runtime.
- [x] Require an execution capability for the `orchestrator` role, and reject a capability for `standalone`, `child`, or `observer` roles with the role-specific error.
- [x] For `noSupervisor`, reject persisted sessions before checking orchestration fields. Reject a store, non-standalone role, capability, non-empty agent or parent ID, or `multiAgentRequiresAgentId`; allow an empty agent or parent ID.
- [x] Filter session tools in this order: standalone-disabled tools are always denied for `noSupervisor`; `end_turn` is allowed regardless of allowed/excluded sets; otherwise require inclusion when an allow set exists and reject names in the exclude set.

## How it works

- [Traceability and branch proof](../porting/traceability/agent-session-capabilities.md).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: runtime role, opaque capability, standalone-worker validation, and per-session tool filter.
- `crates/pi-coding-agent-data/src/core/tool_capabilities.rs`: frozen standalone-disabled tool-name set.

## Tests asserting this spec

- `crates/pi-coding-agent-core/src/core/agent_session/capabilities_tests.rs`: capability/role errors and tool-filter precedence.
- `crates/pi-coding-agent/tests/differential_standalone_worker.rs::standalone_partial_config_validation_and_capability_order_match_frozen`: actual-frozen option validation, error order, and disabled-tool list.
- Locked-source `packages/coding-agent/test/agent-session-runtime-role.test.ts`: missing orchestrator capability and capability on a child session.

## Known gaps (current cycle)

No realistic typed-input branch in this module remains open. Invalid JavaScript value shapes are outside the native typed API contract.

## Out of scope

The tool-name set's standalone and child role policy is specified by [tool capabilities](tool-capabilities.md). SDK construction and session lifecycle consumers remain in their own module rows.
