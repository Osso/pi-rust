# transform-messages — common pin

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** Shared transforms remain; the Bedrock consumer and related proof below are historical.

Common-pin behavior was complete for realistic inputs at frozen 4f9e6f8a4. Re-pin 258073c32 ports cross-model thinking removal, interrupted-batch result relocation, call-order buffering, and the exported consecutive-result grouping helper. `suite_core_2 transform_messages::` passes 14 native behaviors; `suite_core_1 differential_transform_messages::` passes 18 current-pin scenarios. Both logs are under `/tmp/pi-rust-repin2/ai-core4/`. VERIFIED — the current-pin differential was rerun with Node v26.11.1 and all 18 scenarios pass.

Source: `packages/ai/src/api/transform-messages.ts`.
Rust: `crates/pi-ai/src/api/transform_messages.rs`.
Tests: `crates/pi-ai/tests/transform_messages.rs` (14 behavioral), `crates/pi-ai/tests/differential_transform_messages.rs` (18 current-pin scenarios; VERIFIED with Node v26.11.1).

## Representation
- `Message`/`AssistantContent`/`Model` reuse `types.rs`. `model.input` is `Vec<Modality>`.
- The injected clock is an explicit `now: f64` parameter because TypeScript uses `Date.now()` for synthetic results. The differential oracle rewrites only synthetic-result timestamps to the request clock.
- `normalizeToolCallId` is `Option<&N>` with `N: Fn(&str, &Model, &AssistantMessage) -> String`.

## Symbols → proof
| TS | Rust | Test |
|---|---|---|
| `transformMessages` | `transform_messages` / `transform_messages_with` | behavioral + differential |
| `replaceImagesWithPlaceholder` | `replace_images_with_placeholder` | `downgrades_images_for_text_only_models_and_collapses_consecutive_images` |
| `downgradeUnsupportedImages` | `downgrade_unsupported_images` | same + `keeps_images_for_vision_models` |
| `toolCallIdMap` first-pass normalization | `transform_tool_call` + `BTreeMap` | `normalizes_invalid_tool_ids_even_when_replaying_the_same_model` |
| same-model check (`provider`/`api`/`model`) | `transform_assistant` | differential scenarios 0,2,3,16 |
| thinking: redacted / signature / empty; cross-model thinking is dropped | `transform_thinking` | `drops_thinking_blocks_when_source_model_differs`, `keeps_redacted_thinking...`, differential 8-10 |
| cross-model `thoughtSignature` removal | `transform_tool_call` | `removes_thought_signatures_when_migrating_between_models`; empty signature kept (differential 14) |
| cross-model text drops `textSignature` | `transform_assistant` | differential 0/10/16 |
| second pass pending tool calls, first late result before the next assistant | `PendingToolCalls`, `collect_results_before_next_assistant` | `moves_late_tool_result_before_the_user_message_that_interrupted_its_batch`, `does_not_move_a_later_turn_result_that_reuses_a_call_id` |
| results buffered in call order; missing results synthesized in that order | `PendingToolCalls::insert_synthetic` | `buffers_tool_results_in_call_order_before_synthesizing_missing_results`, existing synthetic-result tests |
| skip `error`/`aborted` assistant messages | `insert_synthetic_tool_results` | `skips_errored_and_aborted_assistant_messages_after_flushing_pending_calls`; differential 11-12 |
| user interrupts tool flow | `insert_synthetic_tool_results` | `user_messages_interrupt_tool_flow_with_synthetic_results`; differential 13 |
| synthetic result shape (`No result provided`, `isError`, `now`) | `PendingToolCalls::insert_synthetic` | `adds_synthetic_tool_results_for_trailing_orphaned_tool_calls` |
| consecutive tool-result grouping | `group_tool_results`, `GroupedMessage`, `ToolResultGroup` | `groups_only_consecutive_tool_results`; Anthropic request behavior tests |

## Boundary

GAP (2026-10-25): intra-call live-clock movement uses the approved single native `now` snapshot and existing synthetic-time normalization; undeclared roles/content and out-of-contract callback outputs follow the typed/pathological input exclusion, without new carriers or APIs. The new helper returns owned Rust messages; no consumer depends on JavaScript object identity.

Owned return values follow the general 2026-10-22 approval. The six frozen conversion consumers (Anthropic, Completions, Responses-shared, Google-shared, Bedrock and Mistral, covering nine APIs) read the transformed sequence into new wire-request structures; no built-in consumer relies on mutation through a returned message reference. Private maps/sets are used for lookup only, so native ordered-tree representation does not change output order.

## Discrepancies
- None. Source ordering is preserved: ID mappings are built during the first pass, stray tool results are kept, and only pending tool calls receive synthetic results.

## Re-pin e731bb033 — errored tool-result images

- VERIFIED — `move_error_tool_result_images` moves images only from errored tool results, keeps their placeholder in the original result, and appends a tool-identifying caption plus images after the grouped results.
- VERIFIED — the Anthropic differential proves the moved blocks in its user request; the Bedrock differential proves the behavior for Claude and confirms non-Claude models retain the images in the error result.
- VERIFIED — both provider source-differential modules pass: 7 Anthropic tests and 14 Bedrock tests.

## Re-pin 293fea626 (RPC/misc lane)
9e6b9eacd/c1223754c: `append_transformed_thinking` uses shared narration classification. Cross-model signed narration becomes plain text; same-model completed turn (before last user) adds a text copy after nonblank signed narration; active loop keeps only signed block. `repin5_signed_narration_replay_is_public_but_current_turn_is_unchanged`, `repin5_anthropic_narration_replay_preserves_current_tool_loop_and_copies_completed_reply` compare frozen message transformation and entire scripted HTTP request body.
