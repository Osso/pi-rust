# Traceability: `packages/agent-core/src/agent-loop.ts`

Reference: immutable `e731bb033` (re-pinned from `258073c32`). Rust: `crates/pi-agent-core/src/agent/agent_loop.rs`.
Current evidence and exclusions: [slice-1 proof ledger](agent-core-api-repin.md). Approved owned-value/event-snapshot and typed-input exclusions remain. Current e731 proof: 51 focused loop tests, 3 pinned-source differentials, and 3 steering-interruption helper tests.

## Pending parallel tool memory (planned)

Avoid cloning the message history for each parallel tool while it waits. The after-tool hook still receives an owned context on each invocation.

The planned test `agent_loop::parallel_memory::pending_parallel_tools_bound_resident_history` checks for less than 32 MiB of RSS growth while all 16 parallel tools are waiting, with a user message of 2,097,152 ASCII code units. This threshold applies only to the waiting phase of this test. It is not a peak RSS bound or a general memory limit.

## Tool progress dispatch (`0da55c1d3`, finding w115.2)

`agent-loop.ts:811–838` starts each update dispatch in producer order and awaits all dispatches before the tool end event. Rust had started dispatches in independently scheduled tasks. `burst_tool_updates_enter_sink_in_producer_order_before_end` fails on the original Rust code and proves that later updates enter in order while the first is pending, and that the end event follows its settlement. `rejected_update_does_not_wait_for_pending_sink` still covers rejection without waiting for a pending dispatch.

## Message-end replacements (`0da55c1d3`)

`agent-loop.ts:537–548` returns the finalized assistant after awaiting `message_end`. The loop now uses the delivered message for its context, turn/tool decisions, `turn_end`, and `agent_end.messages`. The prompt, queued-message, and tool-result emitters use the same finalization path. The public observing `AgentEventSink` API is unchanged. The [live extension regressions](agent-session.md#live-extension-event-payloads-0da55c1d3-w82) cover the finalized assistant cost.

## Registered stream-acquisition propagation (2026-10-24)

New actual-source `model_registry_agent_stream_throw::low_level_default_loops_preserve_registered_rejection_without_text_conversion` exercises both agentLoop and agentLoopContinue with default dispatch, TypeError+properties, raw lone UTF16, and raw object values. Full events plus iteration/result rejections are compared; only independently bounded timestamps are masked. RED q15e-low-level-stream-rejection-red-2: native `.fail(StreamFailure::new(error.message()))` invents an Error/text projection where source :54/:85 fails with the original rejection. Native Agent.prompt's outer catch is separately GREEN atbcf84da0; it must not be copied into these no-catch exports. Low-level failures now retain the CallbackError authority through the existing StreamFailure wrapper, without message conversion. StreamFailure::new remains the legacy Error(message) constructor; its source exposes the exact carrier to typed Rust wrappers. All6actual-source/native loop/continue cases GREEN946208f0, renewed after fixture extraction at561c6693;43existing loop tests also GREEN.

| Frozen function/export | Rust | Behavioral proof |
|---|---|---|
| AgentEventSink | AgentEventSink | differential listener_*_loop rejection scenarios |
| agentLoop / runAgentLoop | agent_loop / run_agent_loop | agent_loop.rs lifecycle, text/tools/error/length differential scenarios |
| agentLoopContinue / runAgentLoopContinue | agent_loop_continue / run_agent_loop_continue | empty context, restored/partly completed batch, continue queue tests |
| restoredPendingToolMessage (public) and restored pending-tool presence checks | `restored_pending_tool_message` (root and module exports) and `has_restored_pending_tool_calls` share `restored_tool_batch` and `unanswered_calls` with `Agent::restored_pending_tool_calls`: inspect trailing tool results and their preceding assistant; stop at another role or an aborted/error assistant; select only unresolved call IDs. Only message construction clones and filters the selected assistant, preserving content order. | Existing restoration, failed assistant replay and continuation queue tests; presence checks retain the same predicate and restored-batch-before-queue ordering. |
| createAgentStream | create_agent_stream | streamed event/result lifecycle tests; Q18 `lossless_provider_errors::native_stream_failure_reaches_agent_result_without_display_projection` proves native error result; `tool_hook_failures_keep_native_units_in_result_messages` proves before/after hook human messages |
| runLoop | run_loop, start_turn, inject_pending_messages, request_assistant_message, run_turn_tools, finish_turn | steering/follow-up/end_turn/prepare_next_turn/should_stop differential; replaced context regression; `agent_verifier_regressions::steering` covers steering after an end-turn reminder |
| agentAbortError / throwIfAborted / awaitWithAbort / iterateWithAbort | run_aborted / throw_if_aborted / await_with_abort / consume_assistant_stream | acquisition/iteration abort and stream-failure tests; iterator-return gap below |
| prepareAssistantToolExecutions | prepare_assistant_tool_executions | prepare_execution differential, persisted identity tests, last duplicate definition regression |
| streamAssistantResponse | stream_assistant_response, consume_assistant_stream, finish_assistant_message | transform/convert/API-key/request lifecycle, partial/error/abort tests |
| executeToolCalls / Sequential / Parallel | execute_tool_calls / execute_tool_calls_sequential / execute_tool_calls_parallel | modes, ordered preflight/results, completion-order events, termination differentials |
| shouldTerminateToolBatch | should_terminate_tool_batch | terminate_all/terminate_mixed; blocking no longer terminates |
| prepareToolCallArguments / prepareToolCall | prepare_tool_call_arguments / prepare_tool_call / apply_before_tool_call | validation, before mutation/error/block; preserve raw call after preparation; empty blocked reason |
| executePreparedToolCall | execute_prepared_tool_call / run_prepared_tool / tool_update_callback / dispatch_tool_updates / await_update_tasks | ordered progress entry and settlement before end; abort ignoring tool, tool errors; `agent_verifier_regressions::lifetime` covers pending+rejected sinks and post-abort tool side effects |
| finalizeExecutedToolCall | finalize_executed_tool_call / apply_after_tool_call / apply_after_tool_call_result | after override/termination/errors; nullish details and result error-hint regressions |
| capFinalizedToolCallOutcome / capToolResult / Content / Details / stringify / Text / isTooLarge | cap_finalized_tool_call_outcome / cap_tool_result / cap_tool_result_text and helpers | existing byte/line/UTF-16/details capping tests + tool_result_cap differential; shared representation lane excluded |
| emitToolExecutionEnd / Start / createToolResultMessage / emitToolResultMessage | corresponding snake_case functions | exact differential event/message output |

Typed boundaries retain owned native UTF-16 messages and arbitrary argument/detail JSON. JSON-object tool argument shape remains an explicit typed-input exclusion. Native iterator-return callbacks now preserve synchronous/asynchronous close failures and continued producer-future lifetime, proven by nine frozen scenarios (agent-core-api-repin.md). Immutable partial snapshots/owned return values follow approved rules; no dropped-receiver-only cleanup claim remains.

## Re-pin 258073c32 delta

| Changed behavior | Rust mapping | Behavioral proof |
|---|---|---|
| Continue a restored pending tool batch with a new `turn_start` after its prior `turn_end` | `resume_pending_tool_batch` | `differential_agent_loop::agent_loop_scenarios_match_the_pinned_typescript_source`; initial RED showed the missing event |
| Aborted sequential and parallel batches still produce a tool result and start/end event for each call; calls not yet started do not execute | `prepare_tool_call`, `execute_tool_calls_sequential`, `build_parallel_entry` | `agent_loop::aborted_tool_batches_emit_results_for_every_call` |
| Preserve explicit `afterToolCall.details: null` | `apply_after_tool_call_result` | `agent_loop::after_tool_call_can_replace_details_with_null` |
| Settle provider iterator closure before finalizing the assistant message; a rejected `iterator.return()` or abort during close rejects before finalization | `stream_assistant_response` | `agent_iterator_return::iterator_return_matches_frozen_completion_abort_and_failure_ordering` compares full events and rejection against the pinned source |
| Cap text at 11,264 Node-UTF8 bytes / 2,010 lines; cap serialized details separately at 1 MiB and omit the old `maxLines` field | `agent::tool_result_cap` | `agent_loop::caps_tool_result_text_*`, `caps_tool_result_details_with_a_capped_preview`, and `js_details_at_storage_boundary_are_not_truncated` |
| End a steered request after a completed thinking/text block, retain that block, append the fixed interruption note, and preserve immediate abort for tool calls or before a block | `stream_assistant_response`, `consume_assistant_stream` | `agent::steering_waits_for_a_thinking_block_and_replays_its_completed_content`, `agent::steering_waits_for_a_text_block_and_replays_its_completed_content`, `agent::steering_aborts_before_a_block_and_during_a_tool_call` |

## Re-pin e731bb033 delta

| Changed behavior | Rust mapping | Behavioral proof |
|---|---|---|
| A partly saved restored batch continues after a remaining terminating call | `resume_pending_tool_batch` | `agent_loop::continues_after_terminating_restored_call_when_batch_has_saved_results` covers either saved call and asserts the pending execution, one model request, and message order |
| Abort checks before steering polls preserve queued input at run start and after turn hooks | `run_loop` | `agent_loop::pre_aborted_run_does_not_poll_steering_messages`, `agent_loop::abort_during_turn_hooks_does_not_poll_queued_steering` |
| The continuation reminder allows more work when the current request is incomplete | `END_TURN_CONTINUATION_INSTRUCTION` | `agent_loop::continues_after_assistant_text_until_terminating_tool_result` |

The focused `agent_loop::` suite passes 51 tests; all 3 `differential_agent_loop::` tests pass against the pinned source. Detailed module exports for the two extracted helpers: [steering interruption](steering-interruption.md) and [tool result cap](tool-result-cap.md).
- Bug-hunt fix (w35): `shouldInterruptAfterBlock` runs only when a block-end event yields interrupted content, as frozen. Test `interrupt_hook_is_checked_only_at_block_boundaries`.
