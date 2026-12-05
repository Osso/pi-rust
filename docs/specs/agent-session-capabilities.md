# AgentSession capabilities

[traceability map](../porting/traceability/agent-session-capabilities.md).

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
- `crates/pi-coding-agent/tests/standalone_worker_sdk.rs::standalone_sdk_rejects_persisted_or_orchestrated_options_before_runtime_creation`: standalone option validation.
- `crates/pi-coding-agent/tests/standalone_worker_runtime.rs::standalone_runtime_rejects_persisted_manager_before_cwd_or_factory_work`: persisted-session validation order.

## Known gaps (current cycle)

No realistic typed-input branch in this module remains open. Invalid JavaScript value shapes are outside the native typed API contract.

## Out of scope

The tool-name set's standalone and child role policy is specified by [tool capabilities](tool-capabilities.md). SDK construction and session lifecycle consumers remain in their own module rows.
