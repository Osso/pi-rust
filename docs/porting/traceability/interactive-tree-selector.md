# tree-selector.ts

Frozen: `coding-agent/src/modes/interactive/components/tree-selector.ts` at `4f9e6f8a4`.
Native: `crates/pi-coding-agent-ui/src/modes/interactive/components/tree_selector.rs`.

Baseline fixture isolation (2026-10-25): all case batches install process-global keybindings, including a remapped binding case. A shared async test lock now holds across each batch's exact native/oracle comparisons so parallel height/filter tests cannot render another test's key hints. Expanded mismatch diagnostics retain exact differing fields and frames.

## Symbol and branch map

| Frozen symbols / lines | Native representation | Proof |
|---|---|---|
| renderHorizontalViewport (:62–94) | fixed gutter, selected-anchor scroll, body-only clipping and ANSI reset | widths0/1/2/8/30/90/240; existing branching/fold sequences |
| FilterMode/TreeList constructor/findNearestVisibleIndex/buildActivePath (:97–198) | exact five modes; f64 selection; nearest visible ancestor; falsey empty leaf | numeric, metadata-leaf and empty-ID source sequences |
| flattenTree (:200–328), toolCallMap | iterative traversal, per-node identity cache, shared JS array sort, active-first roots/children and literal gutters | distinct roots sharing an ID, parent/branch corpus, tool result previews |
| buildFilterCandidates/shouldHideToolOnlyAssistant/matchesFilterMode/matchesSearch (:330–390) | frozen compaction-context source ordering, text/stop filtering, raw substring token matching | all five filters, actual user-only compaction context, entry-tag/long-search corpus |
| applyFilter/recalculateVisualStructure/recalculateLegacyVisualStructure/recalculateCompactedUserStructure (:392–594) | retained flat-node authority and filtered indices; fold reset and cursor/ancestor retention | filter/cycle/fold/search sequences, more than two visible pages |
| getSearchableText/extractContent/hasTextContent (:596–651,910–937) |200-unit UTF-16 cap on message/array searches, full custom-message string search, all-content text-presence check | text only beyond200 must not match capped searches; raw split surrogate and custom string/array contrast |
| getSearchQuery/getSelectedNode/updateNodeLabel/getStatusLabels (:655–693) | typed list handle/accessors, unit-native labels/timestamps, literal status suffixes | labels, clear/empty-label truthiness, all filters/time-toggle sequences |
| render/getEntryDisplayText/formatLabelTimestamp (:695–908) | all entry/role tags; truthy errors/titles/labels; shared Date parse/local fields; f64 JS round/number formatting | every entry tag including unknown; invalid/empty timestamp, raw content, negative ties/large tokens, exact ANSI frames |
| formatToolCall (:939–995) | shared JS truthiness/String formatting; read ranges use the finite number/numeric-string formatter from render-utils; path labels use Node homedir and shared directory-boundary shortening | JSON objects/arrays/numbers/bools/null/string values; zero end; non-callable toString TypeErrors; empty call ID; current-pin home-sibling cases for read/write/edit/grep/find/ls; empty-HOME probe; numeric-string range case |
| handleInput/isFoldable/findBranchSegmentStart (:997–1153) | exact key priority, wrap/page/fold/filter/cycle/search/label routing and f64 NaN/Infinity propagation | numeric/nonfinite height, branch navigation, direct list input, control-input and empty-result sequences |
| SearchLine/TreeHelp/TREE_HELP_ITEMS/formatHelpKeys/compactRawKeys (:1156–1266) | raw query, source default ellipsis, semantic help chunks, shared-prefix and key-name compaction | custom/empty help bindings and narrow wrapping; no old-only copy item |
| LabelInput (:1269–1321) | typed live Input, focused cursor, trim/undefined submit, cancel and exact default truncation | full label lifecycle at widths0/1/2/8/30/90; raw submit/clear/cancel |
| TreeSelectorComponent constructor/focus/showLabelInput/hideLabelInput/handleInput/getTreeList (:1326–1423) | inherited Container, typed retained children, hide/show ordering, live focus state and100ms local-runtime timer | component and inherited-child frames; add/remove/clear/invalidate; live and drop-before-timeout source sequences |

## Proof ledger (2026-10-22)

Logs live in `/tmp/pi-rust-repin-lossless-interactive/`.

- `tree-selector-red.log`: full-source RED for Container/label focus/hide-show, heights, arbitrary argument JSON, falsey entry fields and large compaction counts.
- `tree-selector-label-green.log`: label/container lifecycle and default truncation; `tree-selector-height-green.log`: fractional/nonfinite height and selection.
- `tree-selector-arguments-green-attempt1.log`: JSON argument coercion, falsey error/title, f64 compaction text. Expanded exact TypeError envelopes cover own non-callable toString shadows; ls never coerces an unused pattern.
- `tree-selector-expanded-red.log` → `tree-selector-expanded-green.log`:200-unit search caps, falsey labels/timestamps and empty-leaf marker. `tree-selector-alias-red2.log` → `tree-selector-alias-green.log`: node identity, not entry ID, keys the source active-subtree cache.
- Historical baseline: `tree-selector-home-red.log`, `tree-selector-empty-call-id-red.log` → `tree-selector-full-green.log` (+ `tree-selector-raw-green.log`, `tree-selector-active-focus-green.log`) covered the then-current HOME/USERPROFILE branch and tool-call lookup. Final dedicated corpus:53 source scenarios across five tests, including the environment child probe, full UTF-16 component/list/child frames, callback events, selected IDs, labels/search and exact thrown-error envelopes. The current-pin home-directory behavior is recorded below.

Source contains no copy feature. Deleted old-only CopyHandler/on_copy/copy_selected/set_on_copy/get_entry_copy_text, the interactive-mode callback/helper, the copy-only behavior test and the oracle's nonexistent property injection. Remaining frame/selection assertions were not relaxed. Existing Ctrl+X case now exercises ignored control input.

## Runtime/ownership boundary

Empty-tree construction schedules the source100ms callback on the UI Tokio LocalSet. The independent callback survives component drop and an earlier Escape; the old undriven poll API is deleted. Real130ms source/native tests cover both cases. Native drop releases its local UI callback cycle, not the independent timer.

Frozen getTreeList has no built-in consumers. Native returns its retained typed list; external mutation-through-returned-reference is not required beyond the approved owned-value boundary. Internal label updates/rendering retain one flat-node authority. The active-subtree cache uses borrowed node addresses only within flatten_tree; it never escapes those borrows.

Human fields and arbitrary argument JSON retain UTF-16. A non-scalar numeric string yields NaN rather than replacement or a scalar error. Typed FilterMode excludes invalid JS runtime tags per the standing typed-API approval; no valid numeric height is narrowed to usize.

`tree-selector-existing-green.log`:10 current behavioral tests GREEN. `tree-selector-existing-oracle-green.log`:10 existing source scenarios GREEN. Raw argument strings (path/pattern/numeric offset) retain unpaired units, with an invalid numeric offset producing NaN without replacement; active label focus toggles also match the source. `tree-selector-date-green.log` additionally proves valid same-day, same-year and other-year label timestamps against Node, alongside the invalid/empty timestamp cases. The original exact frame/selection assertions remain intact.

The prior audit did not identify lifecycle, timer, date, or inherited-container gaps. It did not include the path-helper change recorded below. Parent owns final readability/Clippy/workspace gates; local all-target checkpoint `tree-selector-check-final.log` at dd37452e passed with0 warnings.

Current-pin read-range consumer update (2026-11-23): the tree preview now accepts finite numeric strings and nullish defaults exactly like render-utils `formatReadLineRange`, instead of using JavaScript string concatenation for range arithmetic. The existing `tree_tool_arguments_and_entry_truthiness_match_frozen` differential includes the string-offset case; `read_preview_formats_numeric_string_ranges_like_frozen` asserts the concrete label.

Existing behavior proof before the row-10 path-helper re-pin: `differential_tree_selector::tree_tool_arguments_and_entry_truthiness_match_frozen` passes 1/1 against the pinned source; `read_preview_formats_numeric_string_ranges_like_frozen` passes 1/1 and asserts `[read: file.txt:25-37]`. The earlier UI/agent Clippy, check, formatting, and source-inventory counts are historical evidence.

## e731bb033 path-helper re-pin (2026-11-26)

The pinned TypeScript source replaces its inline `HOME || USERPROFILE` prefix check with shared `shortenHomePath` for read, write, edit, grep, find, and ls tool labels. Rust now gets the home directory through `pi_js_compat::node_os::homedir()`, applies `shorten_home_path`, and propagates lookup errors through the tree-render uncaught-error boundary.

`tree_tool_arguments_and_entry_truthiness_match_frozen` passes 1/1 with a dynamic home-sibling path for all six tools. The renamed `empty_home_tree_tool_paths_match_frozen_homedir` probe passes 1/1: with `HOME` empty and `USERPROFILE=/profile`, the frozen Linux output keeps `/profile/file` unchanged. UI `js_value_tests` passes 2/2. Before the fix, the sibling case was shortened to `~-sibling/file.rs`, and the empty-HOME probe produced `~/file` instead of `/profile/file`.

## Re-pin 293fea626 (RPC/misc lane)
125fad94e: default/no-tools filter includes signed narration-only replies; text extraction includes public signed narration but not private reasoning. `repin5_tree_default_filter_shows_signed_public_narration` compares visible rows with the frozen selector.

Delta audit 2026-11-29: /tree search decodes Kitty/modifyOtherKeys printable keys via `decode_typed_text` (4f0f349c7); `update_node_label` reapplies the filter (4910fc9ce). Proof: `tree_label_edit_refilters_and_kitty_search_keys_match_frozen`.

## 40fe130be query grapheme deletion (2026-12-02)

Source `TreeList.handleInput` (:1063–1069) uses `Intl.Segmenter` to find the last grapheme's UTF-16 start, slices there, clears folds and reapplies the filter only if a segment exists. Native `handle_search_and_label_key` uses the existing lossless `pi_tui::text_units::grapheme_indices` iterator's last segment start. Earlier key precedence, SearchLine rendering, Escape and label-input focus/routing remain unchanged; the source's `isFoldable` comment edit has no behavioral effect.

Native behavioral proof in `interactive_components_c`: `tree_selector_backspace_removes_whole_query_graphemes` covers combining accents and ZWJ emoji with Backspace and both shifted encodings, exact remaining query, visible search line, filter/fold updates, and empty-query no-op; `tree_selector_label_input_keeps_search_query_while_focused` covers routing to the active label editor and resumption of search after cancellation. RED: Backspace on `finde\u0301` left `finde`, not `find`. GREEN on the `40fe130be` common-pin base with shared shifted bindings: all 14 `interactive_components_c::tree_selector_*` tests and all seven active `differential_tree_selector` tests pass. The private environment probe remains ignored as a standalone test. UI library Clippy with `-D warnings`, formatting and source-inventory validation pass.

Bug hunt 2026-11-29: each flat row keeps its node without children. The old full `node.clone()` copied every subtree per row: quadratic memory, and the recursive derived `Clone` overflowed the stack on a 3,000-entry linear session. Proof: `tree_selector_opens_a_long_linear_session_without_copying_subtrees`.

## Re-pin 40fe130be: grapheme-safe search deletion pending

`tree-selector.ts:54,1062–1067` uses an `Intl.Segmenter` with grapheme granularity. The shared backward deletion action removes the entire final grapheme, clears folded nodes and reapplies the filter only if a grapheme exists. The new `tree-query-backspace.test.ts` covers a combining accent and a ZWJ emoji after a retained prefix under Backspace, Kitty Shift+Backspace and modifyOtherKeys Shift+Backspace (six cases). The native tree-selector delta and its behavioral proof remain pending; prior proof is historical.
