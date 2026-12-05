# print-mode.ts

Frozen `4f9e6f8a4`, `packages/coding-agent/src/modes/print-mode.ts` (179 lines).

| Frozen surface | Native mapping | Proof |
|---|---|---|
| assistant-narration import12; calls38 and161–162 | existing get_assistant_content_text import and both call sites retained; signed/public thinking remains visible | existing public signed-narration process differential |
| findLastPrintableAssistant32–43 | scan final messages; skip every end_turn result, custom messages, duplicate-turn guard messages, whitespace-only assistant text and end_turn-only assistants; stop on other roles or empty assistant barriers | e731 focused regressions; final acceptance pending below |
| text result153–164 | final-state printable prose, Error/Aborted stderr/exit1; no cached message or end-turn reason output | old end-turn-only fixture RED (source empty/native pi-monorepo); process final-text/error/narration GREEN |
| JSON import16 / subscription129 | complete toJsonPrintModeEvent shaping only for print | common-pin JSON28-fixture differential and real process JSON/DoneReason proof |
| prompt sequencing, bind/rebind, disposal/flush | runtime + extension/context bindings, owner-tagged subscription | process sequencing, catch/finally, cleanup rejection, reload and signal matrix; replacement JSON key-order pending below |

Source has no completed-assistant/reason caches, getEndTurnReason or findLastEndTurnReason. These old-only paths are deleted, not kept as fallbacks. Source helper usages remain literal; assistant_narration.rs is unchanged.

The harness compares complete stdout/stderr/exit after only approved id/timestamp/duration/path substitutions. It now gives both runtimes valid frozen builtin label=end_turn/executionMode=sequential; the earlier unknown/as-never undefined-label fixture was invalid typed input. No provider usage, date or text is normalized. Whole-module acceptance includes the explicit2026-10-24 native AssistantMessage order approval below; no generic JSON normalization is applied.


## Queue9 revalidation (2026-10-24)

Whole frozen179-line scope. Existing process target8/8 GREEN atc0d8f420 (`print-mode-baseline.log`), closing the previously unrun basic final-state barrier gate, not yet signals/lifecycle. [Contract](../../specs/print-mode.md).

| Frozen branch | Classification / proof |
|---|---|
| `if(initialMessage)` :145 | **DISCREPANCY:** empty initialMessage with images is ignored by source. Actual-source/native process RED `print-mode-empty-images-red-final.log`: source no output, native prints the image-only response. Native now uses the same nonempty guard; no trim and no TS source edit. Process GREEN. |
| retained rebind closure after runPrintMode returns | Approved2026-10-22 owned-values rule; parent2026-10-24 confirms only builtin consumer is main's one-shot exit, so no post-return probe required. Native Weak upgrade failure is commented unreachable from built-in consumers, not treated as a silent generic fallback. |

No Source beforeInvalidate/reload/disposal/signal conclusions are inferred from the8 basic tests. Explicit process REDs remain the next step.


## Cleanup and catch carriers

`print-mode-dispose-red.log` runs real runtime beforeInvalidate rejection: source runPrintMode rejects to its caller (captured TypeError/code/raw UTF16), native exited1 through uncaught. `print-mode-signals-reject-red.log` proves both signals: source143/129, native1 with erroneous diagnostic. `print-mode-catch-finally-red.log` proves raw prompt rejection became blank native stderr, and covers catch String(object) throwing plus disposal override in text/JSON modes. Source fixtures use actual AgentSession cwd-recovery/runtime hooks; no print-mode method is replaced.

Native run_print_mode now returns Result<i32,CallbackError>; dispose preserves its original Result, body catch uses the shared Error.message/String(value) authority, and the body outcome is retained while finally runs. A cleanup rejection overrides the body outcome and skips flush, matching source. Signal's source finally exit deliberately ignores disposal rejection, without reporting it. Main and the process harness are mechanical Result adapters (parent-approved exact main range). No panic/catch_unwind control flow added. Registration/lifetime/repeated-signal and replacement-subscription proofs are recorded below; this paragraph alone is not whole-mode acceptance.

## Reload callbacks and old-context lifetime

Actual inline extension commands use real print bindings and private gated ResourceLoaders, not replacements for print-mode methods. `print-mode-reload-action-red.log`: source returns the original ordinary Error with raw UTF16 message to the caller; native swallowed it and printed stderr. `print-mode-reload-fifo-red.log`: source's queued reload rejects originally; native's prematurely invalidated context silently resolved. `print-mode-reload-success-context-red.log`: source old-context `isIdle()` returns true after successful reload; native rejects it as stale. These logs are distinct REDs, not GREEN evidence.

Shared print/RPC reload actions now await `runtime.reload`, preserving FIFO and CallbackError through HandlerError and the native command wrapper. Defaults return Ok; inactive-context reads return their real error. The reload example and test/UI adapters are mechanical Result consumers. ResourceLoader's production trait is unchanged. Native AgentSession.reload's extra invalidation is deleted: frozen invalidates at dispose (:2271), not reload (:5617–5635) or _buildRuntime (:5551–5611). **DISCREPANCY:** the stale-context diagnostic advertises reload invalidation that the frozen implementation does not perform. Parent approved literal deletion on2026-10-24. Pending/failure and success contexts are separate process probes; all three GREEN in print-mode-reload-green.log and print-mode-whole-green.log.


## Queue9 final module matrix (2026-10-24)

`print-mode-whole-green.log` at d5055540: **18/19 tests GREEN** before the key-order ruling; the remaining rebind test is GREEN in `print-mode-approved-order-green.log` after the explicit2026-10-24 approval. Composite **19/19 GREEN**, without rerunning unrelated passing cases. The 19 tests run actual pinned TS and native private processes, without live providers. Earlier behavioral REDs: `print-mode-rebind-behavior-red.log`, `print-mode-early-signals-behavior-red.log`, `print-mode-repeated-signal-bounded-red.log`.

| Frozen lines / feature | Native behavior / proof |
|---|---|
| 49–64 state/dispose once | cleanup original errors propagate; body/coercion rejection overridden by cleanup; text+JSON rejection capture and beforeInvalidate traces GREEN |
| 66–85 signals before binding | streams constructed synchronously, registration failure returned explicitly; real session_start raises TERM/HUP before yielding; text+JSON exits143/129 GREEN |
| 70–78 persistent signal callback | same and mixed second signals during real pending session_shutdown exit with second signal code; first shutdown task is independent of listener removal; four private-process cases GREEN |
| 87–132 rebind and command actions | owner-tagged `(AgentSession,id)` unsubscribes original owner, not replacement ID; text-mode replacement session+agent observer marker proof GREEN; old-only JSON AgentEvent/backpressure observer deleted (parent cleared); JSON replacement and both observer markers GREEN under the approved native AssistantMessage wire-order contract below |
| 135–143 JSON header/bind | header before extension-start signal, complete JSON event stream ordering GREEN |
| 145–151 prompts/images | empty initial message+image discrepancy reproduced; follow-up order and last-result-only output GREEN |
| 153–172 text/catch | barriers, end_turn-only messages, signed/public narration, provider errors, raw UTF-16 and throwing String coercion GREEN |
| 173–179 finally/flush | signal listeners removed before dispose; original cleanup error overrides pending return; complete large JSON output (>100KB), content and every ordered line match source; no separate controlled-backpressure barrier probe claimed |
| retained rebind closure | approved owned-values exclusion; Weak branch comment retained; only built-in consumer exits after one-shot mode |

**Approved deviation2026-10-24 (AGENTS.md, parent00ae05f6):** native AssistantMessages use one fixed key order in print-mode JSON and RPC event output, extending the prior JSONL approval. Frozen exhausted faux messages put `errorMessage` before `timestamp` (`faux.ts:277–288,450–462`); native puts timestamp first. The rebind JSON test compares exact parsed event values, asserts the native fixed AssistantMessage key sequence, and compares every field's serialized value to retain nested key order. Event envelope order and every non-AssistantMessage line stay exact. The matcher is enabled only for the rebind fixture's newly constructed assistant message_start/message_end events; historical records, arbitrary JSON and other test comparisons are not normalized. Both replacement session and agent observers now prove survival in text and JSON modes. No faux/types production edit. The earlier dedicated pi-ai source-order RED is deleted as moot under this ruling (parent authorized); its diagnostic artifact remains `print-mode-faux-order-red.log`. Audit: fauxAssistantMessage:82–93 declares errorMessage/responseId before timestamp; cloneMessage:265–274 and aborted:291–297 retain source insertion slots, now explicitly covered by the approved fixed native order.

Proof artifacts and exact revision/invalidation ledger: `/tmp/pi-rust-repin-lossless-interactive/print-mode-proof-ledger.md`. This **done** status applies only to frozen `4f9e6f8a4`; it is not current-pin acceptance. Controlled-backpressure flush timing is not separately proven; full large-output ordered bytes and finally/disposal branches are proven.

## Re-pin `258073c32` — current-pin acceptance, 2026-11-25

**VERIFIED (pinned diff `coding-agent__src__modes__print-mode.ts.diff`):** the current source now skips custom messages, selects `length` messages even without visible text, returns status 1 for Error/Aborted in JSON and text, reports text truncation with status 1, subscribes before extension binding, reports runtime diagnostics during rebind, and shares dispose-and-flush across normal exit and signal handling. The native print implementation now contains these branches, uses shared shell signal helpers, retains the JSON observer through disposal, and reports diagnostics to stderr.

**VERIFIED (pre-fix RED logs):** lifecycle JSON omitted session-start/new-session/shutdown custom entries (`logs/red-print-json-lifecycle-events-5.log`); text Length returned 0 (`logs/red-print-truncated-5.log`); JSON Error and Aborted returned 0 (`logs/red-print-custom-error-5.log`, `logs/red-print-aborted-5.log`); early SIGINT exited natively by the default signal path instead of the frozen status (`logs/red-print-signals-start-5.log`). These are baseline failures recorded before the native print-mode edit.

**VERIFIED (historical checkpoint, log `logs/print-mode-current-pin-focused-postcommit.log`):** `differential_print_mode::` passed 26/28 tests. The no-visible-text Length case failed with `No more faux responses queued`; **VERIFIED (pre-fix harness code):** `response_step`'s content-block branch ignored `stopReason`, so the fixture response was not terminal. The fixture now passes `stopReason` and `errorMessage` through that branch, and `print_text_reports_truncated_responses_with_and_without_visible_text` passes 1/1 (`logs/print-mode-truncated-post-harness-fix.log`). The lifecycle test initially observed no `start-marker` data; **VERIFIED (instrumented run `logs/print-mode-lifecycle-hook-trace-post.log`):** the session-start handler ran twice but received `startup` both times. **VERIFIED (test-harness source):** the runtime factory discarded `options.session_start_event`, so the replacement session defaulted to `Startup`; the harness now forwards that reason. **VERIFIED (post-fix run `logs/print-mode-lifecycle-event-reason-post.log`):** start callbacks now report `startup` then `new`, and shutdown callbacks run twice. **INFERRED:** the two shutdown callbacks belong to the old session during replacement and the current session during final disposal. The test now expects both and counts both JSON markers; observer delivery remains pending because this run stopped at the earlier shutdown-count assertion.

**VERIFIED (historical checkpoint):** `differential_print_mode::` passed 28/28 and the runtime-diagnostics rebind test passed 1/1 in the earlier checkpoint logs. These results predate the e731 audit below and do not close the current row.

## Re-pin `258073c32` → `e731bb033` — done

**VERIFIED (pinned source diff and commits `b854afbc6`, `e138e05bb`, `530cef6c0`, `500586966`, `3efb60ef9`, `5357b30c1`, and `3508a0bc3`):** the print-mode delta adds four answer-selection cases, final-prompt message-identity tracking, retry-aware `waitForIdle`, and JSON stdout backpressure.

| Frozen behavior | Native mapping | Proof |
|---|---|---|
| Trim assistant text when selecting an answer; skip every `end_turn` result and duplicate-turn guard message | `JsString::trim`, unconditional `end_turn` result skip, and the session's existing duplicate-guard recognizer | `differential_print_mode::` 34/34, including `print_repin_whitespace_only_end_turn_is_not_printable`, `print_repin_skips_duplicate_turn_guard_marker`, and `print_text_respects_final_message_barriers` (`/tmp/pi-rust-repin3/modes/print-mode-differential-final2.log`). |
| Do not print an older answer after a locally handled final prompt; still report an earlier Error/Aborted result | Compare `AgentMessageIdentity` before and after each prompt; check Error/Aborted before the text-output gate | `differential_print_mode::` 34/34 includes command, input-hook, and failed-reply-after-local-input regressions (`/tmp/pi-rust-repin3/modes/print-mode-differential-final2.log`). |
| `ctx.waitForIdle()` includes retry backoff and queued work | Shared print/RPC command actions call `AgentSession::wait_for_idle`; this method waits through retries and queued continuations | `wait_for_idle_spans_retry_backoff_and_queued_continuation` passes 1/1 in `crates/pi-coding-agent/tests/agent_session.rs` (`/tmp/pi-rust-repin3/modes/print-wait-for-idle-final2.log`). |
| In JSON mode, pause agent work until queued stdout writes drain | Subscribe to agent events and await `wait_for_raw_stdout_backpressure`; remove both subscriptions on rebind/disposal | `print_json_waits_for_blocked_stdout_before_starting_the_next_prompt` passes in the final 34/34 target, with a 10,000-character response and a gated stdout reader. |

**VERIFIED:** the final print-mode differential target passes 34/34; the retry/backoff session test passes 1/1; targeted Clippy passes for `pi-coding-agent` and `pi-coding-agent-core`; the oracle TypeScript files pass `tsc --noEmit`. `cargo fmt --all -- --check` and source inventory pass. Windows signal execution remains a recorded gap.

## Dispose rejection drains queued stdout (2026-12-04)

Frozen `disposeAndFlush` skips `flushRawStdout()` when `runtimeHost.dispose()` rejects. Node has already written earlier queued chunks during dispose's event-loop turns, so the JSON session header always reaches stdout. The native writer task could lag under load, and the session header was lost (`print_mode_finally_rejects_with_original_dispose_error`, 1 of 6 runs at a 50% CPU quota). The rejection path now waits for queued writes without the final empty-write flush; 8/8 runs passed under the same quota.
