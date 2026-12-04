# loaded-resources-format (`coding-agent/src/modes/interactive/loaded-resources-format.ts`)

## Re-pin e731bb033

VERIFIED: Frozen `formatDisplayPath` abbreviates only the home directory or one of its descendants. Rust now delegates to `shorten_home_path`, which checks path components and leaves a sibling such as `/home/alex-work` unchanged when home is `/home/alex`. The new `loaded_resource_paths_shorten_only_home_descendants` test covers the home path, an in-home path, and a home-prefix sibling through both display and context formatting. Before the fix, the sibling rendered as `~-work/AGENTS.md`; the focused test now passes 1/1. Other loaded-resource formatting remains covered by the existing diagnostic and source-group tests in [interactive-mode traceability](interactive-mode.md#extracted-interactive-helper-moves).

## Display path and label checks

- `formatDisplayPath` returns relative input unchanged before calling `os.homedir()`. Absolute input uses `path.relative(home, input)`: an empty home means cwd, not “leave unchanged” as in [`shortenHomePath`](paths.md). `loaded_resource_empty_home_resolves_against_cwd` checks cwd → `~` and a child → `~/AGENTS.md` with an explicit empty home.
- `formatDisplayPath` leaves the original path unchanged if the relative suffix begins with `..`. The existing `format_display_path_keeps_dot_dot_named_home_children` fixture checks the `..x` case (ddd167154). The generic shortening helper rejects parent traversal, not names that merely begin with `..`.
- `formatExtensionDisplayPath` applies the terminal `/index.ts` and `/index.js` checks after display formatting. `extension_display_path_strips_index` checks both suffixes and an unchanged non-index basename. Compact non-package extension labels check the final segment for `index.ts` or `index.js` only if another segment precedes it. `compact_extension_labels_strip_index_and_disambiguate` checks index removal and selection of unique path suffixes.

VERIFIED: The native empty-home regression failed before `39e18f315` and passed afterward. With `HOME=""`, the pinned TypeScript `formatDisplayPath` under Node v26.11.1 returned `~` for cwd, `~/AGENTS.md` for its child, the original absolute path for its `..backup` child, and `relative/file` unchanged. Logs: `target/empty-resource-home-red.log`, `target/frozen-empty-resource-home.log`, and `target/verify-path-options.log`.
