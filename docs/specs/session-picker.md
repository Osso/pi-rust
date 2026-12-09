# Session picker

The `-r`/`/resume` session picker lists sessions for the current folder or all folders and filters them with the search box (plain tokens, `"phrases"`, or `re:<regex>`). Search parsing and ranking: [traceability](../porting/traceability/session-selector-search.md).

## What it must do

- [x] When the list is empty, say why. An invalid or empty `re:` regex shows `Invalid search: <error>`. A valid search that matches nothing shows `No sessions match the search.`. Only an empty query with no sessions in scope shows `No sessions in current folder…`, `No sessions found` or the named-filter variants. Test: `interactive_components_c::session_selector_empty_message_names_the_search_problem`.
- [x] Switching to a session whose transcript (plain or archived) is missing fails with `Session not found: <path>` before `session_before_switch` handlers run: the current session stays active and no transcript is created. This applies to in-session `/resume`, RPC `switch_session` and extension switches, all through the runtime (`agent_session_runtime::switch_session_rejects_a_missing_transcript_and_keeps_the_current_session`).
- [x] Delete (`Ctrl+D`) and archive refuse a session that another live pi process or an unfinished agent still owns (the set idle archiving protects): the status line shows `Failed to delete: Session is open in another pi process; close it first` or `Archive failed: …` and the transcript stays (Supervisor-approved 2026-12-08, QA r71; `delete_and_archive_refuse_a_session_open_in_a_live_process`).
- [x] The cwd and path columns show control characters as spaces, like session names, so a folder or file name cannot send terminal control sequences (`interactive_components_c::session_selector_blanks_control_characters_in_the_cwd_column`).
- [x] When the full scope list (`◉ Current Folder | ○ All | ○ Archived`) would push the name filter and sort mode past the width, show only the active scope, so both stay visible down to about 40 columns (QA r90; `interactive_components_c::session_selector_header_keeps_sort_and_name_visible_at_50_columns`).
