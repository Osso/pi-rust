# Tool capability names

## What it must do

- [ ] Export child-disabled names in source order: `agent_viewer`, `answer_question`, `answer_user_question`, `attach_session_agent`, `close_agent`, `set_agent_model`, `rename_agent`, `steer_agent`, `wait_agent`.
- [x] Export supervisor-only names in order: `ask_supervisor`, `manage_goal`.
- [x] Build the standalone-disabled set in insertion order: child-disabled names, supervisor-only names, then `spawn_agent`, `list_agents`, `send_agent_message`, `contact_parent`, `list_sessions`, `channel_post`, `resume_session`.
- [x] Preserve membership without case folding, trimming, or treating prototype-property names as members.
- Child sessions allow `list_agents` and `spawn_agent`; they remain unavailable to standalone workers. Child factory exclusions also include `change_working_directory` and `set_session_name`.

The 2026-10-26 `broadcast` decision now matches pin `258073c32`: `broadcast` is absent from both the native standalone set and the frozen source.

## How it works

The module has three data exports and no input functions. Rust arrays and an immutable `LazyLock<IndexSet<&str>>` retain the exact literals and iteration order. Built-in consumers read these values without mutation. [Full map](../porting/traceability/tool-capabilities.md).

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/tool_capabilities.rs`: the two arrays and ordered standalone set.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/session_factories.rs`: child profile tools, control tools and additional child-only exclusions.
- `oracle/coding-agent-core-leaves-oracle.ts`: actual pinned module export/order/membership snapshot.
- `crates/pi-coding-agent/tests/differential_core_leaves.rs`: whole-module comparison.

## Tests asserting this spec

`differential_core_leaves::all_tool_capability_exports_and_membership_match_frozen` compares all three exports and concrete lookups. `core_constants::exposes_tool_capability_constants` checks the exported array order; `agents_core_session_factories::child_agent_tools_append_control_tools_in_order` checks that child sessions receive the exclusion.

## Known gaps (current cycle)

- [ ] The e731bb033 `answer_user_question` child exclusion is ported; its frozen capability and child-factory tests are pending.
- The child-history and `end_design` custom tools are tracked under [child tools](../porting/traceability/child-response.md).

## Out of scope

Changing session, architect, or agents-core runtime filtering beyond the current child-factory contract; shared runtime APIs, new dependencies and operational state.
