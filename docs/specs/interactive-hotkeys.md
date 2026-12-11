# Interactive hotkeys

Frozen `interactive-mode.ts:7540–7661` at the [common pin](../porting/source-lock.json) defines `/hotkeys`.

## Contract

- Render the complete Navigation, Editing and Other Markdown tables using effective keybinding displays, followed by registered extension shortcuts in resolved order.
- The Other table includes the effective `app.tool.background` key with the action `Detach running tool to background`.
- Extension descriptions preserve arbitrary UTF-16. Missing descriptions use the extension path; empty descriptions remain empty.
- A row lists only the bound keys of its actions; a row whose actions have no key shows `(unbound)` as the key, never an empty code span (QA r146 EEF-1, `ui_tests_commands::hotkeys_show_unbound_actions_without_empty_key_text`).
- A `|` in a key or description is escaped so it stays in its cell; a key bound to `|` still shows its action (`hotkeys_keep_a_pipe_key_and_description_inside_their_cells`).
- Append a spacer, border, accented bold heading, spacer, Markdown with horizontal/vertical padding 1, and closing border; request rendering.
- Preserve the frozen platform-specific newline hint; Windows execution remains outside the POSIX proof.

## Implementation and tests

- `interactive_mode.rs`: hotkey tables and command rendering.
- `ExtensionShortcut.description` and `ExtensionApi::register_shortcut`: `Option<JsString>`.
- `ui_tests_commands::hotkeys_render_every_row_at_wide_and_narrow_widths`: complete visible
  rows at 25 and 120 columns with default and custom keybindings.
- The same test covers empty and absent extension descriptions. No native test covers lone
  surrogate descriptions yet; the oracle test was deleted in 5885d8c56.

[Branch/proof map](../porting/traceability/interactive-mode.md#hotkeys-page).
