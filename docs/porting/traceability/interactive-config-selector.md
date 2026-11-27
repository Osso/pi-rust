# config-selector.ts

Frozen: `4f9e6f8a4`, `coding-agent/src/modes/interactive/components/config-selector.ts`.
Native: `crates/pi-coding-agent-ui/src/modes/interactive/components/config_selector.rs`.

| Symbol / branch | Native | Behavioral proof |
|---|---|---|
| `ResourceType`, `formatBaseDir`, `getGroupLabel`, `buildGroups` | resource enums/group builder | differential mixed package/user/project/top-level resources, explicit/implicit bases and all four categories |
| `FlatEntry`, `buildFlatList`, `selectFirstItem`, `findNextItem`, `filterItems` | indexed groups and entries | differential initial frames, arrows, paging, matching/no-match search, empty list |
| `ConfigSelectorHeader` | fixed Resource Configuration title and space-toggle/esc-close hint | exact ANSI frames, narrow widths |
| `ResourceList` constructor/focus/chrome | flat `ResolvedPaths`, live terminal-row callback, visible range `max(1, rows - 11)`, native input | static-height differential; native resize and raw focused-query tests |
| `updateItem`, render checkbox/name/group/scroll | binary enabled state | differential frames after toggles and scrolling |
| `handleInput` | source navigation/cancel/exit/confirm; refilters search only when the input changes the query; no scope-switch branch | differential event sequence; native unchanged-query cursor regression; tab/native header test |
| `toggleResource`, `toggleTopLevelResource` | resource metadata selects settings scope; exact relative +/- patterns | differential categories/scopes, native project exact-pattern replacement |
| `togglePackageResource` | string-to-filter conversion; exact source match; preserved other filters including empty arrays | differential three toggles, empty other filter, absent package; native global-package persistence |
| `getTopLevelBaseDir`, `getResourcePattern`, `getPackageResourcePattern` | native lexical relative paths | differential explicit/implicit bases, native raw pattern persistence |
| `ConfigSelectorComponent` constructor and `getResourceList` | flat options; forwards focus/input to owned resource list | complete frames/events plus CLI terminal probes |

Removed old-only global/project views, scope switching, inherited-resource dimming, three-state overrides and their APIs/tests. Source writes to the resource's own metadata scope, not a selected write scope. Native fields, search, names, patterns and frames retain `JsString` units; `raw_resource_name_query_and_persisted_pattern_keep_exact_units` asserts unmatched-surrogate preservation.

## Proof ledger

- RED: `/tmp/pi-rust-repin-lossless-interactive/test-config-selector-red.log` — original selector fails frozen frames (Project Local Resources vs Resource Configuration).
- GREEN: `test-config-selector-green-3.log` — dedicated differential 1/1 across six scenarios, exact complete frames/settings/events; includes tabs, cancel, default ctrl+c cancellation, all resource kinds/scopes, absent package and empty results.
- Post-commit `13e744ba`: `test-config_selector-flat-config-native-2.log`4/4; `test-config_selector_cli-flat-config-6714.log`4/4 (+1 ignored probe); `test-package_command_execution-flat-config-6714.log`31/31; `test-package_manager_cli-flat-config-6714.log`8/8. Parent owns final checks/readability/independent gate.

## Re-pin e731bb033: home-prefix boundary

**VERIFIED (source diff `c2ae840a1`):** `formatBaseDir` now calls shared `shortenHomePath`, which leaves paths outside the home directory unchanged. Native `format_base_dir` now uses shared `shorten_home_path` instead of raw string-prefix replacement. Differential case 13 uses a sibling path formed by appending `-sibling` to the resolved home path; it catches the former `~-sibling/` label.

- **VERIFIED:** the current-source config-selector differential passes 1/1 with case 13 (`/tmp/pi-rust-repin3/modes/config-selector-differential-green.log`).
- **VERIFIED:** before the native fix, the same case rendered `~-sibling/` instead of the source path (`/tmp/pi-rust-repin3/modes/config-selector-red.log`).
- **VERIFIED:** the shared helper's path-boundary test passes 1/1 (`/tmp/pi-rust-repin3/modes/home-path-boundary-green.log`).

## Re-pin 258073c32 proof

- `cargo test -p pi-coding-agent --test suite_interactive config_selector::`: 6/6, including a live row-count change from 40 to 24 and unchanged-query cursor movement.
- `differential_interactive_components::config_selector_matches_the_pinned_typescript_source`: 1/1; `differential_config_selector_home::config_constructor_propagates_home_lookup_failure`: 1/1.
- `cargo clippy -p pi-coding-agent-ui --all-targets -- -D warnings` and the same command for `pi-coding-agent`: pass.

## Remaining proof boundaries

- No claim for duplicate path/type entries across groups, the frozen non-total comparator between project/temporary scopes, or filesystem settings-write failure parity. These are not covered by the six scenarios.
- Native CLI settings-manager identity is documented in [config-selector](config-selector.md); no whole-package-command parity claim.
