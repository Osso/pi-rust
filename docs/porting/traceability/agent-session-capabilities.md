# Traceability: `agent-session-capabilities.ts`

Source: `packages/coding-agent/src/core/agent-session-capabilities.ts` at locked pin `258073c32` (66 lines). Native behavior is already represented in `crates/pi-coding-agent-core/src/core/agent_session.rs`; the disabled-tool set is in `crates/pi-coding-agent-data/src/core/tool_capabilities.rs`. Contract: [AgentSession capabilities](../../specs/agent-session-capabilities.md).

| Frozen export / branch | Native behavior | Proof |
|---|---|---|
| `MultiAgentRuntimeRole` | `MultiAgentRuntimeRole` enum preserves `standalone`, `orchestrator`, `child`, and `observer`. | `capabilities_tests::issued_execution_capability_is_required_only_for_orchestrators`; public construction call sites in `main.rs` and `architect/main.rs` |
| `createMultiAgentExecutionCapability` | `create_multi_agent_execution_capability` returns the opaque capability. The private Rust field prevents callers from fabricating one; the public factory is the issuance boundary. | Frozen `agent-session-runtime-role.test.ts`; native issued-token acceptance and missing-token rejection test |
| `validateMultiAgentRuntimeRole` | Default role is standalone; only orchestrator accepts a capability; an orchestrator without one and every other role with one return the frozen error text. | Native role test covers missing/issued orchestrator token and invalid token use for all non-orchestrator roles; frozen runtime-role test covers the public session-construction rejection cases |
| `assertStandaloneWorkerOptions` early return and persisted-session error | `assert_standalone_worker_options` skips checks unless `no_supervisor`, then rejects persisted sessions before orchestration fields. | Actual-source differential over absent/false/true `noSupervisor`, persisted sessions, and persisted-plus-orchestration conflict |
| `assertStandaloneWorkerOptions` orchestration truthiness | Native typed fields represent store/capability/boolean presence and non-empty string IDs; empty IDs do not trigger the orchestration error. | `standalone_partial_config_validation_and_capability_order_match_frozen` compares each source/native result and exact error order |
| `isAllowedSessionTool` | `is_allowed_session_tool` denies standalone-disabled tools first, always permits `end_turn` next, then checks allow and exclude sets. | `capabilities_tests::session_tool_filter_preserves_standalone_and_end_turn_precedence`; actual-source differential checks the standalone-disabled list |

The Rust capability type is intentionally opaque rather than a runtime `WeakSet`: safe external Rust callers can obtain it only through the factory, and its type is passed through SDK/session construction. This preserves the frozen authority boundary without adding a runtime identity carrier. The shared JavaScript object identity rule does not authorize constructing a capability value.

Focused proof on 2026-11-24: both native capability/tool tests pass individually; the actual-source standalone-worker differential passes 1/1 (`/tmp/claude/session-capabilities-differential.out`). No production change was required for this extracted module; its frozen branches were already ported in the session implementation. Manual changed-line review not applicable. Formatting/inventory results are recorded in the lane ledger.

Typed Rust APIs exclude malformed runtime input shapes. The public frozen test module is separate from the runtime role validation helper; the current tests exercise both observable session-construction errors and native role branches.
