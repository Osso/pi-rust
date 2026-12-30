# agent-session.ts traceability

## Live extension event payloads (`0da55c1d3`, w82)

| Frozen branch | Rust mapping | Native proof |
| --- | --- | --- |
| `agent-session.ts:924–936,953–965`: pass the tool name to `tool_call` and `tool_result` | Both live hooks use the extension `ToolName::parse`. It maps the ten named variants and keeps other names as `Custom`; serialized names are unchanged. Audit: deserialization already uses this parser; remaining direct `Custom` values are test fixtures for custom names. The separate built-in tool registry uses `core::tools::ToolName::from_name`. | `agent_session::extension_events::live_tool_hooks_classify_builtin_write`: the protected-paths extension blocks a live write to `.env.example`; an allowed write runs and its `tool_result` carries `ToolName::Write`. |
| `agent-session.ts:1645–1658,1706–1714`: apply a same-role `message_end` replacement to the completed message | `handle_agent_event` applies the normalized replacement to the Agent's scoped message before it notifies session listeners and persists the message. [Agent dispatch](agent.md#message-end-replacements-0da55c1d3) and [agent loop](agent-loop.md#message-end-replacements-0da55c1d3) retain the replacement for later events. | `agent_session::extension_events::message_end_override_reaches_finalized_assistant_message` ports pinned regression `3982-message-end-cost-override.test.ts` and checks the exact `0.123` cost in the session event, the live state, the transcript, a later Agent listener, `turn_end`, and `agent_end.messages`. |

**VERIFIED (reverted Rust source):** both tests fail on the original behavior. The protected write creates the file and the hooks report `Custom("write")`; the override reaches the session event and transcript but later Agent events and live state report `0.0`.

## Duplicate reply replacement (`0da55c1d3`, w84)

At `agent-session.ts:1221–1238,1646–1659,1706–1714`, TS marks the duplicate before `message_end` hooks and replaces the message in place. `AgentSession::handle_agent_event` retains the pre-hook marker when publishing the replacement. The interactive view discards the duplicate using this marker (`interactive_mode.rs::handle_message_end_display`). `extension_events::duplicate_message_end_replacement_keeps_suppression_marker` removes the response IDs from two identical replies and checks that the published replacement for only the second reply carries `DuplicateTurnAssistant`. RED: the replaced reply had no marker; GREEN: it has the marker.

## Re-pin 293fea626: remote calls and delegation (`0cc3331b7`, `7684706ef`)

`AgentSession::call_active_tool` is public for RPC `call_tool`; its prefix and hook guard match [the tool-call delta](agent-session-tool-call.md). `rebuild_system_prompt` sets the child role from either a runtime agent ID or a required agent ID, preserving explore-only delegation guidance ([system prompt](coding-agent-system-prompt.md)).

## Storage-owned terminal drain integration2026-10-25

Bounded [terminal-outbox slice](terminal-outbox-delivery.md#stage2-numericclock-and-caller-slice2026-10-25): synchronous drain now returns CallbackError Result, coordination retains the literal frozen catch/log at3492-3495, and old-only prompt-entry draining is removed (frozen direct callers only1892/3493). A real public-session/source regression uses registered commands, faux turns and persisted outbox attempts; RED native command/start/final1/2/4 versus source0/0/2, then GREEN0/0/2. Source `prompt:3014-3025` handles commands before any prompted-turn/post-prompt coordination. Stage4 dependency closed: reserved-finalize now returns Result and the store catches/logs subscriber failures at frozen multi-agent-store.ts:1202–1211. Frozen AgentSession._emit also catches subscriber exceptions; it does not expose an escaping terminal-finalize listener rejection. No additional AgentSession Result-listener migration is reserved. See the terminal-outbox trace for the actual-source durable-finalize/claim-failure and store-local catch/log proof. No uncaught workaround or new semantic deviation is claimed.

Historical Q15 correction (2026-10-23) applied to `4f9e6f8a4`: `agent_settled` was absent, so the old-only session/extension event, mode consumers, and exports were removed. The locked re-pin `258073c32` includes upstream `e9fa5a68a` and restores this behavior. See the [AgentSettled contract](../../specs/agent-settled.md).

## Re-pin 4d836f6c5: blocked-turn Supervisor interrupts and background diagnostics

`AgentSession` now checks the blocked-turn mailbox while a turn streams. It stops the active run only for a fresh interrupt from the configured Supervisor, drains the interrupt as the next prompt, and keeps queued follow-up input; ordinary steering still detaches running tools. `supervisor_interrupt_stops_a_blocked_bash_turn_and_keeps_queued_follow_up`, `blocked_turn_interrupt_requires_a_fresh_message_from_the_configured_supervisor`, and the relay authorization test cover these paths ([blocked-turn trace](blocked-turn-mailbox.md)).

**VERIFIED (Rust, 2026-11-27):** without a checkpoint, an eligible pending steer detaches registered running tools unless it targets `when_waiting`; the mailbox row remains pending and is not delivered yet. `pending_steer_detaches_running_tools_without_delivering_before_a_checkpoint` and `when_waiting_steer_does_not_detach_tools_during_streaming` pass in `agent_session_runtime_mailbox` (22/22).

Periodic control-database tasks suppress contention errors, which retry at the next tick, while reporting other errors to stderr (`agent-session.ts:2990–2991,3020–3021`; `sqlite.ts:108–121`). Mailbox claims, releases, acceptance and shared-channel reads/writes retain the typed `ControlDbError` through `AgentSessionError`; multi-agent store errors on the same drain path also retain their original source. **VERIFIED (Rust, 2026-11-28):** `polling_silently_retries_a_contended_mailbox_claim` holds a real SQLite write transaction and verifies the pending row, stderr suppression on the poll, and one delivery after rollback; the poll and delivery filters pass 4/4 and 8/8. `background_sqlite_contention_reporting_is_silent_but_reports_other_errors` passes 1/1 and checks that unrelated errors remain visible ([SQLite trace](sqlite.md)). Assistant text extraction also uses the shared public-text helper, so signed narration remains visible while private thinking stays out.

## Re-pin AgentSettled event (258073c32)

Frozen `agent-session.ts:2183–2203` calls `_finishThinkingTimeoutDispatch` from `finally`, after `_continuePostAgentRuns` completes or fails. The finalizer reports retry completion, rejects a stale dispatch, resets dispatch state, flushes pending run messages, and schedules idle compaction. It starts the extension event `{type: "agent_settled"}`; the first handler runs through its synchronous prefix before the public `{type: "agent_settled", aborted}` event, while later handler work remains fire-and-forget. `aborted` is true when the dispatch was cancelled, or when there is no final error and the last assistant message has stop reason `aborted`.

Rust `run_thinking_timeout_dispatch` calls `finish_thinking_timeout_dispatch` after `continue_post_agent_runs`. The finalizer starts the first extension handler before it emits the public event, then lets handler completion continue without blocking the prompt. `thinking_timeout_delivers_agent_end_correction_exactly_once_before_recovery` checks the event order, non-blocking completion, one public event after recovery and the queued correction, and idle extension context; it passed 1/1. `agent_settled_extension_event_matches_frozen_wire_shape` passed 1/1. `rpc_emits_agent_settled_after_agent_end` passed 1/1 through the actual frozen/native JSONL harness.

**VERIFIED:** `agent_settled_reports_final_error_after_dispatch_cleanup` changes the compaction threshold from the provider response factory after dispatch starts, then returns an aborted assistant message. Post-run validation fails. The test asserts that `prompt()` returns the error, the last assistant message remains aborted, the extension context is idle, and the only public settled event is `{"type":"agent_settled","aborted":false}` after dispatch start and as the final public event. It passes 1/1. This proves that a final error takes precedence over the aborted stop reason and that cleanup completes before settlement. VERIFIED (2026-11-25): focused AgentSettled tests pass 2/2; pre-dispatch rejection, extension wire shape, extension/public ordering, and RPC forwarding pass 1/1 each. Logs: `/tmp/pi-rust-repin2/session-rt6/agent-settled.log`, `/tmp/pi-rust-repin2/session-rt6/agent-session-pre-dispatch.log`, `/tmp/pi-rust-repin2/session-rt6/agent-settled-extension-wire.log`, `/tmp/pi-rust-repin2/session-rt6/agent-settled-order.log`, and `/tmp/pi-rust-repin2/session-rt6/rpc-agent-settled-correct.log`.

Rust: `crates/pi-coding-agent-core/src/core/agent_session.rs` (module `core::agent_session`).

## Re-pin session retry diagnostics (258073c32)

`AutoRetryStartEvent` already carries the frozen `attempt`, `maxAttempts`, and `delayMs` values.
The SDK subscribes to this event and appends the session diagnostic from its latest provider
request. VERIFIED (2026-11-25):
`sdk_provider_diagnostics_session_retry_matches_frozen_sdk` compares native and pinned-SDK records,
proves two provider calls, and preserves the final provider error. No additional AgentSession state
or event mutation is required. See the [SDK trace](sdk.md#re-pin-258073c32-session-retry-diagnostics).

## Re-pin e731bb033: provider retry delay floor

Pinned commit `418c54222` changes session retry scheduling to `max(calculated backoff, finite message.retryAfterMs or 0)`. Its frozen-source test `agent-session-retry.test.ts::waits at least the provider-requested delay before retrying` uses a 200 ms response delay and expects one retry at 200 ms. Rust `AgentSession::prepare_retry` combines its jittered backoff with the assistant message's finite `retry_after_ms`; `auto_retry_waits_at_least_provider_retry_after_ms` exercises the session retry and verifies no second provider call before the provider delay. VERIFIED (2026-11-26): the targeted test passes 1/1; log `/tmp/pi-rust-repin3/core-session/agent-session-retry-after-green.log`.

## Re-pin e731bb033: signed narration in session copy and duplicate detection

Pinned commits `fcbe2fa5a` and `c27598c33` make `/copy` use public prose and include signed narration in the duplicate-turn fingerprint. Rust now uses the existing `assistant_narration::get_assistant_content_text` authority for both paths. `get_last_assistant_text` searches backward past textless non-normal assistant messages, then returns trimmed text and signed public narration. Tests `get_last_assistant_text_includes_signed_public_narration`, `get_last_assistant_text_skips_textless_errors_and_end_turns`, and `duplicate_turn_fingerprint_includes_signed_public_narration` exercise these boundaries. VERIFIED (2026-11-26): getter tests pass 3/3 (`/tmp/pi-rust-repin3/core-session/agent-session-copy-narration-green2.log`); the duplicate-fingerprint test passes 1/1 (`/tmp/pi-rust-repin3/core-session/agent-session-duplicate-narration-green4.log`).

## Re-pin e731bb033: queued slash command validation

Pinned commit `103271854` rejects unknown slash commands passed to `steer` or `followUp` before input handlers or queue mutation, while preserving the extension-command rejection. Rust's `throw_if_unqueueable_slash_command` checks the existing extension-command and known-command predicates before either queue is changed. `unknown_slash_commands_are_rejected_before_steering_or_follow_up_queueing` asserts both exact errors, unchanged messages and queue, and an unused provider response. VERIFIED (2026-11-26): the test passes 1/1; log `/tmp/pi-rust-repin3/core-session/agent-session-queued-slash-green.log`.

## Extension command separators (`0da55c1d3`)

| Frozen site | Rust match | Native proof |
| --- | --- | --- |
| `agent-session.ts:2494–2500` extension dispatch | `split_prompt_command` stops at the first JavaScript whitespace code unit and removes only that unit. It passes the rest unchanged. | `prompt_dispatches_an_extension_command_at_js_whitespace` checks a newline, a tab followed by a space, and U+FEFF followed by a newline. |
| `agent-session.ts:2478–2485,3078–3087` validation and queue rejection | Queue rejection uses `slash_command_name` for the same name as validation. It checks registered commands before known built-ins, skills, and templates. | `queue_rejects_an_extension_command_at_js_whitespace` checks the exact extension-command error from `steer_from` and `follow_up_from` with RPC input and verifies no queue entry or handler call. |
| `interactive-mode.ts:1179,3473–3488,4938–4941` | No split change: the main-loop preview splits on literal U+0020; compaction checks JavaScript whitespace and passes the command to the session. | Source audit and existing `extension_command_name_ends_at_the_first_whitespace_like_frozen`. |
| `rpc-mode.ts:446–459` | No split in RPC. Both modes pass the message unchanged to the session queue check. | Source audit of `dispatch_prompting`. |

With the old Rust source, both new tests reported `Unknown slash command: /testcmd` instead of dispatch or the extension-command queue error. RED log: `/tmp/pi-rust-fix-command-whitespace/red-sandbox.log`.

## e731 restriction validation and timeout retry state

Frozen `ThinkingTimeoutDispatch.recoveryUsed` distinguishes `false`, `"retry"`, and `"validation"`. Validation spends the dispatch allowance but is not a retry; only `"retry"` emits `auto_retry_start` and `auto_retry_end`. Rust now models `None`, `Retry`, and `Validation` explicitly. VERIFIED (2026-11-26): the 24-scenario actual-source restriction matrix passes, including the approved, blocked, already-used, and validation-error cases; the seven thinking-timeout tests pass.

## Re-pin thinking deadline restarts on every model request (e731bb033)

Pinned commit `823b574b1` restarts the session thinking deadline at each `model_request_start`, not only at `agent_start`. Native `update_thinking_phase_deadline` already handles both events. `thinking_phase_deadline_restarts_for_each_model_request` gates two provider requests across the deadline boundary and proves the second request receives a fresh deadline (1/1, `/tmp/pi-rust-repin3/core-modes/thinking-deadline-every-request.log`). The pinned `agent-session-thinking-recovery.test.ts` passes 11/11 within the changed AgentSession source suite (`/tmp/pi-rust-repin3/core-modes/source-agent-session-remaining-tests.log`).

## Re-pin e731bb033: reload code-index availability

Pinned commit `6d7ee9247` re-evaluates code-index tool availability on reload and preserves initial/explicit tool selection. **VERIFIED (pinned source test):** `code-index-tools.test.ts` checks newly available tools, disabled tools, executable removal, and an explicit initial profile. **VERIFIED (Rust source):** `AgentSession::reload` rebuilds the registry through `create_tool_definitions_for_available_executables`, which checks the current `PATH`; the reload-name helper test covers the initial-selection boundary. **VERIFIED (2026-11-26):** `session_updates_code_index_tools_when_executable_availability_changes` passes 1/1 in a child process with a fixed `PATH`; it checks initial absence, registry and active-tool addition on install, disabled-tool preservation, and registry/active removal after executable deletion. Log: `/tmp/pi-rust-repin3/core-session/session-code-index-reload-green.log`.

## Re-pin e731bb033: fresh shared-channel posts before expired relay tails

Pinned commit `59eb4a249` keeps the captured channel snapshot when a later page is empty because newer relay rows expired; the drain then delivers earlier fresh messages and advances the cursor to the captured tail. **VERIFIED (pinned source test):** `runtime-mailbox.test.ts::delivers fresh shared channel messages when a newer-ID relay message expired first` passes 1/1 on Node v26.13.0 (84 skipped); log `/tmp/pi-rust-repin3/core-session/shared-channel-expired-tail-source.log`. **VERIFIED (Rust source):** AgentSession reads eligible messages through the captured tail in one query and advances the cursor after delivery. **VERIFIED (Rust integration):** `delivery::delivers_fresh_channel_post_before_newer_expired_relay_tail` passes 1/1; log `/tmp/pi-rust-repin3/core-session/shared-channel-expired-tail-rust-green3.log`.

## Re-pin e731bb033: idle delivery of after-tool-result steering

Pinned commit `9ad25df7d` makes an `after_tool_result` steer due at an idle drain after a turn ends without a tool result. **VERIFIED (pinned source test):** `runtime-mailbox.test.ts::delivers after-tool-result steering at the idle drain once the turn ended without a tool result` passes 1/1 on Node v26.13.0 (84 skipped); log `/tmp/pi-rust-repin3/core-session/idle-after-tool-result-source.log`. Rust now treats `trigger_if_idle` as due for this checkpoint; `drain_runtime_mailbox_messages` only uses that path when the session is idle. **VERIFIED (Rust integration):** `idle_drain_delivers_after_tool_result_steer_when_turn_ended_without_tool_result` passes 1/1. Before the fix, the same test failed with no delivered prompt; logs: `/tmp/pi-rust-repin3/core-session/idle-after-tool-result-red.log`, `/tmp/pi-rust-repin3/core-session/idle-after-tool-result-rust-green.log`.

## Pin 0da55c1d3: live placeholder model

Frozen `agent.ts:50–62,85–88` installs `unknown/unknown` when SDK model resolution fails. `agent-session.ts:1826–1828` returns that live model. Its `!this.model` checks do not reject the placeholder; Rust's `has_model()` does.

| Frozen control flow | Native regression |
| --- | --- |
| `agent-session.ts:884–897,3554–3572`: read the branch, resolve best-effort SDK compaction auth, then prepare the transcript. An empty branch reports `Nothing to compact (session too small)`. | `compact_with_placeholder_model_reports_empty_transcript` |
| `agent-session.ts:4938–5019`: keep the current-leaf no-op, look up the target, then run `session_before_tree`. Require auth only if the built-in summarizer must run. | `navigate_tree_with_placeholder_model_checks_entry_and_runs_hook_before_auth` checks lookup before dispatch, the auth error without a hook summary, and the saved extension summary. |
| `agent-session.ts:2196–2213,2410,2608` and `auth-guidance.ts:22–24`: interactive prompt and idle steer validate the live model's auth. `unknown` gives `No API key found for the selected model.` plus login help. | `prompt_and_idle_steer_with_placeholder_model_report_auth_guidance` checks both full messages. |

The two session callers of `format_no_model_selected_message` used the placeholder as an absent model. The formatter stays exact. The `No model selected` notifications in `qna`, `handoff`, and `effort` still have matching TypeScript checks for absent extension context models. The RPC state and `prompt` startup error checks still use the unresolved-model result, not session auth; print/JSON startup and `model_select` are unchanged. RED uses the original Rust gates (`/tmp/pi-rust-fix-placeholder-model-gates-red.log`).

## Re-pin branch-summary abort during `session_before_tree` (e731bb033)

Pinned commit `5fcf9d48e` returns `{ cancelled: true, aborted: true }` when the branch-summary signal is aborted while `session_before_tree` is pending, even if the handler later returns a summary. Native `AgentSession::navigate_tree` now preserves explicit handler cancellation, checks the shared signal after dispatch, and returns before applying late summary data or mutating the selected branch. The pinned `tree-summary-abort-extension.test.ts` passes 1/1; native `navigate_tree_reports_abort_during_before_tree_and_keeps_branch_unchanged` passes 1/1 and proves no leaf/entry change or provider call. Native RED before the signal check failed at the `cancelled` assertion. Logs: `/tmp/pi-rust-repin3/core-modes/source-agent-session-manual-tree.log`, `/tmp/pi-rust-repin3/core-modes/tree-summary-abort-red.log`, `/tmp/pi-rust-repin3/core-modes/tree-summary-abort-green.log`.

## Re-pin manual compaction preserves queued follow-ups (e731bb033)

Pinned commit `ab741e64b` keeps input queued before manual compaction and delivers it once in the resumed turn. Rust `compact_inner` now calls the shared `stop_agent_run` path without clearing either session queue or the Agent queues; explicit `abort()` still clears them before stopping. The pinned `manual-compaction-steering.test.ts` suite passes 3/3. Native `manual_compaction_preserves_a_queued_follow_up_for_the_resumed_turn` passes 1/1 and checks exactly one stored follow-up, an empty follow-up queue, the final reply, and no unused responses. The explicit-abort queue regression and existing manual tool-compaction test pass 1/1 each. Logs: `/tmp/pi-rust-repin3/core-modes/source-agent-session-manual-tree.log`, `/tmp/pi-rust-repin3/core-modes/manual-compaction-queued-follow-up-green.log`, `/tmp/pi-rust-repin3/core-modes/abort-queue-preservation-guard.log`, `/tmp/pi-rust-repin3/core-modes/manual-tool-compaction-after-stop-split.log`.

## Q13 working-directory recovery hooks (4b checkpoint)

Frozen :870–871/:2315–2320 maps to optional cloned beforeRun/afterTurn callbacks. :1462 runs afterTurn before the unchanged restriction/prepared/duplicate/previous stop predicates. :2966 idle continue, :3034 lock-reserved prompt and :3251 registered command forward to a distinct replacement session; prompt releases its old turn-start permit first. Known-slash validation follows beforeRun under the permit, not before recovery. AgentSessionError stores a boxed Native/Callback source, retaining arbitrary rejection values and native properties; AgentError conversion preserves its source chain.

Actual runtime/source behavioral RED→GREEN: `continue_recovers_deleted_session_cwd_before_empty_transcript_returns`, see [bounded recovery matrix](agent-session-runtime.md#4b-recovery-checkpoint-2026-10-23). Composite26 current nonignored tests cover idle/streaming prompt and continue, registered-command context, reentrant same-session callback, raw/native/DOMException carriers, prepared relocation priority, real provider-turn activation and isolated process-cwd notice. Public afterTurn failure projects at frozen Agent.runWithLifecycle's catch into an error AssistantMessage; beforeRun failures remain rejected values. No restriction predicate changes or whole-session acceptance.

## Codex restriction context persistence (2026-10-23)

Frozen agent-session.ts:2792–2800,3083 records the original pre-transform/pre-expansion input after extension interception, before queuing/auth. `record_codex_restriction_user_request` writes `{requestId,userRequest}` using the shared UUID authority. Extension-origin, standalone and child/identity-required sessions skip it; empty agent IDs retain JS falsey behavior. `prepare_prompt_input` propagates append failure instead of suppressing it.

Proof: `codex_restriction_context` covers exact raw UTF-16 text, repeated-request UUID refresh, failed-auth ordering, transformed/handled input and six eligibility cases. Full actual-frozen `differential_rpc_mode` GREEN6/6 proves stored entry order and all existing response/event assertions. That checkpoint only persisted context. The following [guarded execution slice](provider-restriction-recovery.md) now wires advisory/validation/one-attempt execution and identity/cancellation guards, with eight bounded actual-frozen lifecycle scenarios GREEN; concurrent-state proof remains open.

## Q13 inherited session test failures (2026-10-24)

The parent serial run (68/71) exposed stale assertions, not production regressions. Frozen :2785–2800,3083 persists a `codex_restriction_context` entry before each supervised human prompt. `prompt_persists_user_and_assistant_messages` now checks that entry's exact data fields, the three persisted messages and their parent chain. Both navigation tests select the actual user entry and assert the restriction-context parent remains the leaf/summary attachment point (:6129–6132,6154–6158; session-manager.ts:2101–2112). They no longer mistake the first custom entry for a user or expect an empty root. Frozen agent-loop.ts:308 continues plain assistant replies until `end_turn`; the original navigation scripts exhausted their queue (and the second prompt's response) inside the first turn. Explicit text-plus-`end_turn` scripts now produce a checked four-entry sequence per turn: restriction context, user, assistant, tool result.

Parallel failures/hangs came from scripted sessions resolving the process-global API registry on each call while other fixtures reset it through refresh/reload or overwrite identical API names. The test-only injected `agent.streamFn` now owns its Faux provider. `scripted_sessions_keep_their_responses_across_other_registry_refreshes` reproduces two same-API sessions plus a registry reset and asserts distinct answers and consumed response queues concurrently. The corrected pre-fix RED returned no second answer because the first registry's refresh replaced the second session's transport. The former partial IDLE mutex is removed; no serialization or production behavior changes are used. At `9f372aac`, the full default-parallel `cargo test -j4 -p pi-coding-agent --test agent_session -- --nocapture` passes72/72 in45.86s, including both previously hanging tests and every thinking/faux case. Workspace all-target JSON check:0 errors/0 warnings; warning-mode target clippy:0 changed-line findings/511 unrelated diagnostics; fmt PASS; inventory686 files/186679 lines PASS, unchanged statuses. Changed Rust readability was reviewed manually (metric binary unavailable). Logs and command/revision proof: `/tmp/pi-rust-repin-lossless-interactive/agent-session-successor-*`. Expected uncaught-persistence panic and activity-publication-error fixture stderr remain visible and are not suppressed. No whole `agent-session.ts` parity claim.

## Conditional assistant tail removal

VERIFIED (static Rust audit): `agent_session.rs` uses `Agent::remove_last_assistant_if` for automatic retry and post-run overflow (any assistant tail), interruption cleanup (`Aborted` or `Error`, plus `ToolUse` when explicitly requested), and successful compaction when continuing (`Error` or `Length`). Each operation checks the current tail only; it does not search behind newer messages. Surviving message identities are retained. The existing stop-reason predicates, event sequence and queue ordering are unchanged. See the [Agent identity trace](agent.md#frozen-reference-identity) for the new native identity test. Restored pending-tool checks are tracked in [Agent loop](agent-loop.md).

## Restriction reference-identity dependency

The [Agent-owned identity authority](agent.md#frozen-reference-identity) now distinguishes equal-valued replacements from preserved prefix objects. Direct custom/bash appends and conditional retry/interruption/compaction tail removal use the source-preserving native operations. The subsequent execution integration captures the assistant's scoped message_end token alongside its owned value and validates the response against the same Agent-owned snapshot authority; eight actual-source lifecycle scenarios are GREEN.

Session-entry identity dependency2026-10-23: SessionManager owns a token per stored message entry; successful message-end persistence binds the current emitted token, and direct bash persistence binds append's returned token. SDK restoration, runtime setup, compaction, summary editing and tree navigation rebuild through the identity-bearing context projection and restore those tokens atomically. Frozen session-manager.ts:447–469 returns stored `entry.message` directly but constructs custom/branch/compaction objects; :542–560 preserves fitting kept messages and clones only truncated ones. Native uses one projection with origin IDs, not equality or a second context algorithm. `agent_identity_paths`2 GREEN includes actual-frozen context reference observations and real bash persistence; scheduler still pending.

## Thinking timeout dispatch

Partial checkpoint2026-10-23: frozen agent-session.ts:1707–1744,1939–1951,2041–2090,2659–2734,4083,5756–5778 map to native watchdog/ThinkingTimeoutDispatch ownership, one recovery, retry reporting and cancellation. Native `thinking_` focused tests9 GREEN include four new lifecycle tests plus existing main/child/tool/observer proof. Duration is binary64 with Node timeout normalization; default/error text is20 minutes. Each prompt/continuation owns one dispatch across post-run work; manual compaction uses the same continuation entry point. Re-pin e731bb033 restarts the deadline on each `ModelRequestStart`.

Actual frozen RPC recovery is now GREEN under the explicit [AGENTS.md](../../../AGENTS.md):19/39 approvals: the source oracle reuses `oracle/assistant-snapshots.ts` to copy actual events at push (no field replacement), and only this async-factory timeout case compares input+cacheRead totals while retaining exact output/cacheWrite/cost/totalTokens and every other value/type/presence. RPC object order follows the pre-existing semantic JSON contract in [rpc-jsonl](../../specs/rpc-jsonl.md); ordinary differential cases are unchanged. Frozen faux.ts465–468's async factory continuation warms the cache before recovery while native scheduling can warm it later. Proof: q15-thinking-timeout-rpc-approved-deviation-green-4.log. See [spec](../../specs/thinking-timeout-recovery.md).

Persisted fallback ordering is now a separate approved deviation2026-10-23, [AGENTS.md](../../../AGENTS.md):40: native-created AssistantMessages use the fixed native order; values/presence stay exact. The source aborted record has `usage,timestamp,stopReason,errorMessage`, native `usage,stopReason,timestamp,errorMessage`. `thinking_timeout_recovery_matches_frozen_rpc` now compares both actual persisted aborted records semantically and then parses/serializes/writes the actual TS-written record byte-exactly. q15-thinking-timeout-rpc-persistence-approved-green.log GREEN. Raw TS-written JSONL order remains preserved; no provenance carrier or persistence fallback was added.

**VERIFIED (nextest gate `44828e535`):** `thinking_timeout_recovery_matches_frozen_rpc` failed with JSON object field counts of 2 and 5. The fixture sent `get_messages` after `auto_retry_end` without waiting for settlement. **INFERRED:** The query response raced `agent_settled`. The fixture now waits for each real process to emit `agent_settled` after `auto_retry_end` and compares the ordered output through that event before sending the query. The complete ordered output and the persisted aborted-record assertions above remain unchanged. No production or timeout change.

The following [literal idle module/scheduler slice](idle-compaction.md) now implements `_scheduleIdleCompaction` at finalization, session-start and reload, with disposal cancellation; helper96 and scheduler4 tests GREEN. Restriction cancellation/attempt cleanup is now wired by the execution-state slice, whose concurrency/settlement proof remains open. No no-op hooks were added. Follow-up native proof now covers lock-held cancellation through a blocking input hook, one queued agent_end correction delivered before recovery, and one recovery allowance shared with a real extension-driven compact-and-continue path. Composite current proof: thinking_timeout six GREEN in q15-thinking-lifecycle-green-3.log, post-compaction case GREEN after preventing test-clock acceleration through its long streamed reply in q15-thinking-post-compaction-green.log. Production code unchanged.

## Q13 reload context lifetime (2026-10-24)

Frozen reload :5617–5635 and _buildRuntime :5551–5611 do not invalidate the outgoing runner; only dispose :2271 does. The native extra reload invalidation is deleted, not moved. Actual print extension-command process REDs cover pending/failed reload and old-context isIdle after successful reload; see [print-mode proof and source discrepancy](print-mode.md#reload-callbacks-and-old-context-lifetime). This does not change dispose invalidation.

## Q13 display queue projection

Frozen preview type/storage/getters and the interactive visibility consumer are mapped in [coordination visibility](coordination-visibility.md). At `15f0eca7`, the real-stream snapshot/provenance regression passes; full `agent_session` result is 52/53 with only the previously known `runtime_mailbox_delivery_prompts_the_session_and_removes_the_accepted_row` RED (`delivered mailbox prompt`). This is bounded queue proof, not whole-module parity or a mailbox fix.

## Q18 native error/path consumers

Provider human errors, auto-retry start/end error fields, compaction errors and required-auth failures stay native. AgentSession config/inner cwd, agent_dir, control_db_path, session-file accessors and export JSONL path/header values use JsString. Runtime persistence identity comparisons remain raw; export bytes encode only at the actual FS call. `lossless_agent_session_paths` contains a TS-created raw-session-path fixture through AgentSession and MultiAgentStore persistence identity; coding execution remains blocked by concurrent caller/helper migrations. No parent completion claim. Tree targets, leaf/cache IDs, labels, custom-entry and label callbacks remain native; Cow-backed entry projections are owned before crossing guards. Missing tree/materialization entry errors interpolate raw IDs. Materialization checks raw checkpoint provider/api/format/value fields, including the frozen array-value requirement, without decoding unrelated JSON. The same blocked target asserts raw missing-ID error units and reopen identity. Latest compile diagnostic `agent-session-path-compile-3.jsonl` reduced AgentSession primaries from 66 to 49; this is not runtime proof.

## Extension compaction callbacks (common pin, 2026-10-24)

[Contract](../../specs/extension-compact-callbacks.md). Frozen5432-5438 maps to the context `compact` binding and `complete_extension_compaction`: forward actual result, catch completion rejection into `onError`, normalize non-Error with String/error construction, and let error-callback failure reach the existing uncaught boundary. CompactOptions callbacks return existing CallbackError results; onError receives the branded error, not a message-only projection. No other AgentSession behavior changes.

Actual first RED `compact-callback-success-red.log` proves the prior TODO dropped completion. After callback API representation, `compact-callback-histories-red-2.log` runs all3source/native histories and shows only native producer events instead of completion/error/uncaught events. The intermediate API RED and one missing-import build probe are not runtime mismatch evidence. Native proof uses real SDK/extension context and a real compaction override hook, with an explicit private child for escape; source invokes actual `_bindExtensionCore` on the actual prototype with only its compaction producer controlled. TypedError/code and rawD800/DFFF fields are compared. Final GREEN/checkpoint artifacts pending in `/tmp/pi-rust-repin-core-tools/ledger.md`.

## Re-pin session-level idle wait (e731bb033)

`AgentSession.waitForIdle()` first waits for the core agent, then waits for `agent_settled` while the session dispatch remains active. The dispatch covers retry backoff and queued continuations. Rust waits for the core agent, then for all pending settlements to finish. A dispatch remains pending while cleanup starts the extension and notifies public listeners, even after it stops accepting cancellation. Manual compaction that takes over settlement keeps the wait pending across the handoff. Print/RPC and interactive command-context callbacks use `AgentSession::wait_for_idle` instead of `Agent::wait_for_idle`.

`tests/agent_session.rs::wait_for_idle_spans_retry_backoff_and_queued_continuation` gates an initial error, a session retry, and its queued follow-up. It proves the wait stays pending during backoff and while the queued continuation is active, then returns after the three provider requests finish. VERIFIED (2026-11-26): the focused test passes 1/1.

## Re-pin reload active tool names (e731bb033)

VERIFIED (pinned source): `getReloadActiveToolNames` starts with current active names, then appends default active names absent from the pre-reload tool registry. If initial names are `undefined`, every eligible default can return; if they are supplied, only names in that list can return. A default name present in the old registry stays inactive if it was not active.

Rust `AgentSession::reload` now computes the same ordered selection before rebuilding the tool registry. VERIFIED (2026-11-26): `reload_active_tool_names_add_only_new_defaults_allowed_by_initial_configuration` passes 1/1 for missing/default names, order, duplicates, and the `None` versus `Some([])` distinction. `idle_compaction_arms_restored_context_at_startup_but_not_reload_observer_or_error` passes 1/1 and exercises the reload caller. The helper test targets the deterministic name-selection boundary; `session_updates_code_index_tools_when_executable_availability_changes` separately exercises a built-in tool appearing and disappearing under controlled `PATH`, covering the caller integration.

## Runtime tool registration order (W108)

At pin `0da55c1d3`, `agent-session.ts:4502–4529` iterates the tool registry's `Map` to restore allowlisted tools and to append newly registered tools without an allowlist. Rust collects the ordered definitions into an `IndexMap`, so both paths preserve the built-in and extension insertion order. `late_registration_reactivates_allowlisted_tools_in_registry_order` clears the active tools in a real extension command, registers `echo_test`, and checks the exact `getActiveTools()` order, including `end_turn`.

## Re-pin `bc4397cf9` / `27637022a`: refresh the current model on reload

Frozen `agent-session.ts` refreshes the model registry from `models.json`, then replaces the active model when the same provider/model ID is present and calls `setThinkingLevel` to clamp the current level against refreshed metadata. Missing registry entries leave the current model unchanged. Rust `AgentSession::reload` now refreshes `ModelRegistry` instead of only resetting API providers, then refreshes the current model after rebuilding the runtime. The shared refresh helper also clamps after extension provider registration or removal.

VERIFIED (2026-11-30): `agent_session_services::reload_models_json::reload_refreshes_current_model_and_clamps_thinking_for_the_next_request` records real Anthropic request bodies through a local HTTP server. The selected model starts at `off` and sends disabled thinking; after the file adds `forceAdaptiveThinking` and `thinkingLevelMap.off = null`, reload changes the level to `low` and the next request sends adaptive summarized thinking with `output_config.effort = low`. The pre-implementation test failed at the unchanged `off` level. The focused Rust test passes 1/1; the `agent_session reload` filter passes 4/4 (`/tmp/pi-rust-repin6/session/final-agent-session-reload.log`). Touched-crate Clippy passes.

## Exported symbols

| TS | Rust | Tests |
| --- | --- | --- |
| `AgentSession` | `AgentSession` | `tests/agent_session.rs` (42), `tests/differential_agent_session.rs` |
| `AgentSessionConfig` | `AgentSessionConfig` | same |
| `AgentSessionEvent` | `AgentSessionEvent` + `AgentMessageEvent` | event assertions + differential |
| `AgentSessionEventListener` | `AgentSessionEventListener` | — |
| `PromptOptions` | `PromptOptions` | prompt/steer tests |
| `ModelCycleResult` | `ModelCycleResult` | cycle tests, differential |
| `SessionStats` / `ContextUsage` | same | stats/context tests, differential |
| `SupervisorDecisionRequester` | same | LLM reviewer path |
| `getAssistantMessageText` | `get_assistant_message_text` | duplicate/stat paths |
| `shouldContinueInterruptedSession` | `should_continue_interrupted_session` | unit helper |
| `isPermissionPromptProtocolTool` | `is_permission_prompt_protocol_tool` | discovery tests |
| `DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE`, `buildDetachedToolCallCompletionEntry` | `DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE`, `build_detached_tool_call_completion_entry` | `tests/agent_session_runtime_mailbox.rs` (detached completion delivery) |
| `bindAgentSessionMutationTargetResolver` | `bind_agent_session_mutation_target_resolver` | `tests/agent_session_mutation_target.rs` |
| `detachRunningTool` / `detachBashTool` / `hasDetachableTool` / `hasDetachableBashTool` | `detach_running_tool` / `detach_bash_tool` / `has_detachable_tool` / `has_detachable_bash_tool` | `tests/agent_session.rs::detach_running_tool_and_detach_bash_tool_delegate_to_the_tool_detach_registry` |
| `getToolDetachRegistry` context action | `get_tool_detach_registry` in `build_extension_context_actions` | same test reads the registry through `ExtensionContext::tool_detach_registry` |

## Behavior coverage

- Constructor: role/capability validation, tool registry, system prompt rebuild, hooks,
  extension runner construction, control-db path installation, permission rule store,
  supervisor requester default, detached-job lifecycle binding.
- Base tools: `createAllToolDefinitions` rebuilt on every `_buildRuntime` from current
  settings (read auto-resize, bash command prefix/shell path/detach registry/background
  jobs); `baseToolsOverride` path appends `end_turn`; active names are deduplicated in
  insertion order. `includeAllExtensionTools` (:5535–5538) activates every registered
  extension tool before SDK custom tools; the native branch had omitted extension tools
  (found by bridge verifier 378; proof
  `agent_session_runtime::construction_activates_tools_registered_at_extension_load`).
  The old BashSessionEnvironment/provider consumer and its old-only
  test were removed mechanically under the [current bash re-pin](bash.md); frozen
  has no session PI_* injection/stripping contract.
- Events: `_handleAgentEvent`, persistence on `message_end` (a failed `appendMessage`/custom/bash append is an uncaught throw, matching the source's handler with no try/catch; proof `tests/agent_session.rs::persist_failures_are_uncaught_like_the_typescript_event_handler`), queue removal,
  duplicate-turn guard, `agent_end.willRetry`, extension event emission,
  runtime message markers (`AgentSessionEvent::Message`).
- `dispose`: aborts retry/compaction/summary/branch/bash and the agent, clears the
  thinking-phase deadline, invalidates the outgoing extension runner with the exact
  stale-ctx message, stops runtime-mailbox polling/wake, disconnects the agent
  subscription, clears listeners, then runs `cleanupSessionResources(sessionId)`.
  Cleanup failures surface as `AggregateError` (throw_uncaught, since `dispose` is
  infallible in Rust). Proof:
  `agent_session_runtime.rs::new_session_invalidates_the_outgoing_extension_context`,
  `new_session_cleans_up_the_outgoing_session_resources`.
- Prompting: `prompt`, `_promptTurn`, input hook, skill/template expansion, streaming
  queue errors, extension commands, `steer`, `followUp`, `continue`, `interrupt`,
  `abort`, `sendCustomMessage`, `sendUserMessage`, `clearQueue`, reservations.
- Models/thinking: `setModel`, `cycleModel`, scoped models, `setThinkingLevel`
  clamping, `cycleThinkingLevel`, queue modes, extension `model_select` /
  `thinking_level_select`, control-db model/thinking persistence. Control-db
  write failures propagate (`set_model`, `cycle_model`, `set_thinking_level`,
  `cycle_thinking_level`) as the source throws; the approval
  reviewer cannot reject through its `Option`-returning hook, so a goal-read
  error blocks the tool call (fail closed, recorded in `session-manager.md`).
- Retry: `_isRetryableError`, `_prepareRetry`, `auto_retry_*` events,
  `notifyProviderRetry`.
- Compaction: `compact`, `_checkCompaction`, `_runAutoCompaction`, `appendCompaction`,
  context estimate, materialization, abort hooks, compaction extension overrides.
- Bash: `executeBash` over `bash_executor` (shell prefix, streaming
  caller onChunk callbacks and abort tokens), `recordBashResult`, pending flush,
  `abortBash`. `detachRunningTool`/`detachBashTool` and
  `hasDetachableTool`/`hasDetachableBashTool` delegate to the session's
  `ToolDetachRegistry` (`detach_running`/`has_running`); detaching does not
  unregister the handle, matching the source where the tool's subscription
  unregisters when its execution ends.
- Permissions: tool gates, auto-approve reviewers, approval orchestrator, MCP
  permission-prompt protocol tool (discovery/config, rule-store skip, updated input
  write-back), human UI reviewer (including the `Allow always` background
  `permission-config` spawn), supervisor LLM reviewer with read-only
  `approvalKind` auto-approval. Reviewer, UI-dialog, and Supervisor request
  failures propagate through `ApprovalReviewer` and become error tool results via
  the agent loop's `prepareToolCall` catch, matching the source instead of
  allowing or blocking the call. Proof:
  `human_allow_always_spawns_the_permission_config_agent`,
  `llm_reviewer_auto_approves_read_only_builtin_tools`,
  `llm_reviewer_does_not_auto_approve_extension_tools_reusing_a_read_only_name`,
  `human_approval_ui_errors_abort_the_tool_call`,
  `supervisor_requester_errors_abort_the_tool_call`.
- Session: names, compaction summary edits, `navigateTree` (no-summary and
  summarization paths with `session_before_tree`/`session_tree` and branch-summary
  attachment), fork selector, stats, context usage, `exportToJsonl`, `exportToHtml`,
  `getLastAssistantText`, `createReplacedSessionContext`.
- Frozen `agent-session.ts:3598-3605` releases the mailbox drain immediately
  before `_promptTurn`. Native passes ownership of the drain guard through
  claimed delivery and drops it in `prompt_mailbox_messages` before `prompt_turn`.
  Acceptance remains in prompt preparation; receipt persistence, canonical-row
  deletion, and finally-style unaccepted-claim release are unchanged. Proof:
  `agent_session_runtime_mailbox::idle_mailbox_prompt_completes_tool_result_and_next_assistant_turn`
  runs idle delivery -> faux read call -> successful tool result -> next assistant,
  with inbound coordination enabled and a five-second Tokio timeout. Retaining
  the guard times out after the successful read result (RED and explicit mutant).
- Runtime coordination: `drainRuntimeCoordination`, mailbox delivery at prompt /
  post-agent-run / after-tool-result checkpoints (steer vs prompt), extension
  `runtime_mailbox` interception, detached tool-call completion entries, shared-channel
  formatting/cursor delivery, listener registration on first drain.
- Multi-agent: activity publishing for `agent_start`, `tool_execution_start/end`, and
  `agent_end` with exact runtime ownership; relocation continuation via
  `AgentEndSessionContinuation::CwdRelocation` and `activateToolResultRelocation`.
  Publication failures throw out of `_handleAgentEvent` (frozen agent-session.ts:1650,
  1766-1774); the Agent reports listener errors and continues the run (frozen agent.ts:615-620),
  so the prompt resolves and no activity is recorded
  (`activity_publication_errors_are_reported_without_aborting_the_run`; the old-pin
  abort assertion was replaced at re-pin).
- Re-pin gap: `runtime_mailbox_delivery_prompts_the_session_and_removes_the_accepted_row`
  is RED. Prompt-mode delivery is gated on `has_configured_auth` (frozen agent-session.ts:3573),
  and the old-only `model_runtime.rs` (model-runtime.ts is absent at the pin; coverage
  "Removed by re-pin") lets a deferred `spawn_refresh` claim a newer availability seq,
  so the awaited refresh's snapshot is discarded. Resolved by the model-registry re-port.
- Thinking-phase deadline: the 15-minute timer is armed on `agent_start` and after the
  last tool result, cleared on tool start/`agent_end`/abort/dispose, restarted by idle
  steering, skipped for observer runtimes and non-positive timeouts, and the recorded
  timeout error replaces the aborted run error. Proof:
  `thinking_phase_deadline_caps_main_session_thinking_but_not_tools`,
  `thinking_phase_deadline_reports_the_child_subject`,
  `thinking_phase_deadline_skips_observer_sessions`.
- Runtime mailbox timers and steering: the 30s polling timer, 60s listener heartbeat,
  SIGUSR2 signal wake with the keepalive guard, dynamic metadata control-db
  resolution, steering delivery acknowledgement, and runtime-mailbox steering turn
  finalization (including deferred terminal results for active descendants).
  VERIFIED re-pin branch: frozen `agent-session.ts:2756–2818` detaches registered running
  tools on the streaming/no-checkpoint path only when an eligible pending steer is not
  targeted at `when_waiting`; it then returns without delivering or claiming the row.
  Native uses the non-claiming mailbox query and existing detach registry. Tests assert
  detachment plus an unchanged pending row, and the `when_waiting` exclusion.
  Proof: `agent_session_runtime_mailbox` 14/14, including
  `detach::pending_steer_detaches_running_tools_without_delivering_before_a_checkpoint`
  and `detach::when_waiting_steer_does_not_detach_tools_during_streaming`; the signal-wake
  target has separate coverage.
- Re-pin `78cef9927`: user-originated steering received from the selected-agent view or RPC is stored with `fromUser: true`, delivered as the body alone, and uses `InputSource::Interactive`. Tool-originated steering keeps the coordination envelope and extension source. `agent_session_runtime_mailbox::selected_agent_steering_reaches_child_as_interactive_user_message` and `steering_delivery_marks_the_store_message_and_completes_the_agent` cover both paths; the actual-source persistence and formatter tests prove exact stored JSON and formatting.
- Background compaction: speculative cache generated during tool turns at 70% of the
  context window, reused by the next threshold compaction, invalidated on session/model/
  prompt/settings drift. The cache snapshots branch entries and the extension runner
  and honors the `compaction` hook before the local summarizer. See the
  [extracted-module trace](agent-session-background-compaction.md) for retry and branch proof.
- Compaction extension boundary: `session_before_compact` preflight and the
  `compaction` provider event for manual and automatic compaction, cancel handling,
  extension-provided results when built-in compaction is disabled, and `fromHook` on
  every compaction entry. Proof: `agent_session_compaction_extensions` (9).
- Extensions: runner construction, `bind_core` actions/context/provider actions,
  `bind_extensions`, tool gates/reviewers/tool_call/tool_result hooks,
  `before_agent_start`, `input`, resources discovery, internal `model` command,
  `bind_session_runtime_relocation` + `AgentSessionRuntime::bind_session_runtime_actions`.
- Detached jobs: `bind_detached_job_lifecycle` provider from `MultiAgentStore`,
  terminal-outbox projection delivery on prompt.

## Definition carriers

- `AgentSessionConfig.base_tool_definitions` / `custom_tool_definitions` carry extension-style tool definitions
  that the session wraps with its live `ExtensionRunner` context (source info `<builtin:name>` / `<sdk:name>`).
  They preserve prompt snippets/guidelines and let coordination tools run with the runner context; `base_tools`
  remains the AgentTool seam used by tests.

## Gaps (explicit)

Adversarial/pathological inputs, exceptional OS/runtime fault shapes, numeric extremes and Node/V8/libuv scheduling oddities retain the repository exclusions; existing lossless carriers and realistic user-visible behavior remain required.

## Deviations

- `set_sandbox_profile` reads the status color through `try_current_theme()` and
  returns `Theme not initialized. Call initTheme() first.` as a session error;
  the source's `ctx.ui.theme` throws and the caller reports it.

## Discrepancies

- `AgentSession::compact` returns `core::compaction::CompactionResult` instead of
  `unknown`; typed API excludes the JS loose shape (approved typed-core rule).
- Runtime coordination `hasConfiguredAuth` uses the model-runtime snapshot, matching
  the source; a runtime created with `refreshOnCreate: false` must refresh before
  mailbox prompt delivery.
- The `Allow always` spawn failure path logs `Failed to spawn allow-always agent:`
  plus the tool error message; the source's `console.error` also prints the JS
  error stack.
- Differential `differential_agent_session` compares provider usage
  (`input`/`output`/`cacheRead`/`cacheWrite`/`totalTokens`), context usage
  `tokens`/`percent`, events, messages, stats, fork selector, navigation, and
  session/export JSONL byte-for-byte with no numeric normalization. Both sides run
  one active `end_turn` tool and a fixed custom system prompt
  (`"Differential system prompt"`). The oracle's stream adapter removes the
  TS-only `AgentTool` fields `label` and `executionMode` before handing the
  context to the faux provider, matching the provider-facing `Tool` shape Rust
  sends; real provider adapters drop those fields too.
- `getUserMessagesForForking` returns typed `UserMessageForForking` objects matching
  the TS `{entryId,text}` wire shape.

## Session names (v15 store and revision-write delta 91f3a0265)

The approved v15 store keeps display names in session metadata, not JSONL. The revision-write delta makes `set_session_name` accept `expectedRevision` and return `SessionNameWriteResult`. It emits `SessionInfoChanged` to subscribers and extensions only when `written` is true. `clear_session_name` delegates to an unconditional clear. Neither path appends JSONL. RPC still sends only the name and uses an unconditional write; its wire shape is unchanged.

Proof: `agent_session::session_name_round_trips_through_session_metadata_state`, `agent_session::stale_session_name_write_adopts_external_name_without_emitting_an_event`, `repin_control_sessions::session_name_revisions_preserve_external_writes_and_reject_stale_updates`, and `rpc_mode_session_name` (real RPC process; metadata value and no session-info entry). `suite_extensions::session_autoname::session_name_tool_matches_frozen_registration_refusals_and_updates` compares the updated extension flow against the frozen tool.

## JS-value boundary regression (2026-10-20)

Shared JS stringify/object enumeration is used at this module's audited observable boundary; values and parser errors are unchanged. Concrete counterexamples and per-boundary tests: [JS-value proof](../js-value-semantics-proof.md).

`export_to_jsonl` also uses shared stringify for header and linearized entries, matching pinned `agent-session.ts:5999,6005`. `jsonl_export_preserves_javascript_value_bytes` writes real JSONL with numeric keys, float-backed integers and an unsafe integer; only serialized bytes change.

## Q18 native consumer follow-up
Control DB, model/runtime and session-manager errors propagate message authorities rather than Display encoding. Native skill/template names and paths flow through slash commands and skill invocation. Skill expansion now follows frozen `_expandSkillCommand`: parse/read failure emits `skill_expansion` and preserves the original command; the old Rust parser-to-original-file fallback was an implementation discrepancy, not a frozen-source behavior. `invalid_skill_frontmatter_emits_native_path_error_and_keeps_original_command` was added before replacing the fallback; `skill-expansion-red.jsonl` remains library-compiler-blocked. Runtime acceptance not claimed.

## Q18 remaining native adapters (2026-10-22)

Tool prompt snippets/guidelines and stored maps, discovered extension resources/
source labels/baseDir, Bash shell options, and settings-backed theme selection
retain native text. Permission tool names remain approved opaque scalar metadata;
unpaired settings values reject explicitly at narrowing. SDK default provider/
model IDs use the same explicit rejection. No Display round trip.

Supervisor project resolution and goal/request construction now occur inside
SupervisorApprovalCall. Frozen agent-session.ts:1389 and approval-reviewer.ts:12
propagate thrown request-callback failures; there is no catch or human/deny
fallback for thrown errors. The old default project ID is removed. An isolated
process test constructs a real session with invalid raw-key project config and
asserts native error plus no requester invocation. Snippet/resource-label fixtures
check exact raw units. Written but unexecuted while coding compilation is blocked.

Remaining diagnostic dependencies at replacement-adapters-1: parent native Bash
executor/controlDB/mailbox APIs, UI theme-name result, and209 claim ID; parent
already has several of these awaiting the lane's next clean refresh.

Q15 correction2026-10-23: bash_execution_update/BashExecutionUpdateEvent and ExecuteBashOptions.id are removed old-only. Frozen executeBash5807–5810 accepts only excludeFromContext/operations and passes the caller onChunk directly at5825. Real callback streaming/commit assertions remain in execute_bash_records_streams_and_commits; raw RPC request IDs remain proven on actual bash responses and the full source/native bash-response process fixture, not an invented chunk event. UserBashEvent.cwd stays native through extension dispatch.

## Q5 executable-availability consumer (2026-10-23)

Frozen `agent-session.ts:5551–5579` builds default base definitions through `createToolDefinitionsForAvailableExecutables`; the override branch is unchanged. Native `rebuild_base_tool_definitions` uses the same helper. Both it and `build_runtime` return Result, propagated through AgentSession::new and reload; a deleted process cwd remains a catchable build failure, not a process crash. Failed availability lookup does not replace the prior definition/tool registry.

`session_executable_availability` runs isolated child processes with controlled PATH and private HOME/state. Real AgentSession registry names match the frozen index's filtered definitions. A second process case removes the current directory and compares the shared executable helper plus native reload rejection with the actual frozen `_buildRuntime` method's uv_cwd throw and retained-registry state. The existing shared node_fs formatter already matches Node's contextual deleted-cwd message; no formatter or existing generator/core expectations changed. Native AgentSessionError retains its established message-based boundary.

RED log: `/tmp/pi-rust-repin-core-tools/session-availability-red.log`: registry contained 19 rather than frozen 16 names; reload incorrectly returned success after cwd deletion. GREEN/check recorded by the lane checkpoint. Index and utility details: [tools index](coding-agent-tools-index.md), [executable](executable.md).

## Q15 current-state statistics correction

Frozen `agent-session.ts:6233–6280` iterates state.messages and sums assistant usage only. Native get_session_stats formerly folded all persisted entries, retaining7 historical messages after navigation selected an empty root. navigate_tree already rebuilds Agent messages correctly (frozen:6177–6179); navigation and cwd recovery remain untouched. Private add_session_message now accepts current Agent messages; caller audit found no other helper consumer. [Contract](../../specs/session-statistics.md).

Behavioral RED: `q15b-differential_agent_session-current-4.log`, all pre-navigation/events/export assertions match, post-navigation native7 vs frozen0. Source oracle now uses actual ModelRegistry/AuthStorage and Agent, retains tool metadata, and applies the approved2026-10-22 immutable-event snapshots at source stream.push through shared assistant-snapshots.ts (frozen faux.ts:386 pushes before :388 mutates arguments). No argument assertions weakened.

2026-10-25 UUID checkpoint follow-up: approval dialog raw-string rejection exposed three HandlerError→AgentError message-only conversions (tool gates, auto-approved review, approval orchestration). All now use the shared Error.message/String(error) policy and retain the original callback; `agent_session::human_approval_ui_errors_abort_the_tool_call` is the production-boundary RED/GREEN regression.

## Re-pin model/thinking audit (2026-10-25)

Frozen :4120–4326 at the 4f baseline was audited against native model selection, scope cycling, thinking and queue-mode setters. Explicit scopes then filtered only configured auth; the e731 re-pin below adds current catalog membership before cycling. Scope coverage and current position compare provider/id via `modelsAreEqual`, not whole model metadata. Cycle uses the same selection path as direct set: child model publication precedes mutation, settings defaults stay unchanged for child agents, session model/thinking persistence and `model_select` source remain exact. Existing thinking tests cover clamping, persistence and child publication.

At the 4f baseline, whole-module re-pin remained partial: prompting/queues/hooks, compaction/retry, branching/tree, bash/export and event audit were still open. The e731 row closure is recorded below. Runtime scheduling and adversarial input gaps follow the repository parity bar.

## Re-pin model cycle excludes catalog-removed models (e731bb033)

Pinned commit `f290fcf83` filters a saved scope against current registry membership before checking auth. Native `cycle_scoped_model` now uses `ModelRegistry::find` and configured auth; the order and model metadata stay unchanged. `cycle_model_matches_frozen_for_unregistered_scope_and_changed_metadata` compares both directions with the pinned SDK and covers a saved model absent from the current catalog. The pinned `agent-session-model-extension.test.ts` passes 49/49 in the changed source suite. Native RED `/tmp/pi-rust-repin3/core-modes/cycle-skips-removed-model.log` selected the removed model; GREEN `/tmp/pi-rust-repin3/core-modes/cycle-skips-removed-model-green.log` passes 1/1.

## Session-level Codex quota fallback removed (2026-11-23)

The 2026-10-25 entry described pre-removal source and was wrong for the locked pin. VERIFIED: source commit `7370862a76504ecfd172574ecf433d22f1fed4a3` (`fix(coding-agent): remove session-level OpenAI quota fallback`) deletes `_findQuotaFallbackModel`, `_prepareQuotaFallback`, visited-provider state and fallback `model_select` emission from `packages/coding-agent/src/core/agent-session.ts`; `git merge-base --is-ancestor 7370862a76504ecfd172574ecf433d22f1fed4a3 258073c32` succeeds. The pinned `AgentSession` does not switch accounts after quota exhaustion. Keep `codex-quota-fallback.ts` for supervisor request evaluation. Native `codex_quota_exhaustion_does_not_select_other_accounts_like_frozen` compares the provider sequence with the pinned session oracle; `packages/coding-agent/test/agent-session-retry.test.ts` also asserts no account selection for Codex quota errors.

## Re-pin tool activity detail wiring (2026-10-25)

After merging parent `4eff32510`, frozen :1745–1753 now calls the shared `agent_activity_detail::summarize_tool_arguments` on tool start, stores the exact UTF-16 detail with the active tool, and publishes it through `AgentCurrentActivity::Tool`. Extended the real provider/tool/store lifecycle test `publishes_multi_agent_activity_across_agent_and_tool_events` to assert `query: " inspect\n  files "` publishes `detail: "inspect files"`; RED `/tmp/repin-agent-session-activity-red.log` observed `None`. The shared helper's frozen differential remains owned by the runtime-services lane. No runtime-module or cross-lane semantic edits.

## Re-pin idle steering return boundary (2026-10-25)

Frozen :3360–3383 starts idle continuation without awaiting provider completion; native previously awaited the whole turn. `steer` now spawns the continuation with the same logged-error boundary. Actual-frozen `idle_steer_returns_before_the_provider_turn_finishes` uses a gated provider response and an existing transcript, proves the provider started, and asserts steering settled before releasing that response. RED `/tmp/repin-agent-session-steer-red3.log`: native false versus frozen true. No timeout or assertion was weakened; the response gate is released and the agent settles before test exit.

Frozen :2610 calls `_runAgentContinuation` before `release()`, so its synchronous prefix emits `agent_start` before `steer()` resolves and RPC writes its response. Native spawned the whole continuation; under host load the RPC `steer` response overtook `agent_start` (`rpc_external_steer_truthiness_and_export_html_nullish_paths_match_frozen`, full-suite failure 2026-12-04). `steer_from` now polls the continuation once while holding the turn-start guard, then detaches the rest. The agent loop yields once after `agent_start` (frozen agent-loop.ts:109/162 `await emit`), so that poll stops before `turn_start` drains the queue; without it `queue_subscription_rebinds_without_duplicate_or_stale_output` lost its queued steer. `idle_steer_emits_agent_start_before_returning` runs on a current-thread runtime and fails on the old spawn (events at return: `queue_update`, `steering_message_queued`).

## Re-pin compaction preflight result (2026-10-25)

Frozen extensions/types.ts:1300–1302 exposes only `cancel` on `SessionBeforeCompactResult`; frozen agent-session.ts:4375–4389 and auto-compaction ignore any legacy `compaction` property. Removed that old field from the native result type and stopped applying preflight summary overrides. Only the `compaction` event supplies summaries. Mechanical fallout: `pi-coding-agent-tools/core/extensions/types.rs` and extension cancellation fixture. Parent explicitly approved field deletion in the same commit. `manual_compaction_preflight_only_cancels_and_forwards_custom_instructions` sends legacy serialized data through the real native handler and compares an actual frozen manual-compaction invocation with an injected preflight result: both must reject disabled built-in compaction without a compaction-provider result or saved compaction. RED `/tmp/repin-agent-session-preflight-red5.log` observed native legacy summary versus frozen disabled error. The fixture has seven messages, exceeding frozen's three-message protected suffix. An earlier under-seeded fixture never reached preflight; a user-ended native legacy-success fixture resumed unexpectedly and was cancelled with its entire test/oracle process groups, verified exited. Those probes are not parity evidence.

## Re-pin manual compaction turn-start lock (2026-10-25)

Frozen :2090–2110/4541 releases turn-start ownership before awaiting the resumed provider turn, and flushes pending bash messages in its finalizer. Native previously retained the guard through that entire resumed turn. `compact_inner` now transfers its existing guard to the continuation helper, which releases it before awaiting the continuation and always flushes pending bash. No second lock or coordinator was added. `resumed_manual_compaction_releases_turn_start_for_streaming_input` gates the real resumed provider, submits a streaming follow-up prompt, and asserts acceptance before the response gate opens; its oracle invokes actual frozen compaction with an injected compaction result and the same provider gate. Native RED `/tmp/repin-agent-session-compaction-lock-red.log` timed out at input acceptance.

## Re-pin branch-summary authentication (2026-10-25)

Frozen :6097 uses `_getRequiredRequestAuth`, not best-effort compaction auth. Tree summarization now rejects missing credentials before invoking the provider, preserving the full login guidance. `navigate_tree_summary_requires_auth_before_calling_provider_like_frozen` compares an actual frozen missing-provider request against native with a queued summary that would otherwise succeed. RED `/tmp/repin-agent-session-tree-auth-red.log` observed native success versus frozen auth error. The oracle receives native's package directory through `PI_PACKAGE_DIR` so both complete error strings name the same installation docs; no message content or fields are removed.

## Re-pin empty tree summary and label (2026-10-25)

Frozen :6156/6168/6182 tests summary and label truthiness before persistence. Native now skips empty extension summaries and labels instead of creating an empty branch-summary/label entry. Real native extension/store test `navigate_tree_empty_extension_summary_and_label_match_frozen` compares actual frozen navigation with an injected empty summary/label: no saved summary, no labels, root leaf, absent result summary entry. RED `/tmp/repin-agent-session-tree-empty-red2.log` observed one summary and label plus a non-root leaf.

## Re-pin JSONL export filesystem boundary (2026-10-25; extracted 2026-11-24)

Frozen :6353–6390 retains Node filesystem failures. JSONL export now checks whether the parent exists before mkdir, distinguishes file open from write, and retains native message/name/code/errno/syscall/path via the shared Node error carrier instead of wrapping errors in Rust prose. Actual-frozen `jsonl_export_directory_target_preserves_frozen_native_error` compares complete errors for a directory output, an existing-file parent and an intermediate non-directory component; the original file bytes must remain unchanged. RED `/tmp/repin-agent-session-export-red.log` showed EISDIR metadata lost; RED2 showed native EEXIST mkdir versus frozen ENOTDIR open when the parent file already exists. OS-fault shapes remain the repository's one-line gap, not additional recovery behavior.

At `258073c32`, `AgentSession::export_to_jsonl` delegates to the new [session-export module](session-export.md). The extracted implementation resolves paths against the session cwd and reads the full persisted leaf ancestry before linearization, so reopened compacted sessions no longer export only their loaded slice. Focused export tests pass 4/4, caller error/value tests pass 2/2, and the current-pin multi-turn differential passes 1/1.

## Re-pin navigation during streaming (corrected 2026-11-23)

The 2026-10-25 note above was wrong. At the 258073c32 pin, `agent-session.ts:4942–4951` checks streaming before the current-leaf no-op and throws `Wait for the current response to finish before navigating the session tree.` The locked-source oracle returns this error while a provider response is active, even when the target is the current leaf. `AgentSession::navigate_tree` now returns the same error before its current-leaf check. The existing gated-provider test asserts the oracle error and unchanged leaf; the frozen-source assertion was RED against the prior Rust `cancelled:false` result.

## Re-pin recovery-flag lifetime (2026-10-25)

Frozen :1512–1514 resets overflow/length recovery flags at each user-message start, and :1540–1541 resets them on non-error/non-length assistant completion respectively. Replaced a native no-op comment with those mutations. `overflow_recovery_resets_when_the_next_user_request_starts_like_frozen` drives two separate user turns, each with overflow → extension compaction → terminal non-retryable provider error. Actual frozen compacts twice; native RED `/tmp/repin-agent-session-recovery-flags-red.log` compacted only once because its lifetime flag never reset.

## Re-pin compaction-boundary message identity (2026-10-25)

The repeated-overflow test stayed RED after flag resets: native discarded the second persisted error solely because its timestamp preceded/equalled the compaction timestamp. Frozen :299–319 uses stored message reference/branch order first, timestamps only for synthetic messages. `check_compaction` now receives the existing Agent-owned identity from post-run/pre-prompt callers, resolves its SessionManager entry, and compares branch positions before timestamp fallback. No value-equality identity inference or new carrier is used. The regression now pins every provider error timestamp to zero, proving persisted order wins deterministically; it retains exact two-compaction frozen expectation. `agent_session/restriction.rs` has mechanical identity-argument propagation only.

## Re-pin token threshold trailing messages (2026-10-25)

Frozen :242–253/4880–4887 adds estimated trailing messages after the exact assistant usage anchor when `thresholdTokens` is configured. Native uses existing Agent identity snapshot tokens to locate that anchor (never value equality) and adds the tail estimate. Actual-frozen `token_threshold_counts_messages_after_the_usage_anchor_like_frozen` restores a 400-token anchor plus an 800-character custom message with `thresholdTokens: 500`, a 1000-token context window, and model threshold 900; compaction must occur in prompt preflight before the next provider request. VERIFIED (2026-11-25): the test passes 1/1; `/tmp/pi-rust-repin2/session-rt6/agent-session-token-threshold.log`.

## Re-pin next-turn refresh compaction (2026-10-25)

Frozen :1402–1426 runs token-threshold compaction or installs ready background compaction before the previous prepare-next-turn hook, then replaces the turn context messages with current agent messages. Native previously only validated settings and forwarded the original turn. Added the literal `compact_for_next_turn` step before chaining the prior hook. The installed-hook integration test `next_turn_refresh_compacts_token_threshold_context_before_returning_snapshot_like_frozen` restores a persisted identity-bound 600-token anchor plus trailing custom content, invokes the actual installed hook, and compares source/native compaction count and returned summary context. VERIFIED (2026-11-25): the test passes 1/1; `/tmp/pi-rust-repin2/session-rt6/agent-session-next-turn-token-threshold.log`. No additional model run is started.

## Re-pin background event protocol/dispatch (2026-10-25)

Parent approved the narrow extension type/runner additions for agent-session's missing frozen events. `BackgroundCompactionStartEvent`/`EndEvent`, union tags, handler vectors/counting, registration methods, handler lookup and ordinary dispatch now map frozen extensions/types.ts:709–715/1410–1411. Actual frozen background generation emits start → compaction → end; `background_compaction_event_wire_tags_match_actual_frozen_emission` previously rejected the start tag (`/tmp/repin-agent-session-background-event-red.log`). The native registration/dispatch fixture records both callbacks in order. This checkpoint exposes the protocol; session generation emission/finalization is the next slice, not yet claimed. Types/runner hunks are deliberately local for the successor extension lane.

## Re-pin background event finalization (2026-10-25)

Native background generation now emits start before the work and end after an awaited inner generation function. All inner cancellation/error/aborted returns therefore pass through end, matching frozen's finally without unwind machinery. The real provider/cache fixture now asserts both events; `cancelled_background_compaction_still_emits_the_final_end_event` covers the early extension-cancel return. RED `/tmp/repin-agent-session-background-finally-red.log` observed an empty event list. Pending-generation settlement and additional cache validity conditions remain separate audit work, not completed by this emission slice.

Background live-fixture correction: the inherited320000-character prompt doubled Faux input/cacheWrite accounting and reached foreground threshold compaction (`before` count1), so its old name/assertions did not prove background generation. The fixtures now restore an identity-bound80000-token usage anchor, send a small non-retryable provider error and wait for the end callback. Cancellation asserts no `session_before_compact`; success asserts exactly one during ready-cache installation, as frozen `_runAutoCompaction` requires. The earlier empty-event live probe is not valid background RED evidence; the actual frozen event-wire RED remains valid. No production thresholds or assertions were weakened.

## Re-pin disabled built-in background generation (2026-10-25)

Frozen :4622–4627 does not call a local provider when built-in compaction is disabled and the extension supplies no summary. Native now returns from the inner generation path in that case, still emitting the final end event. Actual-frozen `disabled_background_generation_without_extension_result_never_calls_provider_like_frozen` compares background-only provider calls and event order after a real native foreground turn; RED `/tmp/repin-agent-session-background-disabled-red.log` observed one unwanted provider call versus frozen zero.

## Re-pin pending background settlement (2026-10-25)

Frozen :4584–4599 aborts and awaits the cache's generation promise before clearing that same cache; taking a pending cache uses that cancellation path. Native cache now stores the shared generation future using the existing futures-util dependency, and cancellation awaits it through final extension-end handler settlement before clearing a matching token. `cancelling_background_compaction_waits_for_final_handler_settlement_like_frozen` gates the real native end callback, starts manual compaction, and compares actual frozen cancellation with the same end gate. RED `/tmp/repin-agent-session-background-wait-red.log` observed manual work completing before end settlement (true) versus frozen false. Both paths release the gate and settle all tasks before asserting.

## Re-pin background ancestor install and runner identity (2026-10-25)

Frozen :4556–4573 permits a snapshot leaf that is an ancestor of the current branch and requires the same extension runner object. Removed native's additional current-leaf-equality install gate. Actual-frozen `ready_background_cache_installs_from_an_ancestor_and_preserves_new_tail_like_frozen` gates background start, appends a custom tail, releases generation, and proves automatic install plus exact tail preservation without another prompt. RED `/tmp/repin-agent-session-background-ancestor-red.log` observed native installedfalse versus frozen true.

Parent explicitly approved a private Arc identity in ExtensionRunner::new, clone-preserving `same_instance`, and this cache comparison. Runner changes are small and do not touch dispatch algorithms or sandbox-profile ownership. The frozen alias/new-instance matrix verifies clones retain identity and fresh runners do not.

## Re-pin auto-compaction hook result boundary (2026-10-25)

Frozen :5044–5071 checks the auto-compaction signal before persistence and uses elapsed foreground time unless a cached generation duration exists. Native's extension-result branch previously persisted after cancellation and always stored zero duration when uncached. Added the source cancellation boundary before append and the source duration choice. Two actual-frozen installed-hook scenarios prove no saved compaction/aborted result after hook cancellation, and positive elapsed duration after30ms extension work. RED `/tmp/repin-agent-session-auto-hook-red.log` records both independent mismatches.

## Re-pin idle scheduling audit (2026-10-25)

Frozen :4736–4772 maps to native schedule/find/run idle-compaction helpers: prior timer cancellation; current provider/model and latest assistant selection; disposal/observer/settings/error exclusions; entry-identity/order boundary; deadline normalization; turn-start lock and queue/busy/reference recheck. The later reload call-site audit below found an additional native-only scheduling call; its RED/GREEN supersedes the old reload expectation in this paragraph. Native helper proof at1b498d9f1: `cargo test -j3 -p pi-coding-agent --test agent_session idle_compaction_ -- --nocapture` passes6, covering once-at-deadline, changed references/eligibility, queue/model/disposal/manual boundary, replacement timestamp, busy-tool completion and restored/startup/reload/observer/error contexts. `/tmp/repin-agent-session-idle-audit.log`. This is source audit plus native scheduler/lifetime proof, not a new whole-mode TS differential.

## Re-pin prompt steering finalization boundary (2026-10-25)

Frozen :3192–3201 completes runtime-mailbox steering only after the actual started `_runAgentPrompt` settles, including rejection; handled input, queued streaming input and rejected preflight do not enter that finalizer. Native previously completed/cleared tracked steering after every outer `prompt_turn` outcome. Finalization now belongs to the actual-run `Ok(Some(messages))` branch of `prompt_turn`; the runtime-mailbox caller retains its frozen outer completion call. The regression uses a real DB/store/lifecycle coordinator and gates the steered provider turn: queueing a follow-up incorrectly changes the worker from running to completed before that turn finishes. RED `/tmp/repin-agent-session-prompt-lifecycle-red.log`; no `agent_session_runtime` production changes or new carrier. Frozen-source audit plus native persistence/concurrency proof; no new actual-TS differential claimed for this boundary yet.

Actual frozen runtime differential added for the prompt finalization boundary: `oracle/agent-session-prompt-lifecycle.ts` runs the frozen AgentSession with a real source MultiAgentStore, lifecycle coordinator, SQLite runtime ownership/mailbox transport and a gated Faux turn. Source and native independently assert running while a follow-up merely queues, then completed with “follow-up done.” The fixture disables active tools exactly like the native fixture; leaving the end-turn tool active consumed additional provider replies and was invalid setup evidence, not a parity discrepancy. An initial nested-vs-flattened prepareChild setup error is likewise not parity evidence. Source bytes remain untouched. The regression is now both a native DB/concurrency test and an actual frozen differential; supersedes the preceding “no new TS differential yet” limit for this queued-prompt case.

## Re-pin optional prompt images (2026-10-25)

Parent approved Option<Vec<ImageContent>> and mechanical caller propagation after the actual input-handler differential confirmed the gap. Frozen :3070–3086 preserves options.images and nullish transform selection; :3136–3180 preserves that value through user-content building and before_agent_start. Native PromptOptions and prepared input now retain absence separately from Some(empty), and both extension emitters preserve it. RPC parsing/start_prompt and CLI initial print/interactive carriers propagate the existing option; image flattening remains only at actual content-array construction and the source sendUserMessage empty-image normalization (:3961–3993). No new carrier or alternate path. RED `/tmp/repin-agent-session-images-presence-red.log`: source [absent,[],[image]], native [absent,absent,[image]]. Workspace all-targets check passes before commit (`/tmp/repin-agent-session-images-workspace-precommit.log`); runtime GREEN pending. Caller edits are mechanical and do not change mode algorithms.

Core image-presence GREEN at11b31b220: both actual-frozen input/ before-agent-start differentials pass2 (`/tmp/repin-agent-session-images-presence-green.log`). Added a real RPC stdin/stdout test with registered input-extension file output, covering omitted/empty/populated images after RPC parsing, rather than relying solely on compilation of mechanical callers. It compares exact source/native image-report bytes and RPC output lines. RPC fixture code compiles under workspace all-targets check before commit; runtime result pending.

RPC input-presence process differential passes1 at488941fa0 (`/tmp/repin-agent-session-images-rpc-green.log`). The before-agent-start differential is extended with a populated image that continues into user-message content, alongside omitted/empty and transformed-empty cases; it now compares exact user content as well as extension-visible values. This guards against accidentally preserving metadata while dropping image content. Workspace all-targets compilation passes for that extension before commit.

## Audit scope status

Whole-file audit is closed by the final closure below. Earlier partial/GREEN-pending notes are historical checkpoints, not remaining work. Constructor/hooks, prompt/queues/coordination, events/continuations, model/thinking, compaction/retry, binding/build/reload and :5807–6444 have been audited against the common pin.

## Re-pin saved-compaction event and finalizer state

Frozen :4486–4519/:5084–5155 awaits session_compact after persistence/context replacement. Native previously never emitted that existing extension event. Manual cancellation and every auto completion also cleared their controller before compaction_end, unlike the source catch/finally boundary. The shared saved-event helper now selects and awaits the existing event; manual errors and auto success/cancel/error keep controller state through notification, then clear the matching controller. Manual success still clears before notification exactly as frozen. No extension carrier or callback API is added.

Source discrepancy classification: preserved source bug at4486/5084—the lookup uses the first entry with a matching summary, not necessarily the newly appended entry. The native helper uses `SessionEntry::as_compaction()` to include reopened records in that lookup, as frozen `0da55c1d3` does. `agent_session_compaction_extensions::reopened_history_supplies_the_first_matching_compaction_to_extensions` verifies that `session_compact` returns the first matching ID after a JSONL reload. The four real registered-hook/gated source/native scenarios independently assert event payload, promise settlement, ordering and public isCompacting state. `/tmp/repin-agent-session-saved-events-red2.log` is four genuine REDs. The first auto probes in red.log did not cross the threshold because percentage settings were absent; they are not mismatch evidence. `cargo check -j3 --workspace --all-targets` passes before commit (`/tmp/repin-agent-session-saved-events-workspace-check.log`). Runtime GREEN pending.

First post-fix run (`/tmp/repin-agent-session-saved-events-green.log`) passes both cancellation cases and fixes gated ordering/lifetime for success, but success payload checks still fail: bare CompactionEntry serialization omits the discriminator carried by SessionEntry. Parent approved a field-only event serializer using the existing tagged SessionEntry codec, without changing the Rust field type, storage codec, or callback API. The fixture now asserts serialized ExtensionEvent envelopes, compares all fields except explicit nondeterministic ID/time/duration substitutions, and decodes/re-encodes original frozen event records through the native event type. This tests the actual serialization boundary instead of an internal bare struct; entry-type assertions remain intact.

At9221088e4 all four gated frozen/native lifecycle cases pass (`/tmp/repin-agent-session-saved-wire-green.log`), including complete serialized envelope comparison and source-record native decode/re-encode. Focused integration passes27 /0 failures /1 private child probe ignored by default; the callback-history test explicitly exercises that child (`/tmp/repin-agent-session-saved-events-integrated.log`). The pin's coding-agent src/extensions have no production listener relying on mutation through a session_compact entry reference; owned entry copies follow the standing approval. One new test-only collapsible-if warning is fixed without suppression. Workspace all-targets check passes before the cleanup commit; source race-only replacement interleavings are not a new runtime matrix.

## Re-pin manual compaction during a tool turn

Frozen :4345/4483 derives willRetry from the run being active before abort, without excluding tool execution. Native added a pending-tool exclusion, which suppressed both retry flags and continuation. A real registered tool holds execution while its actual signal is aborted; both runtimes release the tool, save an extension summary, and settle the original and compact tasks. Genuine RED `/tmp/repin-agent-session-manual-tool-red5.log`: source retry=true/provider calls2/final “resumed”; native retry=false/calls1/empty final text. Removed the native-only flag, propagated parameter and now-unneeded argument-count suppression. The extended probe checks saved-event retry and compaction-end retry together. Earlier compiler probes, a wrong frozen typebox package name, and a source fixture with an unrefreshed tool registry are not parity evidence; the timed-out source child was terminated and process absence verified. The corrected source fixture binds/refreshes the actual runner and races startup against operation settlement. Workspace all-targets check passes before commit; runtime GREEN pending.

## Re-pin thinking-cycle missing-index branch

Frozen :4263–4267 uses indexOf=-1, so advancing an unlisted current level selects index0. Native mapped a missing position to0 before incrementing and wrongly selected index1. The valid xhigh tag on the ordinary reasoning Faux model is outside its available [off,minimal,low,medium,high] list; actual source selects off while native selected minimal (`/tmp/repin-agent-session-thinking-cycle-red2.log`). Native now computes the next index from Some(position), or0 for the source -1 case. No model-capability policy, carrier or API changes. Workspace all-targets check passes before commit; runtime GREEN pending. The earlier enum-spelling compiler probe is not runtime evidence.

## Thinking-event synchronous prefix

Parent confirmed that the runtime scheduling gap does not cover this prefix: frozen :4253 begins its async emit inline, and effort :184–186/:117–120 immediately persists mode, restores delegation tools and sets status. Native previously spawned an unpolled future. Generic registered-listener RED is `/tmp/repin-agent-session-thinking-sync-red.log`; actual unchanged effort RED with initialized per-thread theme is `/tmp/repin-agent-session-effort-prefix-red3.log` (source proactive/spawn_agent/active, native disabled/no tools/disabled immediately after setter). Earlier enum spelling and uninitialized-theme fixture probes are not parity evidence. Native now polls the existing event future once inline and spawns only a pending remainder; no API/carrier/dependency is added. Unsupported pending dispatch without Tokio now fails explicitly rather than silently dropping work. Sync, pending-settlement and real effort probes were prepared before the lighter-proof directive; no further non-persistence frozen matrix is required. Workspace all-targets compilation passes before commit; GREEN pending.

## Bash audit, 2026-10-25

Frozen :5807–5950 maps to the [bash lifecycle spec](../../specs/agent-session-bash-lifecycle.md). Empty prefixes no longer insert a newline. The single controller and post-record finalizer match source, including its classified overlapping-execution clearing behavior. Three native behavioral RED/GREEN tests cover command bytes, the exact aborted signals, controller clearing, and running state inside commit callbacks. Existing stream/abort/commit and persistence-number tests remain applicable; no persistence format changed. Whole-module status remains partial.

## Naming and summary-materialization finalizers, 2026-10-25

Frozen :5933–5994 maps to the [management lifecycle spec](../../specs/agent-session-management-lifecycle.md). Naming and clearing reuse the existing first-poll dispatch; the old unpolled spawn deferred immediate extension effects. Materialization authentication/settings now stay inside its finalizer scope: an auth failure no longer leaves isCompacting set or rejects retry as already running. Two native behavioral REDs now pass. Existing thinking-cycle/sync/pending/real-effort source tests also pass4 in the same six-test run (`/tmp/repin-agent-session-management-green.log`), closing their earlier GREEN-pending notes. No persistence codec or public API changed.

## Original HTML tool definitions, 2026-10-25

Frozen :5457–5505/:6322–6342 retains original definitions in its registry and supplies them to the exporter. Native reconstructed definitions from execution metadata and discarded all custom renderers. The private registry now retains that existing definition carrier alongside its executable projection; all replacements/filtering still use the same registry. Removed the obsolete reconstruction. Native actual-export RED/GREEN1 checks call plus collapsed/expanded result HTML after executing an SDK custom tool. No JSONL codec or public API changed. [Spec](../../specs/agent-session-html-renderers.md).

## Await tool-result relocation, 2026-10-25

Frozen :1550–1593/:1640–1680 awaits deliverToolResultRelocation after persistence. Native captured the original ID but discarded it. The actual message-end handler now awaits the existing runner API after persistence and preserves callback-error identity. A real tool schedules relocation; its yielding prepare callback sees the stored result, then the public relocation end event precedes activation, with no second provider call. Native RED/GREEN1; [spec](../../specs/agent-session-tool-result-relocation.md). The old direct-runner binding test alone did not cross this missing session boundary. No JSONL codec changed.

## Headless startup and runtime flags, 2026-10-25

Frozen :280–298/:980–986/:5192–5197/:5584–5588/:5617–5629 maps to the [headless/reload spec](../../specs/agent-session-headless-and-reload.md). Native omitted both headless environment controls and ignored its reload flag argument. The existing detach registry now receives the parsed delay; binding writes exact ready bytes and awaits release before session_start; the new runtime receives the existing ordered FlagValue map before runner construction. Three native RED/GREEN cases cover actual child-process controls and fresh-runtime flag preservation. Two private child probes are exercised by their parent tests. No new public API/carrier/dependency or persistence codec changed.

## Reload idle-compaction call site, 2026-10-25

Frozen :5617–5646 emits reload startup/resources but does not call _scheduleIdleCompaction. Native added that call and compacted restored history on reload even when startup had no history/timer. Removed only the extra call; existing armed timers are not cancelled. The existing lifetime test now asserts the exact source result for reload (zero compactions), retains its startup/observer/error/aborted cases, and advances time after yielding so an added timer actually fires in RED. Native RED1/GREEN1; the earlier native-only reload-positive assertion was not source parity evidence.

## Extension send dispatch and failures, 2026-10-25

Frozen :5334–5353/:3907–3952 starts custom/user sends inline and reports rejected sends through the captured runner's runtime error event. Native deferred custom commits in an unpolled spawn and discarded both send results. The adapters now reuse the existing inline poll and report errors with exact runtime path/event/message fields. Native registered-extension RED/GREEN2 covers immediate agent+storage effects and a real before-run callback rejection. The first unknown-slash fixture was invalid because source sendUserMessage disables command handling; it is not rejection evidence. [Spec](../../specs/agent-session-extension-sends.md).

## Whole-module audit closure, 2026-10-25

Status: **DONE for user-observable parity at 4f9e6f8a4**, under the parent lighter-proof directive. The exported-symbol and behavior maps above cover the module; the final call-site pass closes the earlier partial reservation.

- Construction, role/tool/permission hooks, model/provider callbacks and runtime binding/reload: existing permission/discovery/runtime/context tests plus the new headless, ordered-flag, reload-timer and extension-send cases. Callback errors retain the existing carriers; terminal-finalize store catch/log is closed, not a pending listener migration.
- Prompt/commands/input/images/steering/follow-up, coordination and continuations: existing prompt/queue/runtime-mailbox/restriction proofs, optional-image reciprocal events/RPC proof, and actual tool-result persistence→awaited prepare→end→activation. No legacy terminal drain at command entry.
- Model/thinking/retry and manual/auto/background/idle compaction: prior complete source audits and bounded frozen/native tests; thinking missing-index and sync/pending/real-effort observations are GREEN. Saved compaction event payload/persistence proofs remain reciprocal. Reload's old native-only timer assertion is corrected, not retained as parity evidence.
- Bash, names, summary editing/materialization and tree navigation: exact normal prefix/abort/finalizer/commit behavior; immediate naming listener effects; auth-failure cleanup; retained no-op/summary/auth/empty-label/tree persistence proof. The overlapping-bash clearing and duplicate-summary lookup source bugs are classified and preserved.
- Fork selector, current-state statistics/context usage, HTML/JSONL export and last-assistant text: audited against :6198–6444 and retained baseline tests. The selector uses all stored user entries, joins text blocks without separators and omits empty/image-only text; runtime fork itself belongs to AgentSessionRuntime. Statistics use current messages, post-compaction context fallback and source token/cost sums. JSONL re-chains the current branch with the existing lossless codecs; HTML now retains original custom renderers. No remaining realistic discrepancy is recorded in this module scope.

Final code revision `f4f7eac80` includes parent `de0bc84c7`. `cargo test -j3 -p pi-coding-agent --test agent_session --test differential_agent_session -- --nocapture` passes99 native +1 actual-frozen multi-turn tests;2 top-level ignored probes are invoked by passing headless tests. The differential retains exact session/export bytes and semantic event/model/usage assertions, alongside earlier reciprocal compaction/RPC/metadata proofs. Workspace all-targets compilation and warning-mode focused Clippy pass;484 inherited diagnostics, zero primary warnings on added session lines since e380ab815. Manual changed-Rust/TS readability audit found no added suppression, deep production nesting, new public API/carrier/dependency or silent send-error path. [Command/revision ledger](../agent-session-repin-proof.md).

## Re-pin compaction and session-runtime regressions (258073c32, 2026-11-24)

- **VERIFIED:** Auto compaction installs its abort controller before emitting `compaction_start`. `compaction_start_listener_can_cancel_auto_compaction_before_provider_request` sees `is_compacting=true`, aborts in the listener, and proves zero provider calls, no compaction entry, and an aborted `compaction_end` without an error. The focused test passes 1/1 (`/tmp/pi-rust-repin2/session-rt4/compaction-start-cancel-green.log`).
- **VERIFIED:** An abort during auto-compaction generation leaves `compaction_end.error_message` absent and does not consume the rate-limit failure cap. `aborted_auto_compaction_does_not_count_toward_rate_limit_cap` passes (`/tmp/pi-rust-repin2/session-rt4/compaction-abort-error-green.log`). Manual extension cancellation is covered by `manual_compaction_preflight_cancel_reports_cancelled` in `agent_session_compaction_extensions.rs`.
- **VERIFIED:** After a large tool result crosses `backgroundStartTokens` but remains below the foreground threshold, background generation starts after provider call 2 and before call 3. The regression passes 1/1 (`agent_session.rs::large_tool_result_starts_background_compaction_before_next_provider_request`; `/tmp/pi-rust-repin2/session-rt4/background-tool-result-green.log`).
- **VERIFIED:** While a thinking block is open, queued steering does not abort the provider request; the next request and stored transcript contain the completed signed thinking block, the frozen interruption note, and the queued user message. `persists_completed_thinking_before_streaming_queued_steering` passes 1/1 (`/tmp/pi-rust-repin2/session-rt4/session-thinking-steer.log`).
- **VERIFIED:** A zero-output assistant response classified as context overflow does not clear the overflow-recovery attempt guard, so it cannot trigger a repeat recovery compaction. `zero_output_length_response_does_not_repeat_overflow_compaction` passes 1/1 (`/tmp/pi-rust-repin2/session-rt4/zero-output-overflow-bound-green.log`).
- **VERIFIED:** An edited compaction summary remains the only branch/active-context summary after a pending background generation returns stale Paris text. `editing_summary_during_background_generation_prevents_stale_installation` passes 1/1 (`/tmp/pi-rust-repin2/session-rt4/summary-edit-green.log`).
- Related branch-summary, file-operation, context-usage and idle-navigation details are recorded in [compaction](coding-agent-compaction.md) and [background compaction](agent-session-background-compaction.md). At this 2026-11-24 checkpoint, the whole `agent-session.ts` re-pin row remained open; its e731 closure is recorded below.

## before_agent_start runs for new runs (e731bb033)

**VERIFIED (pinned source diff):** `d33fcaad6` passes fresh `before_agent_start` additions to manual-compaction resume, `continue()`, and idle steering. Idle steering uses `processQueuedMessagesFirst=true`, so hook messages join the steered request.

**VERIFIED (pinned source diff):** `ccf52420a` applies fresh hook additions only when post-agent work is queued. Retries and compaction resends continue the current run without a new hook cycle.

**VERIFIED (Rust source):** `AgentSession::apply_before_agent_start` now supplies the ordinary prompt hook path and the continuation paths. Custom-message turns append returned messages to the custom prompt batch; explicit/manual continuations pass them through `ContinueOptions.start_messages`; idle steering processes queued input first; post-agent continuation applies the hook only to queued work. Thinking-timeout recovery continues with an empty start-message batch.

**VERIFIED:** the pinned `before-agent-start-run-starts.test.ts` passes 4/4 (`/tmp/pi-rust-repin3/core-modes/agent-session-before-agent-start-source.log`). Rust `before_agent_start` tests pass 4/4 before and after the master merge (`/tmp/pi-rust-repin3/core-modes/agent-session-before-agent-start-green.log`, `/tmp/pi-rust-repin3/core-modes/merge-agent-session-before-agent-start-green.log`); manual-compaction resume passes 1/1 (`/tmp/pi-rust-repin3/core-modes/merge-agent-session-manual-compaction.log`). The fixture uses the session factory's custom-message converter, and each fake `end_turn` response includes visible text as required by the merged end-turn guard. A one-at-a-time idle-steering request contains both the steer and hook message; custom-message turns, `continue()`, and `agent_end` follow-ups receive fresh additions. See the [run-start hook spec](../../specs/agent-session-start-hooks.md). The row remained open at this hook-slice checkpoint; its remaining e731 deltas are covered in the closure below.

## Reload tool activation uses the shared core-tools helper (e731bb033)

VERIFIED (source commit `6d7ee9247`): the pinned reload caller uses `getReloadActiveToolNames` after resource reload. Native `AgentSession::reload` now calls `crate::core::tools::get_reload_active_tool_names` with the previous registry names, current active names, and initial tool profile; the duplicate AgentSession implementation is removed. `session_updates_code_index_tools_when_executable_availability_changes` passes 1/1 after this wiring and checks new code-index tool activation, disabled-tool preservation, and removal (`/tmp/pi-rust-repin3/core-modes/session_reload_integration-reload-helper.log`). The pure helper's frozen differential passes 1/1 (`/tmp/pi-rust-repin3/core-modes/tools_index_reload_helper-reload-helper.log`); the pinned `code-index-tools.test.ts` passes 8/8 (`/tmp/pi-rust-repin3/core-modes/source-code-index-tools.log`).

## Whole-module re-pin closure (2026-11-26; e731bb033)

The complete `258073c32` → `e731bb033` diff for `agent-session.ts` and its changed tests is audited. Each user-visible delta maps to pinned source tests and native behavior tests in this trace. The changed source suites pass 168/168 across seven files, plus `before-agent-start-run-starts.test.ts` 4/4, the tree/manual-compaction group 4/4, and `code-index-tools.test.ts` 8/8. Native regressions cover run-start hook messages, deadline reset per model request, removed-model cycling, before-tree abort, queued follow-up preservation during manual compaction, idle wait across retry/continuation, and reload tool availability. The only new native discrepancy found in the final model-scope audit was cycling a model removed from the current registry; the registry-membership check fixes it and the pinned SDK test passes. The re-pin adds no persistence or provider-wire format changes; existing reciprocal session and RPC proofs remain applicable.

Targeted Clippy passes for `pi-coding-agent-core` and `pi-coding-agent` with all targets and features and warnings denied (`/tmp/pi-rust-repin3/core-modes/clippy-agent-session-final.log`). `cargo fmt --all -- --check` passes; `scripts/source-inventory.py` reports 866 rows / 205,667 lines with zero mismatches. The whole AgentSession coverage row is now closed.

Bug hunt 2026-11-28 (pin 293fea626): `cycle_scoped_model` now matches frozen `_cycleScopedModel` (agent-session.ts:3402-3423, from 07507161d). When the active model is outside the scope, forward cycling selects the first scoped entry and backward cycling selects the last. A single-entry scope returns undefined only when that entry is already active. Before this fix, Rust returned `None` for any single-entry scope and stepped forward from index 0. Proof: `cycle_model_from_outside_the_scope_selects_its_first_or_last_entry`.

Bug hunt 2026-11-28: the SDK retry notifier and the multi-agent bash lifecycle callback hold the session weakly, so a disposed session is released (Rust-only Arc cycles; frozen GC reclaims them). Proof: `disposed_sdk_session_is_released_after_its_last_handle_drops`.

Bug hunt 2026-11-28 (frozen agent-session.ts): auto-retry skips errors whose retryAfterMs exceeds retry.provider.maxRetryDelayMs (_retryDelayExceedsCap); threshold compaction uses the content estimate when no response carries usage and re-estimates when usage predates the latest compaction; overflow compaction reports willRetry=true on the pre-prompt path. Proof: `auto_retry_skips_errors_whose_retry_after_exceeds_the_provider_delay_cap`, `threshold_compaction_uses_the_content_estimate_when_no_response_has_usage_like_frozen`, `pre_prompt_overflow_compaction_reports_will_retry_like_frozen`.

Bug hunt 2026-11-28 (frozen agent-session.ts): steer/followUp run input handlers via _prepareQueuedInput with source defaulting to "interactive" (RPC passes "rpc"); executeBash tracks one abort controller per call (#7103), so abortBash cancels all and isBashRunning lasts until the last finishes. Proof: `queued_follow_ups_run_input_handlers_and_record_their_source_like_frozen`, `abort_bash_still_cancels_a_long_command_after_an_overlapping_one_finishes`, `overlapping_bash_abort_cancels_every_command_and_tracking_lasts_until_the_last_finishes` (stale pre-#7103 contract updated).

Bug hunt 2026-11-29 (frozen agent-session.ts): getAssistantMessageText includes signed public narration (b38b69491); sendCustomMessage with triggerTurn=false while streaming queues in _pendingCustomMessages, flushed at turn_end and by _flushPendingRunMessages (e28cd40ff/46d376309); shared-channel delivery advances the cursor on acceptance via onAccepted (a0342f6dd). The callback's advance error resurfaces from the post-send advance. Proof: `assistant_message_text_includes_signed_narration_like_frozen`, `context_only_custom_message_while_streaming_is_appended_after_the_turn_without_a_model_call`, `idle_shared_channel_delivery_advances_the_cursor_once_its_turn_is_accepted`.

Delta audit 2026-11-29: failed steered child turns record the provider error (4722435d6); a cancelling child leaves queued mailbox messages (008035212); reload emits session_start after any bindExtensions (a43fa4535); child approval reviews carry the mailbox agent id (6b849e076); delivered image-only messages leave the queue (d405db111); tree navigation honors cancel during a result-less session_before_tree hook (5fcf9d48e). Proof: `failed_steering_turn_records_the_provider_error_on_the_agent`, `cancelling_child_leaves_queued_mailbox_messages_without_starting_a_turn`, `reload_after_empty_bindings_emits_session_start`, `child_llm_approval_request_names_the_child_agent_as_sender`, `delivered_image_only_queued_messages_leave_the_queue`, `navigate_tree_reports_abort_during_a_side_effect_only_before_tree_hook`.

Bug hunt 2026-11-30: required request auth maps any registry error starting with `No API key found` to `formatNoApiKeyFoundMessage(provider)` (frozen agent-session.ts:864-866); Rust matched an obsolete exact message and dropped the login guidance for bearer-auth providers without a key. Proof: `required_request_auth_adds_login_guidance_for_a_bearer_provider_without_a_key`.

Bug hunt 2026-11-30: `validateModelAuthentication` throws `formatNoModelSelectedMessage()` when the session has no model (Rust `unknown` placeholder) before checking auth; Rust reported a missing API key for the selected model and omitted the `/model` hint. Proof: sdk `create_agent_session` no-model case.
Manual `compact()` without a model also fails with `formatNoModelSelectedMessage()` (frozen agent-session.ts:3556-3558). Proof: same sdk no-model case.
- Bug-hunt fix (w39): the branch-summary controller is cleared before `session_tree` handlers run, so a handler can navigate again. Test `session_tree_handler_can_start_another_navigation`.
- Bug-hunt fix (w41): `getSessionStats` omits `sessionFile` for in-memory sessions (frozen `undefined`), so RPC `get_session_stats` has no `null`. Test `session_stats_count_messages_tools_and_usage`.
- Bug-hunt fix (w52 finding 1, `0da55c1d3`): `_expandSkillCommand` (`agent-session.ts:2543-2544`) splits the skill name at ECMAScript whitespace and trims the remaining arguments, preserving interior newlines. Test `skill_commands_expand_across_ecmascript_whitespace`.
- Bug-hunt fix (w52 finding 2, `0da55c1d3`): `_expandSkillCommand` (`agent-session.ts:2550-2561`) emits the Node `readFileSync` error message (including ENOENT, open, and the filename for a deleted skill) and preserves the original command. Test `missing_skill_file_emits_frozen_read_error_and_keeps_original_command`.

## Session defaults and shared-channel wakeups (w105, `0da55c1d3`)

| Frozen behavior | Rust discrepancy and correction | Behavioral proof |
|---|---|---|
| `agent-session.ts:3110–3141,4333–4334`: an omitted `triggerTurn` permits steering or follow-up while streaming. Only explicit `false` defers the custom message to the turn boundary. | The extension adapter used to replace absence with `false`. It now forwards `Option<bool>` to `deliver_custom_message`. Idle delivery starts a turn only for `Some(true)`; `nextTurn` still takes precedence. | `extension_custom_send_without_trigger_turn_steers_the_active_request`; `context_only_custom_message_while_streaming_is_appended_after_the_turn_without_a_model_call` covers explicit `false`. |
| `agent-session.ts:2867–2890`: an overlapping drain sets `_sharedChannelDrainRequested`; the active drain rechecks with its original delivery options. | The Rust early return used to drop the request. The active drain consumes the recheck flag before releasing ownership. Channel storage and cursor format are unchanged. | `overlapping_shared_channel_drain_rechecks_after_the_active_delivery` holds the first channel turn open, posts a second message, requests a drain, and checks the second post is delivered before the active drain returns. |
| `agent-session.ts:2566–2622`: `steer` and `followUp` pass optional images to the input hook. | `prepare_queued_input` used to pass `Some(images)` unconditionally. The queue APIs now forward `Option<&[ImageContent]>` until after the hook. | [RPC](rpc-mode.md#queued-input-image-presence-w105) and [compaction queue](compaction-queue-delivery.md) caller proofs. |

## Approved `b06cd0ccc` — answer-time model metadata

`_trackCompletedAssistantMessage` records `this.model.provider` and `.id` after last-assistant control text and before duplicate/overflow/retry tracking. Native `track_completed_assistant_message` calls `persist_current_session_model`, using the existing `has_model` placeholder check and `SessionManager::set_session_model`. The existing uncaught authority handles a failed persistence write. No stop-reason or text-presence filter is introduced; tool-only and error answers record the model. Child sessions have separate manager/transcript metadata and still publish their child snapshots through the existing child-model path. Explicit model/effort selection is unchanged.

VERIFIED: the two real `server_remote::summary_model_delta_*spoke*` tests read SQLite after the first answer with no explicit selection, and each reader opens the other's actual store. `agent_session::summary_model_delta_restriction_baseline_is_taken_after_first_answer` records the tool-only and refusal-first baselines at the next model request/advisory boundary, checks persistence after recovery, and asserts the prior tool ran only once. The pre-port model was absent. [Delta and proof](../deltas/session-summary-model.json).

Discrepancy fixed 2026-12-05: `start_runtime_mailbox_signal_wake` swallowed the first listener registration error; frozen `_startRuntimeMailboxSignalWake` (agent-session.ts:3005-3011) lets it throw (`SessionOpenElsewhereError`), and only the heartbeat (3039-3047) reports and ignores. Construction and `bind_extensions` now propagate it. Proof: `startup_session_name::concurrent_session_opens_leave_exactly_one_writer`.
