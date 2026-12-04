# Traceability: `packages/agent-core/src/agent.ts`

Reference: immutable `e731bb033` (re-pinned from `258073c32`). Rust: `crates/pi-agent-core/src/agent/agent.rs`.
Evidence and exclusions: [slice-1 proof ledger](agent-core-api-repin.md). Complete with approved owned-value/event-snapshot and typed-input exclusions. Live-state mutation by frozen built-ins is explicitly mapped to native setters below.

| Frozen surface/function | Rust | Proof |
|---|---|---|
| QueueMode, AgentOptions, Agent | re-exported QueueMode, AgentOptions, Agent | construction/state/options tests |
| defaultConvertToLlm, DEFAULT_MODEL, EMPTY_USAGE, createMutableAgentState | default_convert_to_llm, default_model, owned initial state, failure message builder | default/custom state and unsupported-default-provider tests |
| PendingMessageQueue enqueue/hasItems/drain/clear | batched `PendingMessageQueue` | all/one-at-a-time queue tests, restored-tool batch delivery, terminal cleanup and queue-clear return tests |
| constructor provider callbacks and mutable public configuration | explicit on_payload/on_response/on_retry; Rust setters for provider functions, hooks, budgets, retry cap, transport/session/tool mode | frozen callback/config test; existing forwarding tests |
| state, steeringMode, followUpMode | owned snapshots/accessors, queue setters; `model_and_thinking_level()` snapshots only the model and effort under one state lock for the [footer](interactive-footer.md); Agent-owned reference metadata for frozen built-ins | state/queue tests; reference proof below |
| subscribe | subscribe/unsubscribe, Arc callback identity dedup, live monotonically ordered subscription iteration | live Set and duplicate listener regression |
| steer/followUp/clear queues/hasQueuedMessages/signal/abort/waitForIdle | corresponding methods | steering interruption, continuation queue and awaited listener lifecycle tests |
| reset | reset, returns unit even during active run, keeps run reservation | active reset regression and pending-response test |
| prompt/normalizePromptInput | prompt/prompt_with_images/normalize_prompt_input, PromptInput | text/message/batch/image fixtures |
| continue | continue_run, ContinueOptions | steering first, skip initial drain, follow-up first when requested, restored pending tools and start-message batches |
| runPromptMessages/runContinuation/createContextSnapshot/createLoopConfig | corresponding Rust functions | agent and 35-scenario differential |
| runWithLifecycle | begin_run/finish_run_with/finish_run | concurrency rejection, idle settlement, failures |
| handleRunFailure | build_failure_message and failure event sequence | preserve thinking/text/tool call/usage/identity on steer/abort/stream failure; one assistant start; Q18 `lossless_provider_errors::agent_failure_keeps_state_listener_and_persisted_message_native` proves exact UTF16 error text through state, listener and serialized final message |
| processEvents | process_events, dispatch_event | state reduction, truthy error text, awaited listeners; response-end steering guard and deferred aborted request-end ordering; log rejection and continue |
| prepareNextTurn wrappers | build_prepare_next_turn_hook | context-hook precedence and dynamic replacement after turn listeners |

## Registered acquisition rejection (2026-10-24 prerequisite)

Frozen agent-loop.ts:488–494 does not stringify acquisition throws. Default Agent.runWithLifecycle catches at agent.ts:515–520; handleRunFailure:524–548 uses Error.message/String(error), and finally calls finishRun even if that conversion rejects. New actual-source `model_registry_agent_stream_throw` compares complete event/message/state values with independently clock-bounded timestamp masking. RED q15e-default-agent-stream-throw-red-3: raw lone-unit text and String-conversion rejection differ from native's empty-message projection; TypeError control passes. Native emit_run_failure now performs the source catch conversion from the retained CallbackError; finish_run_with always clears the run after the conversion/event Result settles, including conversion rejection. No StreamFn injection is used. All3source/native cases GREENbcf84da0, renewed after fixture extraction at561c6693; existing31Agent regressions also GREEN.

The removed process-global get/setDefaultStreamFn API has no frozen counterpart. Default streaming calls pi-ai/compat directly. Rust support types (PromptInput, ContinueOptions, AgentInitialState, listener/hook aliases) express TS overloads/inline structural types; they do not add old runtime behavior.

## Message-end replacements (`0da55c1d3`)

`agent.ts::dispatchEvent` stores the message before awaiting listeners. A session handler's explicit replacement updates the stored message by its existing identity, not the last array index. Later listeners and the loop receive the replacement even if an earlier listener removed the stored message. `emit_run_failure` also reuses its finalized message for the two ending events. The [cost override regression](agent-session.md#live-extension-event-payloads-0da55c1d3-w82) checks listener order and live state. No event or persistence schema changes.

## Frozen reference identity

Contract: [spec](../../specs/agent-reference-identity.md). Frozen `agent.ts:82–103` copies top-level arrays without cloning their objects; processEvents581–583 stores event.message itself before awaited listener dispatch. Coding-agent `agent-session.ts:2810–2824` compares model/message references, not values.

| Requirement | Native authority | Proof |
|---|---|---|
| Same-value model/message replacement rejects an old snapshot | AgentStorage model generation + opaque Arc token per message under the same mutex | `pi-agent-core/tests/agent_identity.rs::reference_identity_matches_frozen_same_value_replacement_and_preserved_prefixes`, actual pinned Agent |
| Append/prefix copy/truncate retain surviving references; reset does not resurrect them | append_message/truncate_messages, fresh replacement tokens | Same differential, including supervisor-status exclusion and unrelated system/tools changes |
| Earlier listener appends while the event still names its original message | Event-scoped token from the authoritative append | `earlier_listener_append_does_not_change_dispatched_message_token`, actual frozen awaited listener ordering |
| Getter has no stale/foreign/task-external value | Tokio task-local scope around the entire listener invocation and awaited future | Same native test: synchronous callback access succeeds; before/after, another Agent and spawned task fail explicitly |
| Built-in custom/bash appends preserve prefix identity | Source pushes use append_message, conditional retry/interruption/compaction tail removal uses remove_last_assistant_if | `pi-coding-agent/tests/agent_identity_paths.rs`; concrete custom append, real bash append, truncation and same-value replacement |
| Conditional removal checks only the current tail, never searches behind newer messages, and retains every surviving identity | `remove_last_assistant_if` checks assistant role and stop reason under the state mutex and truncates one message with its identity | New native test `pi-agent-core/tests/agent_identity.rs::conditional_assistant_removal_only_changes_a_matching_tail` asserts predicate mismatch, newer user tail blocking removal, matching assistant removal, and surviving tokens and message content. |

This is literal reference identity required by a frozen built-in, not an approved semantic deviation. Public state/event JSON is unchanged. Advisory/validation execution is still pending its cancellation/lifecycle slice.

## Built-in live-state consumer audit

Rebuilt/restored transcripts from coding-agent SDK/runtime and session materialization use `set_messages` with fresh object tokens. Frozen agent-session.ts direct custom/bash pushes3942,5860,5915 map to `append_message`; conditional tail slices2037,4852,5121,5683,5729 map to `remove_last_assistant_if`, which delegates to `truncate_messages` only on a matching assistant tail, preserving surviving identities rather than rebuilding equal-valued messages. Frozen tools assignments (2476,2858,2869), systemPrompt assignments (2480,3178,3182,5222), model assignments (4150,5276,5687) and thinkingLevel assignment4239 map to explicit native setters and active-tool override methods. SDK restore, agent-session compaction/branch/generation and real dynamic-tool update tests prove these native mutation paths;31 Agent tests prove setter effects on subsequent requests.

External mutation of a returned owned snapshot is not an implicit write API; approved owned-value rule applies. Signal-only fields now carry AbortSignal; active run owns AbortController. Latest focused carrier batch in `/tmp/pi-rust-repin-delta-agent-core/core-abort-behavior.log` keeps Agent31/loop43/harness7/proxy13 plus iterator/frozen matrices GREEN.

## Re-pin 258073c32 delta

- Steering during a thinking/text block waits for that block to end when the streamed assistant has no tool call. The request uses a local abort signal, keeps the completed block in context, and appends `STEERING_INTERRUPTION_NOTE`. Steering before a block or during a tool-call response aborts at once. Proof: `agent::steering_waits_for_a_thinking_block_and_replays_its_completed_content`, `agent::steering_waits_for_a_text_block_and_replays_its_completed_content`, and `agent::steering_aborts_before_a_block_and_during_a_tool_call`.
- `clear_all_queues` returns cleared steering messages, then follow-up messages. Proof: `agent_continue_queue::clear_all_queues_returns_steering_then_follow_up_messages`.
- `continue_run(process_queued_messages_first = true)` can begin an empty transcript from queued steering. Without queued messages, an empty transcript still fails. Proof: `agent_continue_queue::continues_an_empty_transcript_from_queued_steering` and the existing empty-continuation tests.
- An abort after a tool batch closed its turn starts a second turn for the failure message, so each turn has paired start/end events. Proof: `agent::abort_after_a_tool_batch_starts_a_paired_failure_turn`.

The 258073c32 focused `agent::` suite passed 39 tests. See [Agent core API contract additions](../../specs/agent-core-api.md#re-pin-258073c32-contract-delta).

## Re-pin e731bb033 delta

- Restored pending-tool presence is checked with `has_restored_pending_tool_calls` against the stored messages, using the same selection predicate as `restored_pending_tool_message` without constructing a filtered assistant for the presence check. Restored pending tools run before queued steering. `start_messages` enter as one queue batch and are removed if a restored terminal tool returns before the queue poll. Tests: `agent_continue_queue::runs_restored_tools_before_queued_steering`, `agent_continue_queue::delivers_start_messages_together_after_restored_tools`, `agent_continue_queue::removes_start_message_batch_when_restored_tool_terminates`.
- Queue clearing returns each removed message list in source order. `agent_continue_queue::clear_individual_queues_returns_removed_messages` covers individual clears; `relocation_preserves_queued_steering_and_follow_up_messages` proves cwd relocation restores them to their original queues.
- Steering from an assistant `MessageEnd` does not abort the completed response. When abort precedes response completion, defer `ModelRequestEnd` until the failure assistant `MessageEnd`. Tests: `agent::steering_after_response_end_does_not_abort_the_completed_request`, `agent::preserves_streamed_partial_on_abort_without_duplicate_start`.

The pinned Agent module passes 40 tests; the queue module passes 7. The `relocation_preserves_queued_steering_and_follow_up_messages` test passes 1/1; see [runtime relocation proof](agent-session-runtime.md#re-pin-e731bb033-queued-input-across-cwd-relocation-2026-11-26).
- Bug-hunt fix (w35): listener failures print `Agent event listener error (<type>): Error: <message>` like frozen `console.error(label, error)` (stack omitted); non-`Error` names are a recorded gap. Test `listener_errors_are_reported_on_stderr_like_console_error`. Shared TS defect reported: a rejected `continue({startMessages})` on an empty transcript leaves the start batch queued.
