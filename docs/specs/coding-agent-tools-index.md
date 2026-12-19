# Built-in tools index

`packages/coding-agent/src/core/tools/index.ts` defines the built-in tool registry and factory groups. The native registry is `crates/pi-coding-agent-tools/src/core/tools/mod.rs`.

## What it must do

### Registry and dispatch
- [x] Expose the 19 registered tool names in source order: `read`, `bash`, `edit`, `write`, `grep`, `find`, `ls`, `outline`, `symbol`, `references`, `end_turn`, `change_working_directory`, `resume_session`, `search_current_session_history`, `list_sessions`, `channel_post`, `ask_questions`, `ask_supervisor`, and `answer_user_question`.
- [x] Keep the default active-name list and all-name collection in that order. `broadcast` is not registered.
- [x] Create one definition or executable tool for each registered name. Name arrays place `answer_user_question` after `ask_supervisor`; the all-definitions object preserves its source property order, where `answer_user_question` precedes `ask_supervisor`.

### Reload behavior
- [x] The pure reload helper preserves active names in order, adds only default names missing from the previous registry, leaves previously available but inactive tools disabled, and restricts new defaults to `initialActiveToolNames` when set.
- [x] The `AgentSession` caller uses the helper during reload.

### Groups and executable availability
- [x] `createCodingTools` returns read, bash, edit, and write tools; `createReadOnlyTools` returns read, grep, find, ls, outline, symbol, and references.
- [x] `createAllToolDefinitions` returns its definitions in source order.
- [x] If `code-index` is unavailable, hide only outline, symbol, and references. Injected code-index operations bypass the availability check.
- [x] `outline`, `symbol`, and `references` skip tool approval like `read` and `grep` (user-approved 2026-12-09). `agent_session::never_ask_deny_runs_read_only_builtins_but_blocks_write`.

### Structural search project selection
- [x] The native `symbol` and `references` tools accept an optional `path` to a project directory and pass it to `code-index` as `--path <directory>`. If `path` is omitted, `code-index` selects the project as usual from the tool's working directory.
- [x] If a `symbol` or `references` query succeeds but finds no matches, the result identifies the project searched, even when `path` is omitted.
- [x] Keep existing text search behavior unchanged. The project selected for a structural query does not change the scope of `grep` or `find`.

## How it works

- [Index traceability](../porting/traceability/coding-agent-tools-index.md) maps the source branches and Rust factories.
- [Tool definition wrapper](tool-definition-wrapper.md) covers per-tool wrapping, execution context, and result spill behavior.

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/mod.rs` — registry names, reload helper, options, dispatch, groups, and executable filtering.
- `crates/pi-coding-agent-tools/src/core/tools/code_index.rs` — native structural search tools and their `code-index` calls.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/code_index_tools.rs` — project arguments and empty results. Run `native_code_index_searches_default_and_explicit_projects` with `--ignored` and `code-index` on PATH for real cross-repository queries.

- `crates/pi-coding-agent/tests/tools_index.rs` — names, order and full definition metadata of all 19 tools against frozen.
- `crates/pi-coding-agent-core/src/core/agent_session/reload_active_tool_tests.rs::reload_keeps_the_active_tool_selection` — a real `AgentSession::reload` keeps a deactivated default tool inactive and keeps the selected order.
- `crates/pi-coding-agent/tests/session_tools.rs`

## Known gaps (current cycle)

None.

## Out of scope

- Type-only generic changes to TypeScript `Tool`/`ToolDef` have no native runtime behavior.
- Unknown string names are outside the typed Rust `ToolName` API; `ToolName::from_name` returns `None`.
- The removed `createCodingToolDefinitions` and `createAllTools` exports have no compatibility aliases.
