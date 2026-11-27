# Built-in tools index

## Re-pin delta: `4f9e6f8a4..258073c32`

- VERIFIED: the pin removes `broadcast` from public exports, the `ToolName` union, active/all-name collections, and both definition/tool dispatchers. Rust already has the exact 18-name registry; the current-pin differential now checks it without masking `broadcast`.
- VERIFIED: the pin removes `createCodingToolDefinitions` and `createAllTools`, while retaining `createCodingTools`, `createReadOnlyTools`, `createReadOnlyToolDefinitions`, and `createAllToolDefinitions`. The unused Rust mirrors `create_coding_tool_definitions` and `create_all_tools` were removed; repository call-site search found only their old tests.
- The generic `Tool = AgentTool<any>` / `ToolDef = ToolDefinition<any, any>` tightening is type-only; Rust has no corresponding runtime state.
- The in-repo TypeScript oracle now derives the coding group from current `createCodingTools`; it no longer calls a helper removed by the pin.
- `differential_tools_index` checks names and order for all 18 entries and compares stable metadata for completed tool rows. It defers full definition metadata for `resume_session`, `search_current_session_history`, `channel_post`, `ask_questions`, and `ask_supervisor` to those assigned rows.

Frozen common-pin map: `packages/coding-agent/src/core/tools/index.ts` at `4f9e6f8a4`.
Current source pin: `e731bb033`; re-pin delta: `258073c32..e731bb033`.
Rust: `crates/pi-coding-agent-tools/src/core/tools/mod.rs` and its public tool submodules.

| Frozen lines | Symbols/branches | Proof |
|---|---|---|
| 1–132 | Tool factories/types and truncation/file-mutation exports | Public Rust tool submodules, shared truncation exports; per-module traceability |
| 166–229 | ToolName, allToolNames, DEFAULT_ACTIVE_TOOL_NAMES, fixed source order; 18 names, no broadcast | `differential_tools_index::tools_index_factories_match_the_pinned_typescript_source`, `tool_name_round_trips_the_source_names` |
| 231–240 | ToolsOptions (read/bash/edit/write/search/codeIndex operation injection) | Native option records; factory differential and injected-code-index availability proof |
| 243–286 | createToolDefinition dispatches the 18 registered names | Current-pin definition-name/order proof; stable metadata differential excludes five pending tool-specific rows listed above |
| 288–331 | createTool: native direct tools and context-free coordination definitions; no broadcast branch | Native factory name/order proof plus `standalone_tool_factories_preserve_undefined_context` compares the eight current coordination results/errors to frozen |
| 333–376 | Read-only/all definition groups remain; `createCodingToolDefinitions` is removed in 258073c32 | Definition factory differential compares retained groups and object key order; coding group uses `createCodingTools` |
| 378–387 | createToolDefinitionsForAvailableExecutables: injected operations bypass lookup; otherwise remove only outline/symbol/references when code-index unavailable | `executable_availability_filters_only_noninjected_code_index_tools`: controlled PATH subprocesses with missing/non-executable/executable file and both injection states, direct frozen differential |
| 389–432 | `createCodingTools` and `createReadOnlyTools` remain; `createAllTools` is removed in 258073c32 | `tool_factories_return_the_source_names_in_order` creates each registered tool directly; no Rust `create_all_tools` compatibility helper |

The `4f9e6f8a4..258073c32` delta has no runtime `constrainedSampling` change; the `Tool`/`ToolDef` generic tightening is type-only. The index-level current-pin differential leaves prompt/schema details for five pending tool rows to their own proof; it still checks all registry names/order and returned definition names.

Optional-context/preparation carrier details and native-extension exclusions: [tool-definition-wrapper](tool-definition-wrapper.md). Windows executable rules are the approved gap in [executable](executable.md).

Typed ToolName excludes the switch default's invalid runtime name. ToolName::from_name returns None for unknown input. Built-in consumers only read the frozen name collections; native owned copies/constant enumeration follow the approved owned-value deviation.

AgentSession consumer integration (frozen agent-session.ts:5551–5579) is a separate bounded commit with real registry/deleted-cwd behavioral tests. No source bugs classified.

## Re-pin delta: `258073c32..e731bb033`

- VERIFIED (source commit `6d7ee9247`; changed test `packages/coding-agent/test/code-index-tools.test.ts`): the source adds `getReloadActiveToolNames`, which adds default names missing from the previous registry, preserves active-name insertion order, does not re-enable previously available inactive names, and applies `initialActiveToolNames` only to new additions.
- VERIFIED: Rust `get_reload_active_tool_names` in `crates/pi-coding-agent-tools/src/core/tools/mod.rs` matches the pinned helper in `reload_helper_matches_the_pinned_typescript_source`; the differential passes 1/1 with default-addition/disabled-preservation and initial-profile fixtures.
- VERIFIED (core-modes integration): `AgentSession::reload` calls this shared helper with the prior registry names, current active names, and initial profile. The controlled-PATH `session_updates_code_index_tools_when_executable_availability_changes` test proves a newly available code-index group activates, a disabled group stays disabled, and removal updates the registry. The helper differential passes 1/1 at `/tmp/pi-rust-repin3/core-modes/tools_index_reload_helper-reload-helper.log`; the session integration passes 1/1 at `/tmp/pi-rust-repin3/core-modes/session_reload_integration-reload-helper.log`.
- VERIFIED (source commit `0db224996`; changed tests `packages/coding-agent/test/suite/user-questions.test.ts` and `packages/coding-agent/test/user-questions.test.ts`): `answer_user_question` is added to the source type/name/default collections, `createToolDefinition`, `createTool`, and `createAllToolDefinitions`. `differential_tools_index` passes 6 tests with one ignored, including the direct reload-helper differential. Rust includes it in the 19-name collections and preserves source object-key order, where `answer_user_question` precedes `ask_supervisor` even though both name arrays place it after `ask_supervisor`. Core-modes also owns the completed reload-caller integration noted above.
