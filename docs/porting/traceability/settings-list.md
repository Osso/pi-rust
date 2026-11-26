# components/settings-list.ts traceability

## Q2 frozen revalidation

Pinned settings-list.ts (261 lines) audited whole. SettingItem/SettingsListTheme/options; constructor/updateValue/invalidate/render; scrolling/alignment/description/hints; navigation/cancel; values cycling/submenu callback/selection restoration/filter map to settings_list.rs. Space activates during search unless the cancel binding matches first. Search caret movement does not reset selection when the query stays the same. PageUp/PageDown move by `maxVisible`; narrow labels, empty hints and description indents fit the render width. Multi-character search input still strips spaces. `differential_settings_list` compares render/callback/submenu/search behavior against pin 258073c32; native tests prove the new branches. [Q2 proof](../q2-tui-components-proof.md).


Source: `packages/tui/src/components/settings-list.ts` (261 lines). Rust:
`crates/pi-tui/src/components/settings_list.rs`.

Tests: `crates/pi-tui/tests/settings_list.rs` (Space precedence, pagination,
caret preservation, narrow descriptions, and label alignment), plus
`crates/pi-tui/tests/differential_settings_list.rs` (search, activation,
navigation/cycling, descriptions, submenu, no-match and empty list).

## Exported symbols

| TypeScript export | Rust item | Tests |
|---|---|---|
| `interface SettingItem` | `SettingItem` | all |
| `interface SettingsListTheme` | `SettingsListTheme` (+ `plain`) | all |
| `interface SettingsListOptions` | `SettingsListOptions { enable_search }` | search tests |
| `class SettingsList` | `SettingsList` | all |
| `constructor(items, maxVisible, theme, onChange, onCancel, options?)` | `SettingsList::new` | all |
| `updateValue` | `update_value` | differential |
| `invalidate` | `Component::invalidate` (delegates to submenu) | not directly asserted |
| `render` | `Component::render` | all |
| `handleInput` | `Component::handle_input` | all |

## Branches

| TypeScript branch | Rust branch | Tests |
|---|---|---|
| submenu active → render/input delegated | `render`, `handle_key_input` | submenu differential |
| search input render + blank line | `render_main_list` | search differential |
| empty items → truncated hint (+ hint line when searching) | early return | `truncates_empty_state_and_description_to_narrow_widths`, empty-list differential |
| filtered empty → no-match hint + hint line | early return | no-match differential |
| scroll window and indicator | `start_index`/`end_index` | navigation differential |
| max label width `min(30, max(...))` over all items | same | marker differential |
| value truncation with `""` ellipsis | `value_max_width` | differential |
| item line truncation with default ellipsis | `truncate_to_width` | marker differential |
| description indent shrinks to at most 2 columns and wrap width reserves both indents | `render_main_list` | `truncates_empty_state_and_description_to_narrow_widths`, description differential |
| wide labels truncate before value-column padding | `truncate_to_width_with` | `clips_wide_labels_before_aligning_setting_values` |
| up/down wrap over display items | `handle_key_input` | navigation differential |
| page up/down moves by `maxVisible`, clamped at list ends | `handle_key_input` | `pages_searchable_settings_and_keeps_selection_when_caret_moves` |
| cancel binding is checked before confirm/space activation | `handle_key_input` branch order | `cancel_binding_on_space_precedes_setting_activation` |
| confirm/space activation, including during search | `activate_item` | activation tests + differential |
| cancel callback | `on_cancel` | submenu/no-match differential |
| search input updates + fuzzy filter only when query changes | query comparison before `apply_filter` | `pages_searchable_settings_and_keeps_selection_when_caret_moves`, search differential |
| value cycling (`indexOf` -1 → first) | `activate_item` | TS tests + differential |
| submenu open, `done(value)` updates item + closes, `done()` closes | `activate_item`, `close_submenu` | submenu differential |

## Behavioral notes

- Mutable item/submenu state lives behind `Rc<RefCell<SettingsListState>>` so the
  submenu `done` callback can update items later without borrowing the component.
- `onChange`/`onCancel` are `Rc<dyn Fn>`; the TypeScript optional callbacks are
  required in Rust because the constructor always receives them.
- Search uses `fuzzy_filter` over item indices, preserving the source ordering.

## Gaps / exclusions

- Submenus are `ComponentRef`s; the source's `submenu` callback returning a
  component is typed the same way.
- No listed test covers `invalidate`; it delegates to the active submenu.

## Discrepancies

None found. The differential caught an ellipsis mismatch in hint/item
truncation during implementation; fixed to use the default `"..."` like the
source.

## Q2 findings correction

Empty selected descriptions skip the description block; whitespace-only descriptions remain truthy. `empty_description_skips_block_but_whitespace_does_not` compares absent/empty/space/nonempty rendered callback markers to frozen TS.

## Re-pin e731bb033 delta (2026-11-26)

The e731 source preserves spaces in an active search. Space activates the selected setting only when the query is empty (unless the configured confirm binding matches first); otherwise the space is passed to the search `Input`. Rust no longer removes spaces from multi-character input. `settings_list.rs::preserves_spaces_in_search_and_activates_space_before_a_query` and the updated settings differential cover both paths. Verification is pending.
