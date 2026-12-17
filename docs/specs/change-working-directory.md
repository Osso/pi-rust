# Change working directory tool

Match `packages/coding-agent/src/core/tools/change-working-directory.ts` at pinned `e731bb033`, re-pinned from `258073c32`.

- Sequential tool; reject child runtimes before target validation. Any agent ID (an empty one included) or the required-agent-ID flag identifies a child (`ExtensionContext::is_child_agent_runtime`, fail-closed; user decision 2026-12-07).
- Require exactly one nonempty path or ID. Preserve path whitespace; trim ID whitespace. Explicit null and non-string fields fail the source validation; they are not treated as absent.
- Resolve a direct path relative to context cwd. For an ID, use the shared session lookup, reject the current session, then use a nonempty current control-database metadata cwd first, otherwise the initial JSONL-header cwd; do not modify that session.
- Require an existing directory: existence check, then a separate real stat, then directory classification. Stat failures retain native Node fields in the helper and propagate their exact message through the existing message-only ToolError boundary. Preserve original UTF-16 values in diagnostics, relocation, result content and details; encode only at the filesystem boundary.
- Schedule relocation with the current tool-call ID. Return terminating text and `previousCwd`, `cwd`, `source`, optional `sessionId` details. Actual session transition remains runtime-owned.
- Relocation keeps the session's system prompt byte-identical, so the provider prompt cache survives (user decision 2026-12-17, relayed by Maintenance). The relocated session reuses the previous prompt inputs (cwd line, project context files, skills, rules, custom and appended prompt). Tools stay live. The prompt-shaping extensions `bwrap` and `docs-tree-context` read the cwd from `system_prompt_options`, not from the session cwd. One `cwd_changed` custom message gives the model the new cwd, followed by a `<project_instructions>` block for each context file that the new cwd adds or changes. A restart builds the prompt from the current cwd. Test: `agent_session_runtime::part_2::relocation_keeps_the_system_prompt_and_sends_new_project_context_in_cwd_changed`.
- Call renderer selects path, ID or `target`. Result renderer joins text blocks only and styles nonempty output by result error status. Reuse the prior Text component; incompatible retained components throw the frozen native TypeError rather than being replaced.

Native contexts always provide the relocation method, as does frozen runner.ts:519-525. Missing-method custom JavaScript contexts are excluded from the typed API, accepted 2026-10-24.

[Traceability](../porting/traceability/change-working-directory.md) records proofs and remaining scope.
