# interactive-tool-execution.ts traceability

Authority: common-pin584-line `packages/coding-agent/src/modes/interactive/components/tool-execution.ts`. Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/tool_execution.rs`. [Contract](../../specs/interactive-tool-execution.md).

Baseline fixture repair (2026-10-25): the common-pin ToolExecutionComponent has no dispose method. The interactive-leaf oracle no longer calls that old-only API after its exact frame comparisons. Result events supply the same concrete finishedAt timestamp to both implementations so completion clock output is compared exactly, not sampled across independent wall-clock seconds.

## Coverage matrix

| Exports / branches | Behavior | Proof |
| --- | --- | --- |
| ToolExecutionOptions / ToolExecutionStartOptions | nullish defaults; showImages/hideOutput/imageWidthCells and showLiveElapsed | 162 source/native constructor-option + inherited-mutation cases; 96 extra PNG option/lifecycle cases |
| ToolExecutionComponent construction/render/updateArgs | generic fallback, default Box/self Container shells; sanitized title, zero inner vertical padding, exact raw argument JSON | `differential_tool_execution::whole_tool_render_sequences_match_frozen` 1/1, including sanitized name and joined timing cases |

| getCallRenderer/getResultRenderer/getRenderShell | built-in/custom precedence | existing interactive components differential; new harness covers custom/missing definitions |
| renderer context/state/lastComponent | stable shared state and retained call/result components | new harness records renderer-observable inputs and renders reused Text components |
| renderResultComponent | result callback runs when hidden; retain the rendered component or fallback for compact error/expanded output, including callback failure | whole tool render-sequence differential 1/1 |

| compact render modes | `wait_agent` and `end_turn` always use compact rows; hidden-output `bash` uses compact mode; settled successful `wait_agent` disappears unless expanded; errors and expanded results remain visible when output is enabled | `differential_tool_execution::whole_tool_render_sequences_match_frozen` 1/1; source compact/mode/margin cases represented |

| hidden call details | `hideOutput` omits `pyrun_eval` arguments; hidden Bash/Pyrun output stays private | whole tool render-sequence differential 1/1 |

| setExpanded/setShowImages/setHideOutput/invalidate | updated context/output; inherited child invalidation before display update | new state sequences |
| text limiting | aggregate text blocks,50head + marker +50tail; preserve interleaved images/raw UTF-16 | long mixed-content sequences; existing lossless/native tests |
| elapsed/completion | no automatic component interval; live elapsed only with partial result or showLiveElapsed; completion clock retained with or without start | source/native start/result sequences; completion timestamp includes fractional milliseconds |
| inherited Container | standard Deref/DerefMut exposes the actual Container; root add/remove/clear preserve mounted shell behavior | 162 source/native cases compare every rendered frame after add/remove/clear, raw child text, updates, hide and invalidation across all shells |
| image options | f64 constructor/setter through Image and terminal calculations; NaN propagates | [420 actual frozen Image sequences](image.md) GREEN; scalar narrowing removed |
| Kitty conversion | conversion completes later and requests render; duplicate pending work and removed-row lifetime remain; cache entries record source data/MIME and late conversions are ignored if the image at that index changed | `differential_tool_execution::kitty_conversion_updates_later_before_request_render_and_retains_removed_rows` 1/1, including replacement, duplicate, failure, PNG and no-caps cases |

| hideComponent | source sets hasContent true in every valid renderer branch | unreachable with typed Component-returning renderers; not a separate positive behavior proof |

RED `test-tool-execution-red-2.log`: all21 cases differed in hidden result state, timers and completion clocks. GREEN `test-tool-execution-green-2.log`:21 sequences match. Async follow-up GREEN `test-tool-image-async-green-2.log`:21 non-image plus20 image-lifecycle sequences pass. Wide valid Date completion now delegates to the [single shared full-range formatter](date-format.md), with45 non-image source/native sequences GREEN (`test-tool-clock-wide-green-1.log`). Re-pin `258073c32`: whole tool-render differential 1/1; Kitty lifecycle differential 1/1; write-result boundary differential 1/1; `pi-coding-agent-ui` and `pi-coding-agent` Clippy pass. Parent final independent/readability gates remain; no complete Q13 claim. Parent owns final independent/readability gates.

## Corrections to stale claims

The frozen component does **not** call setInterval. Removed old Rust poll/next_deadline/dispose timer API and the old-only interactive tool_component_owns_elapsed working-status suppression. Rebuilt pending tools explicitly enable showLiveElapsed, matching frozen integration. Image conversion now runs in a local future, retaining the same Rc row until completion. The sole constructor returns Rc<RefCell<Self>> and initializes a Weak self identity; futures hold strong rows even after transcript removal. The later display update precedes requestRender and releases its mutable borrow before the callback. Linked Photon decoding begins after an explicit async yield; there is no synchronous compatibility path or render-time drain.

## Re-pin e731bb033

**VERIFIED (source changes `3796837fd`, `3df98fd65`, `a8c1f832f`):** the output cap treats a final newline as a terminator, result-renderer fallbacks are not reused as `lastComponent`, and a timed-out `wait_agent` result remains visible in the compact row.

- **VERIFIED:** the current `differential_tool_execution` target passes 3/3; its whole-render comparison includes the 100-line final-newline and timed-out-wait cases (`/tmp/pi-rust-repin3/modes/tool-execution-differential-green.log`).
- **VERIFIED:** `tool_execution_renderer_errors` passes 2/2, including the partial-renderer-error-recovery case (`/tmp/pi-rust-repin3/modes/tool-execution-renderer-errors-green.log`). The new case failed before the separate last-component state was added (`/tmp/pi-rust-repin3/modes/tool-execution-renderer-red.log`).

## Re-pin image replacement behavior

The pinned source still keys converted images by index, but each entry also records source data and MIME. A conversion stores its result only when the current image at that index still matches the captured source; rendering ignores a cached conversion for a different image. Duplicate uncached conversions and index-based identity remain, because the source does not deduplicate pending work or use a generation ID.

## Explicit exclusions

Arbitrary result-block type strings are invalid TextContent|ImageContent, covered by the approved August12 typed-API exclusion. Extra properties on valid blocks are excluded from this typed renderer boundary, not proved: session persistence retains raw JsValue and frozen tool rendering reads text/image fields. A built-in consumer reading such extras would reopen this classification. Renderer errors remain typed Result failures; Rust panics are not fabricated JavaScript exceptions. Opaque tool IDs/names retain the approved checked scalar boundary.

## Inherited mutation / option completion

Compile RED of the rendered-frame behavioral test was approved by main: native had no add_child/remove_child/clear API (`tool-container-api-red.log`), while actual frozen mutation frames succeeded (`tool-container-source.log`). The standard Container Deref/DerefMut bridge makes the same test GREEN (`tool-container-green.log`). The native differential adapter now passes all three constructor options rather than always using Default. The 162-case corpus includes null/false/true show/hide combinations and null/zero/negative/fractional/ordinary image widths; 96 additional real PNG cases expose image-width/showImages behavior under both default/self shells and both hide states (`tool-image-options-green.log`). Those earlier proofs did not require production render changes; the re-pin behavior and proof are listed above.

- gap (wrong-typed JSON, w75-tool-renderers 1): numeric-string `timeout`/`limit` arguments in saved tool calls drop their labels on replay (TS coerces in the label template).
