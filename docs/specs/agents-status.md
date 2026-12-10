# Agents status

- Register the `agents-status` widget on session start only when a store is supplied.
- Show active agents and terminal agents updated less than ten seconds ago. Place visible children beneath visible parents; sort siblings by lifecycle priority and then newest updated timestamp.
- Show at most ten rows, with a count of hidden rows. Preserve frozen icons, theme roles, elapsed duration, column caps, whitespace normalization and width truncation. Keep one visible column between activity and elapsed time.
- Refresh this component on store updates and every second while rows are visible, including the final update that hides expired rows. Dispose its timer and subscription when the component is removed.
- Use the source-equivalent targeted TUI render request, not unconditional full-widget reconstruction.
- The `/agents` switcher reads the agent store on every render, so an open switcher shows lifecycle changes as the widget does; the highlighted agent stays highlighted while it is listed (QA r87; `ui_tests::child_agent_fixture::open_agent_switcher_shows_a_child_finishing`).

[Module proof](../porting/traceability/agents-status.md).
