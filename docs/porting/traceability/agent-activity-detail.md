# Agent activity detail

Whole-module audit: frozen `packages/coding-agent/src/core/agent-activity-detail.ts` at `e731bb033`. Rust: `pi-coding-agent-storage/src/core/agent_activity_detail.rs`. The re-pin preserves valid surrogate pairs when truncation lands between their UTF-16 units. [Contract](../../specs/agent-activity-detail.md).

| Frozen symbol/branch | Rust / proof |
| --- | --- |
| `DETAIL_ARGUMENT_KEYS` | Same ordered ten keys; differential covers every key and competing keys. |
| `MAX_ACTIVITY_DETAIL_LENGTH` | 160 UTF-16 units. |
| `summarizeToolArguments`: absent/non-object/no string | `summarize_tool_arguments`; null, boolean, scalar, array, empty object and non-string differential cases. |
| Collapse `/\s+/g`, trim, skip empty | Shared ECMAScript whitespace predicate; whitespace matrix plus U+0085/U+200B non-whitespace. |
| First usable value | Priority/empty preceding values matrix. |
| Length ≤160 / truncation | 160/161; when the 159-unit cut lands after a high surrogate, back off one unit before the ellipsis; raw UTF-16 preservation differential. Includes the source test's 158 ASCII + 📚 boundary. |

Proof: `suite_core_2::differential_core_leaves::activity_detail_matches_frozen_for_priorities_whitespace_and_utf16_cut` compares the new pin and Rust, including 158 ASCII + 📚 (re-pin regression). New-export RED: `/tmp/runtime-services-red-exports.log`. Frozen oracle: `coding-agent-core-leaves-oracle.ts`, operation `activityDetail`.

Gap: inherited properties/exotic wrong-typed objects are outside realistic inputs. Agent-session publication integration is owned by the agent-session lane; this row covers the whole helper module only.
