# `effort` extension traceability

Common pin: `4f9e6f8a4`. Source: `packages/coding-agent/extensions/effort/src/index.ts`. Rust:
`crates/pi-coding-agent-extensions/src/bundled_extensions/effort/mod.rs`.

| TypeScript symbol / branch | Rust item | Proof |
|---|---|---|
| `default` factory registering `effort` and `multi-agent` | `effort_extension`, `register_delegation_control`, `register` | `bundled_commands.rs::effort_registers_command_and_opens_selector`; differential `commandDescriptions` |
| `getEffortLevels` (`getSupportedThinkingLevels`) | `get_effort_levels` reusing `agent_session::thinking_level_from_model` | differential `select-high`, `unsupported`; behavioral tests |
| `formatEffortLevels` | `format_effort_levels` | differential `unsupported` message |
| `findSelectedEffort` (`level === effort.toLowerCase()`) | `find_selected_effort` | differential `set-high`, `unsupported` |
| `updateDelegationTools`: remove twelve tool names including `rename_agent` and `set_agent_model`, remember/dedupe/restore in insertion order | `update_delegation_tools` | differential `disable-tools`, `restore-tools`, `disabled-reactivate-thinking`; compacted restore test |
| `parseMultiAgentMode` | `parse_multi_agent_mode` | differential `explicit-policy`, `invalid-mode` |
| `restoreDelegationMode` (newest valid custom entry wins across compacted ancestors, default proactive) | `restore_delegation_mode` | differential `restore-explicit`; branch and compacted-history behavioral tests |
| `persistDelegationMode` (`multi-agent-mode`, `{mode}`) | `persist_delegation_mode` | differential `explicit-policy`, `ultra` |
| `updateDelegationStatus` (dim prefix + mode) | `update_delegation_status` | differential `status`; behavioral `effort_status_dims_only_the_prefix` |
| `policyText` / `removeDelegationPolicy` / `injectDelegationPolicy` | `policy_text`, `remove_delegation_policy`, `inject_delegation_policy` | differential `explicit-policy`, `restore-explicit`, `ultra` |
| `applyDelegationMode` / `setDelegationMode` (owner ultra→max when disabled) | `apply_delegation_mode`, `set_delegation_mode` | differential `explicit-from-ultra`; behavioral tests for owner and viewed-child targets |
| `handleDelegationCommand` (child guard, selector, invalid mode) | `handle_delegation_command` | differential `child`, `selector-mode`, `invalid-mode` |
| `handleEffortCommand` (no model, selector, invalid effort) | `handle_effort_command` | differential `select-high`, `no-model`, `cancel-select`, `unsupported` |
| `setEffort` (set the context target first; activate proactive only when owner level is ultra) | `set_effort` | differential `ultra`; behavioral viewed-child test |
| `session_start` / `session_tree` restore + status | handlers in `register_delegation_control` | differential `restore-last-valid-tree`, `restore-explicit`, `status` |
| `thinking_level_select` ultra reactivation | `on_thinking_level_select` | differential `thinking-ultra` |
| `before_agent_start` policy injection / child no-op | `on_before_agent_start` | differential `explicit-policy`, `restore-explicit`, `ultra`, `child` |

## Discrepancies / gaps

- `ctx.setThinkingLevel` is provided by the `ExtensionContext` callback added in
  `261b879`; the value is the agent-core `ThinkingLevel` enum.
- Both session-start and session-tree events are driven by the frozen differential.
- Status coloring uses `try_current_theme()` and returns the source's
  `Theme not initialized. Call initTheme() first.` as a handler error, matching
  the runner's caught throw before `initTheme` (for example `pi extensions`).

## Current-pin disabled mode (2026-10-25)

Frozen modes are `proactive`/`disabled`, not `explicit`; proactive displays as
`active`. Disabled removes the policy block rather than injecting an explicit
permission policy. It removes the frozen ten subagent tool names, remembers
removed names in first-seen order, and restores them once (deduplicated) when
proactive is selected. Mode persistence precedes tool updates and status.
Selecting ultra reactivates delegation; disabling ultra retains max reasoning.
The differential adds real tool-state callbacks and exact final active tools /
setActiveTools traces, including duplicate input tool names and restore order.
Existing explicit cases remain and now prove the frozen invalid-mode warning.
Direct disabled-mode policy/notification expectations use frozen-probed values.
RED: the old implementation kept tools, accepted explicit and injected policy.

## Whole-module re-pin audit

The current frozen source and all native functions/hooks were compared after the triage disabled-mode fix. Five additional cases cover session-tree restore (last valid matching entry), requires-agent-id child behavior including child ultra, disabled-to-proactive thinking event, selector cancellation, and multiple policy blocks with surrounding raw UTF-16. These join the 18 existing frozen cases and focused native command tests. No additional production change was needed. Gap: pathological inputs and runtime fault/scheduling shapes follow the shared parity exclusions.

GREEN at `56bf2bcc6`: 13 focused tests pass (23 frozen handler cases plus 12 native tests), `/tmp/bundled-effort-green.log`; no production change beyond the merged triage fix.

## Re-pin to `258073c32` (2026-11-24)

Restoration now uses `read_session_history_reverse` and returns the newest valid saved mode across compacted ancestors. `SUBAGENT_TOOLS` adds `rename_agent`. `set_delegation_mode` reads/sets the owning `ExtensionApi` thinking level, while `set_effort` first writes to `ExtensionContext` and enables proactive mode only when the owner is ultra. Restored disabled mode maps owner ultra to max on both session start and session tree. `effort_restores_compacted_disabled_mode_and_hides_subagent_tools` checks reopened history, tool removal, owner `ultra`→`max`, and both session-start/tree restoration. `effort_uses_owner_thinking_level_when_command_targets_a_viewed_child` distinguishes owner and child state. Both pass with the 23-case frozen differential and the 29-test `bundled_commands` module.

## Re-pin to `e731bb033` (2026-11-26)

**VERIFIED (pinned source diff + Rust differential/native tests):** disabled delegation also removes `set_agent_model` from active tools and restores it when proactive mode returns. The `disable-tools`/`restore-tools` differential cases and compacted disabled-mode test now include the tool.
