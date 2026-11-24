# coding-agent messages

Frozen `258073c32`, `packages/coding-agent/src/core/messages.ts` (215 lines). Native `crates/pi-coding-agent-data/src/core/messages.rs`. Shared constants/builders/bash formatting are re-exported from [harness messages](messages.md); coding-agent adds role conversion and the cut-point predicate.

| Frozen symbols/branches | Native/proof |
|---|---|
| summary prefixes/suffixes, BashExecutionMessage, CustomMessage, BranchSummaryMessage | harness native records/constants; common-pin harness builder/format proofs |
| CompactionSummaryMessage/Options, createCompactionSummaryMessage, createBranchSummaryMessage, createCustomMessage | all option fields/date timestamps preserved by shared constructors; common-pin harness builder proofs |
| bashExecutionToText | output/no-output/cancel/exit/truncation branches shared with harness |
| convertToLlm role conversion | 5 grouped frozen coding-agent conversion cases cover user/assistant/toolResult/custom/bash/branch/compaction, excluded bash, providerNative; user/tool image content remains unchanged before and after assistant responses |
| User/tool image content | Current pin passes images through before/after successful assistant responses and with no successful response; focused native tests and the current-source differential pass 5/5 |
| native is_cut_point_message | user/assistant only; native boundary test (not an export of this frozen file) |

Baseline common-pin evidence: 4 native tests (`/tmp/ext-api-suite_core_4-messages.log`) and a 5-case grouped frozen differential (`/tmp/ext-api-messages-frozen2.log`). Current-pin re-audit found that the new source retains images across successful responses; the native-only omission is removed. `cargo test -p pi-coding-agent --test suite_core_4 messages::` passes 5/5, including the current-source differential and both native image-boundary tests.

Gap: owned-return identity and typed invalid-JS inputs follow repository approval; pathological timestamps/runtime values follow the realistic-input parity bar. Invalid dates retain native NaN through existing date carriers, not the retired zero coercion described by the old trace.

## Current-pin image retention (re-pin `258073c32`)

VERIFIED: `convertToLlm` maps user, assistant and tool-result messages without replacing image content. Parent approved removing the native-only omission, citing upstream `fe6bf0e8a` as its deliberate removal. Native tests cover images before a successful assistant response and when no successful response exists; both pass, along with the current-source differential. Post-commit `cargo check -p pi-coding-agent` and inventory validation pass: 846 rows, counts done 710, gap 24, partial 22, todo 90.
