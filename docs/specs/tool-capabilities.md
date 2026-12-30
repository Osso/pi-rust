# Tool capability names

## What it must do

- [x] Export child-disabled names in source order: `agent_viewer`, `answer_question`, `answer_user_question`, `attach_session_agent`, `close_agent`, `set_agent_model`, `rename_agent`, `steer_agent`, `manage_questions`.
- [x] Export supervisor-only names in order: `ask_supervisor`, `manage_goal`.
- [x] Keep `answer_question` and `set_agent_model` in the exported child-disabled names and in the standalone exclusions. The child factory keeps both available to [foremen](foreman.md#work-and-report), not for other child profiles.
- Child sessions allow `list_agents` and `spawn_agent`; they remain unavailable to standalone workers. Child factory exclusions also include `change_working_directory`, `set_session_name`, `restart_self` and `resume_session`; the last two always fail in a child, so child sessions do not get them, while standalone workers keep `restart_self` (QA r145 EEC O2, user decision 2026-12-11; `agents_core_session_factories::child_session_active_tools_exclude_resume_session_and_restart_self`).

The standalone-disabled set excludes `broadcast`.
- [x] 2026-12-30: only main sessions and foremen get `loop` and `channel_post` (`channel_post`: user decision 2026-12-30); other child sessions report to their parent with `contact_parent`. In about 19,500 child sessions in two weeks, children other than foremen called `loop` 4 times and `channel_post` 9 times.
- [x] Build the standalone-disabled set in insertion order: child-disabled names, supervisor-only names, then `wait_agent`, `spawn_agent`, `list_agents`, `send_agent_message`, `contact_parent`, `list_sessions`, `channel_post`, `resume_session`.
- [x] Preserve membership without case folding, trimming, or treating prototype-property names as members.

## How it works

The module has three data exports and no input functions. Rust arrays and an immutable `LazyLock<IndexSet<&str>>` retain the exact literals and iteration order. Built-in consumers read these values without mutation. [Full map](../porting/traceability/tool-capabilities.md).

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/tool_capabilities.rs`: the two arrays and ordered standalone set.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/session_factories.rs` and `session_factories/profile.rs`: child profile tools, control tools and additional child-only exclusions.
- `crates/pi-coding-agent/tests/core_constants.rs::exposes_tool_capability_constants`.

## Tests asserting this spec

`core_constants::exposes_tool_capability_constants` checks the two exported array orders; `agents_core_session_factories::child_agent_tools_append_control_tools_in_order` checks the ordinary child exclusions. `agents_core_session_factories::foreman_receives_goal_and_parent_reporting_guidance_and_can_answer_its_children` checks the foreman exception.
- `crates/pi-coding-agent-data/src/core/tool_capabilities.rs::tests::standalone_disabled_tools_have_exact_order_and_membership`: exact ordered list and negative membership cases for case, whitespace, and prototype names.

## Out of scope

Changing session, architect, or agents-core runtime filtering beyond the current child-factory contract; shared runtime APIs, new dependencies and operational state. The child-history and `end_design` custom tools are tracked under [child tools](../porting/traceability/child-response.md).
