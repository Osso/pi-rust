# Built-in tools index

`packages/coding-agent/src/core/tools/index.ts` defines the built-in tool registry and factory groups. The native registry is `crates/pi-coding-agent-tools/src/core/tools/mod.rs`.

## What it must do

### Registry and dispatch
- [x] Expose the 19 registered tool names in source order: `read`, `bash`, `edit`, `write`, `grep`, `find`, `ls`, `outline`, `symbol`, `references`, `end_turn`, `change_working_directory`, `resume_session`, `search_current_session_history`, `list_sessions`, `channel_post`, `ask_questions`, `ask_supervisor`, and `answer_user_question`.
- [x] Keep the default active-name list and all-name collection in that order. `broadcast` is not registered.
- [x] Create one definition or executable tool for each registered name. Name arrays place `answer_user_question` after `ask_supervisor`; the all-definitions object preserves its source property order, where `answer_user_question` precedes `ask_supervisor`.

### Reload behavior
- [x] The pure reload helper preserves active names in order, adds only default names missing from the previous registry, leaves previously available but inactive tools disabled, and restricts new defaults to `initialActiveToolNames` when set.
- [ ] The `AgentSession` caller uses the helper during reload; this caller is owned by the core-modes lane.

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

- [ ] The `AgentSession` caller applies the helper on reload; core-modes owns this caller.
- [ ] Full definition metadata for `resume_session`, `search_current_session_history`, `channel_post`, `ask_questions`, and `ask_supervisor` is checked with each tool's own source row. The index differential still checks their registered names and order.

## Out of scope

- Type-only generic changes to TypeScript `Tool`/`ToolDef` have no native runtime behavior.
- Unknown string names are outside the typed Rust `ToolName` API; `ToolName::from_name` returns `None`.
- The removed `createCodingToolDefinitions` and `createAllTools` exports have no compatibility aliases.
