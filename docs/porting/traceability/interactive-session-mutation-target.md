# interactive-session-mutation-target (`coding-agent/src/modes/interactive/interactive-session-mutation-target.ts`)

## Re-pin e731bb033

The frozen type guard accepts a viewed-session target only when it has `cycleModel`, `cycleThinkingLevel`, `modelRegistry`, and an array-valued `scopedModels`. Rust requires the same capability set through `ViewedSessionMutationTarget`; `AgentSessionMutationTarget` delegates both cycle operations to the live `AgentSession`. Interactive thinking-level cycling uses that target operation.

The frozen cycle and candidate oracle fixtures omit `cycleThinkingLevel`, so the guard rejects them. Native maps those incomplete fixtures to `ResolvedMutationTarget::Core`, which returns the same unsupported-target error; a complete target uses `ResolvedMutationTarget::Interactive`. The `cycle` filter passes 4/4, including `thinking_cycle_mutates_the_viewed_child_not_main` and `viewed_child_cycle_routes_live_targets_and_preserves_frozen_errors`; `viewed_child_candidates_preserve_target_errors_before_registry_catch` passes 1/1. The touched extension tests `missing_mutation_surface_and_absent_model_properties_match_source` and `bundled_commands::effort_uses_owner_thinking_level_when_command_targets_a_viewed_child` pass 1/1 each.
