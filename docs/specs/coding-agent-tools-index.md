# Built-in tools index

`packages/coding-agent/src/core/tools/index.ts` defines the built-in tool registry and factory groups. The native registry is `crates/pi-coding-agent-tools/src/core/tools/mod.rs`.

## What it must do

### Registry and dispatch
- [x] Expose the 18 registered tool names in source order: `read`, `bash`, `edit`, `write`, `grep`, `find`, `ls`, `outline`, `symbol`, `references`, `end_turn`, `change_working_directory`, `resume_session`, `search_current_session_history`, `list_sessions`, `channel_post`, `ask_questions`, and `ask_supervisor`.
- [x] Keep the default active-name list and all-name collection in that order. `broadcast` is not registered.
- [x] Create one definition or executable tool for each registered name. Returned tool names and definition ordering match the registry.

### Reload behavior
- [ ] During registry reload, preserve active names in order, add default names that were not in the previous registry, leave previously available but inactive tools disabled, and restrict new defaults to `initialActiveToolNames` when it is set. The `AgentSession` caller is owned by the core-modes lane.

### Groups and executable availability
- [x] `createCodingTools` returns read, bash, edit, and write tools; `createReadOnlyTools` returns read, grep, find, ls, outline, symbol, and references.
- [x] `createReadOnlyToolDefinitions` and `createAllToolDefinitions` return their definitions in source order.
- [x] If `code-index` is unavailable, hide only outline, symbol, and references. Injected code-index operations bypass the availability check.

## How it works

- [Index traceability](../porting/traceability/coding-agent-tools-index.md) maps the source branches and Rust factories.
- [Tool definition wrapper](tool-definition-wrapper.md) covers per-tool wrapping, execution context, and result spill behavior.

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/mod.rs` — registry names, reload helper, options, dispatch, groups, and executable filtering.
- `oracle/coding-agent-tools-index-oracle.ts` — current-pin factory oracle used by the Rust integration test.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_tools_index.rs`
- `crates/pi-coding-agent/tests/differential_session_tools.rs`

## Known gaps (current cycle)

- [ ] Full definition metadata for `resume_session`, `search_current_session_history`, `channel_post`, `ask_questions`, and `ask_supervisor` is checked with each tool's own source row. The index differential still checks their registered names and order.

## Out of scope

- Type-only generic changes to TypeScript `Tool`/`ToolDef` have no native runtime behavior.
- Unknown string names are outside the typed Rust `ToolName` API; `ToolName::from_name` returns `None`.
- The removed `createCodingToolDefinitions` and `createAllTools` exports have no compatibility aliases.
