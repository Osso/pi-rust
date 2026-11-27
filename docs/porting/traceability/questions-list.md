# Questions list component

Pinned source: `packages/coding-agent/src/cli/questions-list.ts` at `e731bb033`. Native implementation: `crates/pi-coding-agent/src/cli/questions_list.rs`. Contract: [question center](../../specs/question-center.md).

| Source behavior | Native mapping and proof |
| --- | --- |
| Session label, question/answer cells, direction, answer source, and age | `question_cells`, `session_label`, `answer_source`, `agent_questions_text`, `chosen_answers`, and `format_age`. **VERIFIED (Rust):** tests assert a remote named user-question row, whitespace compaction, answer source, and the `now`/minute/hour/day/invalid-date age values. |
| Width-fitting table and action rows | `column_widths`, `table_line`, `render_table`, and `render`. **VERIFIED (Rust):** `rendered_table_fits_the_terminal_width_and_shows_answered_user_rows` checks every rendered line against the terminal width and checks visible content. |
| Key navigation, confirm, quit, and stable selection during updates | `handle_input`, `confirm`, and `update`. **VERIFIED (Rust):** `selection_uses_question_keys_and_survives_inserted_rows` navigates to a concrete row, inserts a newer row, and confirms the original selected reference. |
