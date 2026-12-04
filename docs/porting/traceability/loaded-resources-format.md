# loaded-resources-format (`coding-agent/src/modes/interactive/loaded-resources-format.ts`)

## Rust module boundary

The pinned resource-formatting helpers are extracted into `crates/pi-coding-agent-interactive/src/modes/interactive/loaded_resources_format.rs`: display and context paths, extension labels, scope grouping, source-qualified paths, and diagnostic formatting. Compact-list formatting and loaded-section headers and bodies remain in `interactive_mode.rs`, which also owns resource reads and listing assembly.

VERIFIED: At `554d64cd0`, 38 moved declarations matched their pre-extraction definitions apart from visibility and formatting. All 41 selected tests and strict library Clippy passed. `loaded_section_toggle_uses_current_heading_color_and_original_bodies` changed the theme after creating a section and checked its heading and body on both expansion and collapse. See `target/verify-resource-module.log`.

## Re-pin e731bb033

VERIFIED: Frozen `formatDisplayPath` abbreviates only the home directory or one of its descendants. Rust now delegates to `shorten_home_path`, which checks path components and leaves a sibling such as `/home/alex-work` unchanged when home is `/home/alex`. The new `loaded_resource_paths_shorten_only_home_descendants` test covers the home path, an in-home path, and a home-prefix sibling through both display and context formatting. Before the fix, the sibling rendered as `~-work/AGENTS.md`; the focused test now passes 1/1. Other loaded-resource formatting remains covered by the existing diagnostic and source-group tests in [interactive-mode traceability](interactive-mode.md#extracted-interactive-helper-moves).

## Display path and label checks

- `formatDisplayPath` returns relative input unchanged before calling `os.homedir()`. Absolute input uses `path.relative(home, input)`: an empty home means cwd, not “leave unchanged” as in [`shortenHomePath`](paths.md). `loaded_resource_empty_home_resolves_against_cwd` checks cwd → `~` and a child → `~/AGENTS.md` with an explicit empty home.
- `formatDisplayPath` leaves the original path unchanged if the relative suffix begins with `..`. The existing `format_display_path_keeps_dot_dot_named_home_children` fixture checks the `..x` case (ddd167154). The generic shortening helper rejects parent traversal, not names that merely begin with `..`.
- `formatExtensionDisplayPath` formats the display path, removes a terminal `/index.ts` once, then removes a terminal `/index.js` once from the result (`c258f6504`). It does not repeat the first check. `extension_display_path_strips_index` covers both orders, single suffixes, and an unchanged non-index basename.
- `getShortPath` tries the resolved package-relative path only for an npm or git source with a nonempty base directory. It explicitly resolves both operands before calling `relative`; identical relative base and input still require cwd and propagate its error when cwd has been deleted (unlike raw [`relative` equality](paths.md#lexical-checks-and-error-precedence)). It accepts a nonempty, non-absolute result other than `.` that does not start with `..`, then converts backslashes to `/`. Otherwise it matches the npm or git pattern for the declared source against the raw input, without resolving it or changing its separators. If the pattern does not match, it uses `formatDisplayPath` on the raw input. The npm pattern can consume `extensions` as its optional second package segment: a path in a sibling package can return `index.ts` rather than `../other/extensions/index.ts` (`c258f6504`). The compact package label still uses the declared source: with `npm:pkg`, this sibling's `index.ts` gives `pkg`, not `other` (source inspection, not a separate runtime assertion).
- Compact non-package labels split on `/` and `\`, discard empty and `~` segments, and remove one terminal `index.ts` or `index.js` only if another segment precedes it. They choose the shortest suffix unique among non-package entries by comparing whole segments, and keep the full segment label if no suffix is unique. `580f4f82a` compares UTF-16 segment slices before joining the output. `compact_extension_labels_strip_index_and_disambiguate` covers index removal and unique suffixes. `compact_extension_labels_compare_whole_segments_and_keep_duplicate_labels` covers mixed separators, duplicate labels, `one` versus `stone`, and a lone UTF-16 surrogate.

VERIFIED: The native empty-home regression failed before `39e18f315` and passed afterward. With `HOME=""`, the pinned TypeScript `formatDisplayPath` under Node v26.11.1 returned `~` for cwd, `~/AGENTS.md` for its child, the original absolute path for its `..backup` child, and `relative/file` unchanged. Logs: `target/empty-resource-home-red.log`, `target/frozen-empty-resource-home.log`, and `target/verify-path-options.log`.

## Short-path proof

VERIFIED: `target/frozen-resource-short-paths.log` records these five outputs from the pinned TypeScript under Node. The npm cases use source `npm:pkg` and base `/fixture/node_modules/pkg`, except where marked empty.

| Function | Input | Node output |
| --- | --- | --- |
| `getShortPath` | `/fixture/node_modules/other/extensions/index.ts` | `index.ts` |
| `getShortPath` | `/fixture/node_modules/pkg/..notes/test.ts` | `test.ts` |
| `getShortPath` | `plain\node_modules\pkg\extensions\index.ts` (empty base) | `plain\node_modules\pkg\extensions\index.ts` |
| `formatExtensionDisplayPath` | `/fixture/index.js/index.ts` | `/fixture` |
| `formatExtensionDisplayPath` | `/fixture/index.ts/index.js` | `/fixture/index.ts` |

VERIFIED: `target/short-path-labels-red.log` records two pre-fix Rust failures: `extension_display_path_strips_index` returned `/fixture/index.js` for the first chained suffix case, and `package_short_paths_outside_the_base_use_the_frozen_source_match` returned `../other/extensions/index.ts` for the sibling package path. Both regressions and the compact segment test passed on the final Rust blobs (`target/verify-resource-labels.log`).

`formatContextPath` uses display shortening only when `getCwdRelativePath` returns no relative path. It does not catch errors. VERIFIED: With a deleted working directory and absolute arguments, pinned Node throws `ENOENT` from `uv_cwd`. Before `6800a1ead`, Rust instead returned `/repo/AGENTS.md`. The isolated regression now checks the native error record. See `target/frozen-resource-context-error.log` and `target/resource-context-error-red.log`.

The explicit package operand resolution preserves the frozen error boundary after the shared `relative_path` raw-equality correction. The shared Node probe and pre-fix native failure are recorded in `target/node-relative-equal-deleted-cwd.log` and `target/relative-equal-cwd-red.log`. VERIFIED at `aea1a4478`: in a deleted cwd, frozen `getShortPath` and the Rust regression both report `ENOENT` from `uv_cwd` for identical relative npm operands and return the original relative path for a local source (`target/verify-relative-cwd.log`).

## Diagnostic paths and scope groups (`e59c19770`)

VERIFIED: Frozen `formatDiagnostics` tests non-collision diagnostic paths with `if (d.path)`. Absent and empty paths produce only the message with two leading spaces. A whitespace-only path is truthy and produces a path row followed by the message with four leading spaces; there is no trim. For absent, empty and single-space paths with message `issue`, `target/frozen-empty-diagnostic-path.log` records `"  issue\n  issue\n   \n    issue"`. The pre-fix `diagnostics_show_a_path_row_only_for_nonempty_paths` failed because Rust added a blank path row for the empty string (`target/empty-diagnostic-path-red.log`). The fix filters only empty paths.

The existing frame oracle `loaded_diagnostic_sections_match_frozen_skill_prompt_extension_theme_order` now includes an empty-path prompt warning. It compares every rendered row's exact UTF-16 units (including ANSI sequences) at width 160 against `interactive-builtin-conflicts-oracle.mts`, retaining the skill/prompt/extension/theme order and lone-surrogate check.

Source audit: `build_scope_groups` now takes ownership of items instead of cloning them from a slice. Skills, prompt templates, listed extensions and custom themes still supply the same paths and source information; each item moves into its scope's plain paths or package bucket. Missing source information defaults to project, CLI and temporary sources map to path, and npm/git sources retain their declared package key. The expanded `scope_groups_order_project_user_path_and_sort_paths` asserts project/user/path order, direct paths before packages, sorted paths and package labels, and grouping of two entries for the same package. Collision grouping now borrows the collision names and records directly, preserving first-seen group order, the first winner and loser order.

VERIFIED: For the compact theme listing, pinned `loaded-resources.ts` excludes a theme with an empty source path and uses the path label only when the name is absent. An explicitly empty name produces no compact label. The four-theme probe rendered `[Themes]`, `  custom, inferred.json`, and a spacer (`target/frozen-loaded-theme-labels.log`). Before `1fbbdad1b`, Rust also listed `empty-name.json` and `hidden` (`target/loaded-theme-label-red.log`).

VERIFIED: On source blob `a1597ca2d085972186e18e50f377930888a10ca3`, all 15 selected tests passed, including the theme regression, scope grouping, collision formatting and frozen diagnostic frames. Strict all-features library Clippy passed for `pi-coding-agent-interactive`. See `target/verify-resource-groups.log`.

## Pathless theme diagnostic source index (`f0b3dd2ad`)

VERIFIED: Frozen `renderLoadedResources` inserts a theme into the diagnostic source index only if both `sourcePath` and `sourceInfo` are truthy. An absent or empty path is excluded even when source information exists; a whitespace-only path remains eligible. The custom-theme listing uses the same path truthiness check. Rust now shares `loaded_theme_source_path` between the two paths.

VERIFIED: The extended `loaded_diagnostic_sections_match_frozen_skill_prompt_extension_theme_order` frame fixture supplies a theme with an empty source path and temporary extension source information to both Rust and the frozen oracle. The pre-fix exact UTF-16 frame comparison failed on row 1 at width 160: Rust rendered `  path (temp) /tmp/skill-warning`, whereas frozen TypeScript rendered `  /tmp/skill-warning` (ANSI styling and trailing padding omitted here). See `target/pathless-theme-source-red.log` (0 passed, 1 failed). On `38baf7d14`, every UTF-16 row matched the frozen oracle; all 14 selected tests and strict library Clippy passed (`target/verify-quiet-resource-source.log`).

## Listing-only resource reads

Rust now matches the frozen listing branch: it reads agent files, rule files and `session.promptTemplates` only when the listing is visible. The earlier `getPrompts()` call remains separate because its result supplies the diagnostic source index and prompt diagnostics. For a nonempty active-tool list, both views reuse the same formatted compact list.
