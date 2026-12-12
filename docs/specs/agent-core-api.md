# Agent core API

Reference: `e731bb033` (re-pinned from `258073c32`), `packages/agent-core/src/{agent-loop,agent,types,proxy,node,index}.ts`.

- Restored tool batches exclude completed calls and never replay an assistant stopped with `error` or `aborted`; expose `restoredPendingToolMessage` as `restored_pending_tool_message`. `Agent::restored_pending_tool_calls` returns just the unanswered calls in the same order. Selecting calls for child recovery must not copy earlier messages or unrelated text in the final assistant message.
- `Agent::last_user_timestamp` returns the timestamp of the last user message in transcript order, or `None` if there is no user message. Blocked-turn mailbox wakes use this lookup without copying message payloads.
- `Agent::read_messages` passes a borrowed slice of the current messages to a synchronous callback without copying them. The agent holds its state lock for the entire callback. The callback must not reenter the same agent.
- `Agent::read_messages_after<T>(&self, identity: &AgentMessageIdentity, read: impl FnOnce(&[AgentMessage]) -> T) -> Option<T>` passes the borrowed slice after the first matching identity in transcript order to `read` and returns `Some` with the callback result. The slice is empty if the match is the last message. If no identity matches, it returns `None` without calling `read`. The agent holds its state lock during the lookup and the entire callback. The callback must not reenter the same agent.
- A run failure preserves the current assistant partial, including content/usage/identity; emit `message_start` only when no assistant partial exists.
- Reset clears transcript, queues and runtime state even during an active run; it does not abort or release that run.
- [x] (2026-12-12) Pending parallel tool calls must not each retain a copy of the conversation. Each after-hook still receives an independent snapshot. Linux `agent_loop::parallel_memory::pending_parallel_tools_bound_resident_history` checks RSS growth below 32 MiB while 16 calls wait with a 2,097,152-unit user message, before any after-hook starts.
- Rejected low-level parallel sinks do not cancel already-started sibling tool promises. Any rejected update sink rejects the batch immediately, even while another sink stays pending.
- [x] 2026-12-11 (QA incident: a finished `systemd-run` deploy ran 5 times after pi-server restarts while a sibling `wait_agent` blocked): a parallel batch emits and saves each tool-result message (`message_end`) when its call finishes, not after the whole batch. Results reach the transcript, the `message_end` events and the turn's `tool_results` in completion order; immediate results (not found, invalid, blocked, aborted) come first. `transform_messages` groups results after each assistant message in tool-call order (`transform_messages::buffers_tool_results_in_call_order_before_synthesizing_missing_results`). The [native Claude bridge](claude-bridge-native.md) keeps completion order. A restart during the batch runs again only the calls without a saved result. Sequential batches are unchanged. Tests: `agent_loop::part_2::emits_tool_execution_end_and_results_in_completion_order`, `agent_loop::part_4::aborted_tool_batches_emit_results_for_every_call`, `server_daemon::owned_restore::daemon_restart_does_not_rerun_a_finished_call_from_an_unfinished_parallel_batch`.
- Steering messages clear the pending end-turn reminder before the next model request.
- Low-level steering/follow-up queue callbacks may reject. Propagate the original error at the queue poll, without fabricating assistant or agent-end events; harness queue drains restore removed messages when their queue-update hook rejects.
- During its first poll a tool may call `require_tool_abort_confirmation()` to keep its terminal result authoritative, even if an abort has already arrived. Only that call waits; siblings keep their own abort behavior. [Adopted Bash jobs](agent-session-detached-tools.md) use this rule. Test: `agent_loop::part_4::an_abort_before_the_first_tool_poll_waits_for_required_confirmation`.
- Aborting a run does not cancel a tool future that ignores the signal. It continues on Tokio until completion or runtime shutdown; late results and updates are ignored. Task panics are consumed and logged by an observer after abort.
- Proxy request options use the frozen whitelist; omit old-only sampling parameters.
- Proxy cancellation interrupts a pending body read; empty error text or a failing non-2xx body read keeps the status-based error message.
- Empty assistant error text does not populate state.errorMessage. Null after-hook details retain executed details under the source's nullish-coalescing rule; the Option<Value> representation is unchanged.
- After-tool overrides rebuild the result payload without retaining the original `isError` hint; the finalized error flag remains separate.
- Stop hooks receive turn context only, not an additional abort signal.
- Proxy `toolcall_end` carries only `contentIndex`; finalize the tool call reconstructed from start/delta events, ignoring extra end-event fields.

- Agent constructor exposes onPayload/onResponse/onRetry rather than an unrestricted stream-options bag. Mutable provider functions, callbacks, budgets and retry cap use Rust setters; each run snapshots provider configuration. Existing prepareNextTurn wrappers read the current hook after turn listeners, preserving context-hook precedence.
- Agent listeners use live set iteration and deduplicate identical listeners. Await each listener; log rejection and continue without failing the run. Low-level event sinks still propagate rejection.
- The default stream uses `pi-ai/compat.streamSimple`; no process-global stream registration API exists.
- Stream acquisition may reject before a stream exists. Preserve the original error and event boundary; never substitute a fabricated provider-error assistant. Coding summarization propagates acquisition and result rejection, without old-only summary retries or generated request session IDs.
- Stop hooks observe context replaced by `prepareNextTurn`, including restored tool batches.
- Argument preparation affects validated execution arguments, not the raw tool call passed to hooks.
- Execution metadata preparation uses the last tool definition for duplicate names; execution lookup retains first-match behavior.
- Before-tool results expose only block/reason. Blocking never terminates a batch; an empty reason uses the default blocked message.
- Agent tool update callbacks can fail synchronously. Definitions may catch that failure or propagate it; a failed partial-output spill must not override a later recovered final result. Event/timer throws route through the existing process-level uncaught handler, not an execute rejection.
- Agent tool results expose content/details/isError/terminate only. No usage or added-tool-name metadata injection; coding-agent wrappers return the tool's value without active-tool diffing.

## Re-pin 258073c32 contract delta

- [x] When steering arrives during a thinking or text block on a tool-free assistant message, let that block end, abort only the provider request, retain the completed block, append `(Interrupted by a steering message.)`, and process the queued steering message. Steering before a block or during a tool-call response aborts at once. Tests: `agent::steering_waits_for_a_thinking_block_and_replays_its_completed_content`, `agent::steering_waits_for_a_text_block_and_replays_its_completed_content`, `agent::steering_aborts_before_a_block_and_during_a_tool_call`.
- [x] If the steering is removed from the queue before the block ends (`clear_queue`, dequeue to the editor), the block ends without an interruption and the response finishes normally. Test: `agent::cleared_steering_does_not_interrupt_the_open_block`.
- [x] If an active tool batch is aborted, emit a result and execution start/end events for every tool call. Do not execute calls that have not started. Test: `agent_loop::aborted_tool_batches_emit_results_for_every_call`.
- [x] Preserve explicit `null` from `afterToolCall` as tool-result details. Test: `agent_loop::after_tool_call_can_replace_details_with_null`.
- [x] Cap tool text at 11,264 UTF-8 bytes or 2,010 lines, and cap serialized details independently at 1 MiB. Tests: the `agent_loop::caps_tool_result_text_*`, `caps_tool_result_details_with_a_capped_preview`, and `js_details_at_storage_boundary_are_not_truncated` tests.
- [x] `clear_steering_queue` and `clear_follow_up_queue` return their respective removed messages; `clear_all_queues` returns steering messages before follow-ups. With `process_queued_messages_first`, continuation can start from an empty transcript when queued messages exist. Tests: `agent_continue_queue::clear_all_queues_returns_steering_then_follow_up_messages`, `agent_continue_queue::continues_an_empty_transcript_from_queued_steering`, and `relocation_preserves_queued_steering_and_follow_up_messages` (1/1, 2026-11-26).
- [x] After a restored tool batch closes its turn, emit a new `turn_start`.
  Test: `agent_loop::restarts_unfinished_tool_call_before_requesting_the_model`.
- [x] If failure occurs between turns, pair the failure's `turn_end` with a `turn_start`.
  Test: `agent::abort_after_a_tool_batch_starts_a_paired_failure_turn`.
- [x] Export `prefixIgnorePattern` through the package index. Rebase nested ignore rules without changing anchoring, negation, escaped markers, or literal prefix glob characters. Test: `skill_loading::rebases_nested_ignore_patterns_without_changing_their_meaning`, with root import in `public_entrypoints`.
- [x] Export `sliceHead` through the package index. Return the requested UTF-16 prefix without splitting a valid surrogate pair. Tests: `truncate::root_slice_head_keeps_surrogate_pairs_whole`, `truncate::truncate_line_does_not_split_a_surrogate_pair`.

- [x] Proxy SSE streams process the final unterminated event line, ignore `[DONE]`, and reject
  malformed or wrongly shaped payloads with the specified errors. Successful bodyless 204/205
  responses report `Proxy response body is missing`; clean EOF without a `done` or `error` event
  fails. Tests: `proxy::proxy_processes_unterminated_event_and_ignores_done_marker`,
  `proxy::proxy_rejects_malformed_and_wrongly_shaped_sse_payloads`,
  `proxy::proxy_reports_missing_body_for_204_and_205`,
  `proxy::proxy_rejects_clean_eof_without_terminal_event`.

## Re-pin e731bb033 contract delta

- [x] A restored partly saved tool batch continues to the model after a remaining call terminates. Test: `agent_loop::continues_after_terminating_restored_call_when_batch_has_saved_results`.
- [x] Steering interruption replays only content through the ended block's `contentIndex`, then appends the interruption note. Tests: `steering_interruption::truncates_a_later_tool_call_after_the_ended_thinking_block`, `steering_interruption::truncates_unfinished_text_after_the_ended_thinking_block`.
- [x] An aborted run does not consume steering input before the first model request or after turn hooks. Tests: `agent_loop::pre_aborted_run_does_not_poll_steering_messages`, `agent_loop::abort_during_turn_hooks_does_not_poll_queued_steering`.
- [x] Continuation reminder text allows continued work when the request is not complete. Test: `agent_loop::continues_after_assistant_text_until_terminating_tool_result`.
- [x] `continue_run` accepts `start_messages`; after restored tool execution, deliver them as one steering batch and remove them if the restored tool terminates first. Tests: `agent_continue_queue::runs_restored_tools_before_queued_steering`, `agent_continue_queue::delivers_start_messages_together_after_restored_tools`, `agent_continue_queue::removes_start_message_batch_when_restored_tool_terminates`.
- [x] `clear_steering_queue` and `clear_follow_up_queue` return the removed messages in queue order. Test: `agent_continue_queue::clear_individual_queues_returns_removed_messages`.
- [x] Steering after an assistant response end queues input without aborting the completed request; on abort, emit the failure message end before the deferred model request end. Tests: `agent::steering_after_response_end_does_not_abort_the_completed_request`, `agent::preserves_streamed_partial_on_abort_without_duplicate_start`.

Scope excludes shared content/details losslessness. Other old-only harness/session/telemetry/tools/search exports await their owning slices. Proof status and remaining differences: [slice-1 traceability](../porting/traceability/agent-core-api-repin.md).
