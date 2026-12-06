# Interactive name and inventory commands

Display session names and current tool and extension inventories.

## What it must do

- [x] `/name` without an argument shows the current nonempty name, otherwise `Usage: /name <name>`. Setting a name shows the stored name and the literal JSON-quoted normalization warning when it differs from the requested trimmed text.
- [x] `/unname` clears metadata and appends `Session name removed`, including repeated calls. Name setters retain normal session-info events; handlers do not update terminal titles independently of those events. Setter failures propagate unchanged to the caller.
- [x] `/tools` and `/extensions` append the shared CLI inventory text, using one formatter authority. Repeated commands append output instead of replacing a coalesced status. Active tools and loaded extension metadata are read at each call.

## Tests asserting this spec

`crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests_commands.rs`:

- `name_commands_persist_and_append_messages` — usage, name normalization, current-name query, exact persisted names (including an embedded NUL) reopened from disk, complete session-info event sequences, repeated removal and unchanged terminal titles.
- `name_commands_propagate_metadata_write_errors` — failed name and unname writes to an invalid metadata database return the storage error without changing the name, appending output or emitting a session-info event.
- `inventory_commands_append_current_inventory` — consecutive commands append output, tool activity changes and populated/empty extension inventories.
- `inventory_commands_render_complete_rows_and_wrapping` — exact visible inventory rows at widths 25 and 120, including inactive tools and repeated inventories.

The tests use isolated native processes via `tests/support/interactive_display_commands.rs`. Native expected text is in `command_frames/` beside the parent tests. Full frozen frame comparison is obsolete after 5885d8c56.

## Boundaries

This proves handler behavior, not whole-mode event routing. No external state or dependencies are added.
