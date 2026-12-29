# AgentHarness

Reference: immutable `4f9e6f8a4`, `packages/agent-core/src/harness/{agent-harness,types}.ts`.

- Run real turns through the agent loop and native Models collection. Persist message-end before subscribers; flush deferred mutations after turn-end subscribers, emit save_point, then set idle before agent_end and settled.
- Snapshot session context, resources, active tools, model/thinking level and curated stream options per turn; refresh after each turn. Model-facing tool declarations can come from the [pinned request prefix](coding-agent-system-prompt.md#request-prefix-pinning); validation and execution use the live tools in the turn context. Await provider-request patches in registration order. Preserve native header values and arbitrary metadata; reject non-scalar header names explicitly at the AI boundary.
- Catch loop/acquisition failures and report an assistant with exactly one empty text block, zero usage, active model identity, original UTF-16 error and error/aborted stop reason. Failure-report rejection yields the frozen aggregate message and both original typed causes, not message-only wrappers.
- Retain next-turn queues on failed queue-update drains. Steering/follow-up drain one or all according to mode; abort clears those two queues but not next-turn messages and waits for the active run.
- Preserve frozen explicit compaction/tree hooks, cancellation, append/move ordering, editor text, settings validation and error classification. Returned SessionErrors keep session classification; rejected native errors use the active operation fallback (compaction or branch_summary during navigation persistence). Payload/response callbacks preserve branded built-in errors and exact name/code/cause through the shared rejection carrier, while retaining the original typed Rust source. Rust-native extension error types without JS fields project only as plain Error(Display), with no invented code/cause. Delete old-only scaffold/lane APIs.

Whole-module map, proof levels and approved exclusions: [traceability](../porting/traceability/agent-core-agent-harness.md).

## Re-pin 258073c32 requirements

- [x] Flush deferred session writes when queue draining or `before_agent_start` fails.
  Test: `agent_harness::flushes_deferred_writes_on_prompt_preparation_failure`.
- [x] Flush writes queued by listeners during tree navigation before the harness becomes idle.
  Test: `agent_harness::flushes_tree_listener_writes_before_idle`.
- [x] Persist a truthy `navigateTree` option label on the created summary or target entry; ignore a
  label returned only by the tree hook. Empty labels do not create entries.
  Test: `agent_harness::navigation_persists_only_truthy_option_labels`.
- [x] Flush writes queued by listeners during `compact()` before the harness becomes idle.
  Test: `agent_harness::flushes_compaction_listener_writes_before_idle`.
- [x] Collect branch-summary file operations from every abandoned-branch message and stored compaction/branch-summary details before token-budget selection; do not carry hook-generated details. Tests: `branch_summarization::tracks_files_from_the_whole_branch_before_applying_the_token_budget`, `...::carries_branch_summary_details_and_compaction_entries_into_preparation`, and the frozen branch-summary differential.
- [x] Limit branch-summary output to 4096 tokens, further limited by a positive model output cap. A length stop fails with `Branch summary failed: generation hit the token cap and the summary is incomplete`. Tests: `branch_summarization::respects_the_model_output_cap_for_branch_summary_requests`, `...::returns_branch_summary_errors_for_failed_or_aborted_generations`, and the frozen branch-summary differential.
