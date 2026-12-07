# Session picker

The `-r`/`/resume` session picker lists sessions for the current folder or all folders and filters them with the search box (plain tokens, `"phrases"`, or `re:<regex>`). Search parsing and ranking: [traceability](../porting/traceability/session-selector-search.md).

## What it must do

- [x] When the list is empty, say why. An invalid or empty `re:` regex shows `Invalid search: <error>`. A valid search that matches nothing shows `No sessions match the search.`. Only an empty query with no sessions in scope shows `No sessions in current folder…`, `No sessions found` or the named-filter variants. Test: `interactive_components_c::session_selector_empty_message_names_the_search_problem`.
