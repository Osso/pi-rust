# Agents-core `rename_agent` — frozen 258073c32

Source: `packages/coding-agent/extensions/agents-core/src/agent-name-tool.ts`; store method: `packages/coding-agent/src/core/multi-agent-store.ts`; regression: `packages/coding-agent/test/suite/rename-agent.test.ts`.

## Source behavior and Rust mapping

| Frozen behavior | Rust item | Proof |
|---|---|---|
| `registerRenameAgentTool` adds `rename_agent` after the runtime tools, with the pinned label, description, schema and no-approval metadata. | `agents_core::agent_name_tool::register_rename_agent_tool`, called by `runtime::multi_agent_extension` after mailbox registration. | `differential_agents_core_deterministic::registration_metadata_matches_the_pinned_typescript_registration`; `agents_core_runtime::registration_exposes_the_source_tools_and_commands`. |
| `renameAgent` rejects child and agent-ID-required contexts before checking the store; a missing store and unknown ID use their exact errors. | `agents_core::agent_name_tool::rename_agent`. | `agents_core_runtime::rename_agent_tool_guards_child_context_and_store_presence`. |
| The store rejects blank names and control or line-separator units before lookup, reports an unknown ID before requiring persistence, then trims the name and updates the persisted and in-memory snapshot. It samples the metadata-update clock before the write, notifies update listeners, and preserves other agent fields and the stored timestamp. | `MultiAgentStore::rename_agent` in `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs`. | `agents_core_runtime::rename_agent_store_validates_before_lookup_and_requires_persistence`; `agents_core_runtime::rename_agent_propagates_clock_failure_before_persistence`; `agents_core_runtime::rename_agent_tool_trims_name_and_preserves_child_identity`. |
| The tool returns `Renamed <id> to <JSON-stringified-name>.` and details with `agentId` and `displayName`. | `agents_core::agent_name_tool::rename_agent`. | `agents_core_runtime::rename_agent_tool_trims_name_and_preserves_child_identity`. |
| Pinned TypeScript and Rust read the name written by the other implementation from the same persisted control DB/session row. | `MultiAgentStore::rename_agent` and the existing `read_multi_agent_agent` boundary. | `agents_core_runtime::rename_agent_persistence_roundtrips_bidirectionally_with_frozen_typescript`. |
| Child-session options include `rename_agent` in `exclude_tools`; a direct child handler call is also refused. | `session_factories::create_child_agent_session_options` carries the exclusion; the tool handler checks child context. | `agents_core_session_factories::child_agent_tools_append_control_tools_in_order`; `agents_core_runtime::rename_agent_tool_guards_child_context_and_store_presence`. |

VERIFIED: the persisted display name crosses TypeScript-to-Rust and Rust-to-TypeScript in the same DB row. The `multi-agent-store.ts` coverage row remains open for its other re-pin branches; this trace closes only `renameAgent`.
