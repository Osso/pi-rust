# User message rendering

Match frozen `4f9e6f8a4` `coding-agent/src/modes/interactive/components/user-message.ts`. [Traceability](../porting/traceability/interactive-user-message.md) maps source branches.

## What it must do

- [x] Render the source Markdown box, output padding and OSC133 markers exactly.
- [x] In-transit messages use dim text and a muted sending row; returning to normal removes both effects. Reapplying the same state does not change output.
- [x] Preserve raw UTF-16 text through state changes, padding and invalidation.
- [x] Expose only frozen constructor inputs: text, optional Markdown theme and output padding.

## How it works

- [Source mapping and proof](../porting/traceability/interactive-user-message.md)

## Implementation inventory

- `crates/pi-coding-agent-ui/src/modes/interactive/components/user_message.rs`: Markdown, state, styling and zone markers.

## Tests asserting this spec

- `tests/interactive_components_c.rs::user_message_transit_styles_and_label_are_reversible`: normal and dim text styles, muted sending row, Markdown text, extra height, idempotent repeat and exact restoration of the original frame.
- `tests/interactive_components_c.rs::user_message_markdown_variants_keep_box_and_zone_boundaries`: five concrete variants covering plain text, headings, bold, numbered lists, transit label, widths and zone markers.
- `tests/raw_error_consumer_components.rs::user_message_keeps_raw_units_across_padding_and_invalidation`: raw units across transitions.
- `tests/interactive_components_c.rs`: user-message padding/zone tests.

## Historical evidence

- Post-commit 437ed5c9 included differential tests since retired in 5885d8c56; current coverage is listed above.

## Out of scope

Interactive-mode scheduling and coordination visibility integration are separate Q13 modules.
