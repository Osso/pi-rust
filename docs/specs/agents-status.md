# Agents status

- Register the `agents-status` widget on session start only when a store is supplied.
- Show active agents and terminal agents updated less than ten seconds ago. Place visible children beneath visible parents; sort siblings by lifecycle priority and then newest updated timestamp.
- Show at most ten rows, with a count of hidden rows. Preserve frozen icons, theme roles, elapsed duration, column caps, whitespace normalization and width truncation. Keep one visible column between activity and elapsed time.
- A running agent with no current activity shows `starting`; a running background job (detached) shows `running`, since a job reports no activity while its command runs (QA r135 F7; `agents_status::a_running_background_job_shows_running_not_starting`).
- (2026-12-30, Alessio: "what's with the all the background agents?") Background jobs (detached Bash and Pyrun calls) are commands, not agents. The widget shows them after the agents with the kind `background job`. `list_agents` counts and lists them apart: `Found 1 agent and 2 background jobs.`, each job with its name and the time since it moved to the background. The footer counts them as `jobs N`, not in `agents N`. Tests: `agents_status::a_running_background_job_shows_running_not_starting`, `agents_core_shared_viewer::part_1::list_agents_lists_background_jobs_apart_from_agents`, `default_footer_extension::part_1`.
- (2026-12-30) The display name of a background job is the optional `name` parameter of `pyrun_eval` or `bash`; without it, the comment that starts the code, else its first line. It has at most 60 characters and no control characters. A remote call sends the name to its host. Test: `detached_job_runner::a_background_job_is_named_by_its_name_then_its_comment_then_its_first_line`.
- Refresh this component on store updates and every second while rows are visible, including the final update that hides expired rows. Dispose its timer and subscription when the component is removed.
- Use the source-equivalent targeted TUI render request, not unconditional full-widget reconstruction.
- The `/agents` switcher reads the agent store on every render, so an open switcher shows lifecycle changes as the widget does; the highlighted agent stays highlighted while it is listed (QA r87; `ui_tests::child_agent_fixture::open_agent_switcher_shows_a_child_finishing`).
- A switcher row cuts a long display name with `…`, measured in visible width, so the agent ID and the lifecycle always stay within the row width (QA r145 EEC O4, user decision 2026-12-11; `interactive_components::agent_switcher_truncates_a_long_name_and_keeps_the_id_and_lifecycle`).

[Module proof](../porting/traceability/agents-status.md).
