# Interactive name and inventory commands

Display session names and current tool and extension inventories.

## What it must do

- [x] `/name` without an argument shows the current nonempty name, otherwise `Usage: /name <name>`. Setting a name shows the stored name and the literal JSON-quoted normalization warning when it differs from the requested trimmed text.
- [x] `/unname` clears metadata and appends `Session name removed`, including repeated calls. Name setters retain normal session-info events; handlers do not update terminal titles independently of those events. Setter failures propagate unchanged to the caller.
- [x] `/tools` and `/extensions` append the shared CLI inventory text, using one formatter authority. Repeated commands append output instead of replacing a coalesced status. Active tools and loaded extension metadata are read at each call.

## Tests asserting this spec

`crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests_commands.rs`:

- `name_commands_persist_and_append_messages` — usage, name normalization, current-name query, persisted metadata reopened from disk, session-info subscription, repeated removal and unchanged terminal titles.
- `inventory_commands_append_current_inventory` — consecutive commands append output, tool activity changes and populated/empty extension inventories.

Both tests use an isolated native process via `tests/support/interactive_display_commands.rs`.

## Known gaps

- Name setter failure propagation, the NUL-containing name's exact persisted value, and every session-info event after normalization and removal lack direct assertions.
- Complete inventory row contents and wrap behavior at narrow terminal widths are not asserted. The full frozen frame comparison is obsolete after 5885d8c56.

## Boundaries

This proves handler behavior, not whole-mode event routing. No external state or dependencies are added.
