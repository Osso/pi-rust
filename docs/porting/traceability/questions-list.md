# Questions list component

Pinned source: `packages/coding-agent/src/cli/questions-list.ts` at `4d836f6c5`. Native implementation: `crates/pi-coding-agent/src/cli/questions_list.rs`. Contract: [question center](../../specs/question-center.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| Session label, question/answer cells, direction, answer source, and age | `question_cells`, `session_label`, `answer_source`, `agent_questions_text`, `chosen_answers`, and `format_age`. **VERIFIED (Rust):** tests assert a remote named user-question row, whitespace compaction, answer source, and the `now`/minute/hour/day/invalid-date age values. |
| Width-fitting table and empty-state text, without selectable action rows | `column_widths`, `table_line`, `render_table`, and `render`. **VERIFIED (Rust):** `rendered_table_fits_the_terminal_width_and_shows_answered_user_rows` checks every rendered line against the terminal width and checks visible content. |
| Key navigation, confirm, Escape cancellation, and stable selection during updates | `handle_input`, `confirm`, and `update`. Empty lists ignore navigation and confirm; Escape calls cancel. **VERIFIED (Rust):** `empty_list_has_no_quit_action_and_escape_cancels` checks these behaviors; `selection_uses_question_keys_and_survives_inserted_rows` preserves a selected reference after insertion. |

Bug hunt 2026-11-28: the selected row marker is accent-colored like frozen renderTable (questions-list.ts:237-240). Proof: `rendered_table_fits_the_terminal_width_and_shows_answered_user_rows`.
- Bug-hunt fix (w38): capped session/source/answer columns use `min(content, max(min, ratio))` like frozen. Test `short_capped_columns_keep_their_content_width`.
