# loaded-resources-format (`coding-agent/src/modes/interactive/loaded-resources-format.ts`)

## Re-pin e731bb033

VERIFIED: Frozen `formatDisplayPath` abbreviates only the home directory or one of its descendants. Rust now delegates to `shorten_home_path`, which checks path components and leaves a sibling such as `/home/alex-work` unchanged when home is `/home/alex`. The new `loaded_resource_paths_shorten_only_home_descendants` test covers the home path, an in-home path, and a home-prefix sibling through both display and context formatting. Before the fix, the sibling rendered as `~-work/AGENTS.md`; the focused test now passes 1/1. Other loaded-resource formatting remains covered by the existing diagnostic and source-group tests in [interactive-mode traceability](interactive-mode.md#extracted-interactive-helper-moves).

Delta audit 2026-11-29: `formatDisplayPath` leaves a home child named `..x` unshortened, unlike `shortenHomePath` (ddd167154). Proof: `format_display_path_keeps_dot_dot_named_home_children`.
