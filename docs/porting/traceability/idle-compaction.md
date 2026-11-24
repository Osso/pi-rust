# idle-compaction.ts

Locked source pin `258073c32`, `packages/coding-agent/src/core/idle-compaction.ts`1–33. Native `core/idle_compaction.rs`; [spec](../../specs/idle-compaction.md).

| Source | Native | Proof |
|---|---|---|
| `computeIdleCompactionDueAt`: Claude-prefixed model → 60 minutes; Codex Responses API → 12 hours; other APIs → 5 minutes; compact at 90% | `compute_idle_compaction_due_at` | Corrected actual-frozen 60-case differential passes in `/tmp/claude/idle-compaction-repin-verification.out` |
| Context tokens use truthy `totalTokens`, else input + output + cache-read + cache-write; preserve fractional and negative timestamps | Binary64 calculation and usage helper | Same 60-case differential, including component fallback, truthy-total, and branch-precedence cases; PASS in `/tmp/claude/idle-compaction-repin-verification.out` |
| The locked source has no TTL object lookup; the prior 4f inherited-value behavior no longer applies | Explicit branches and default TTL | Historical gap retired; `own_key_tables.rs` updated to the default 5-minute TTL |
| `AgentSession` delegates schedule/find/run to `BackgroundCompactionState` | `schedule_idle_compaction`, `find_idle_compaction_target`, `run_idle_compaction` | Eight focused `agent_session` idle scheduler/restart tests pass in `/tmp/claude/idle-compaction-agent-session-final.out`; background retry proof is in the [background-compaction trace](agent-session-background-compaction.md) |
| `agent-session.ts` and `agent-session-background-compaction.ts` finalization/start/reload/disposal | production lifecycle call sites/timer cancellation | `idle_compaction_arms_restored_context_at_startup_but_not_reload_observer_or_error` and `idle_compaction_restart::persisted_session_rearms_idle_compaction_after_process_restart` pass in the focused scheduler target |
| target.message reference guard and branch-order boundary | Agent token + SessionManager entry-token lookup; timestamp only when no shared reference exists | equal-valued replacement rejection, manual-boundary rejection; stored identity differentials in agent_identity_paths |

## Re-pin finding (258073c32)

The earlier 24-case proof at `2683e5cbc` set `totalTokens` to1. Frozen `calculateContextTokens` uses a truthy `totalTokens` before component sums, so those cases all stayed below the minimum and did not test any TTL branch. The corrected 60-case differential sets zero to exercise the component sum and a positive total to test its precedence; it also checks that the Claude model-prefix rule takes precedence over the Codex API rule. RED on 2026-11-23 showed the actual source deadlines differ: model-prefix Claude, 12-hour Codex, and 5-minute default. Rust code and scheduler fixtures now match those values; the 60-case differential and eight focused scheduler/restart tests pass.

The inherited-table gap applied only to source pin `4f9e6f8a4`. Locked source `258073c32` replaced the TTL object map with explicit conditions and a default, so idle compaction has no current prototype-lookup gap. See [object-prototype policy](../../specs/object-prototype-lookups.md).

## Proof scope

Historical `q15-idle-helper-green-1.log`: helper96 cases GREEN before runtime-oddity removal. `q15-idle-scheduler-green-4.log`: scheduler4 GREEN covering two provider deadlines/once-only, unsupported API/small context/settings/reference rejection, queued input/model change/disposal/manual compaction rejection and inherited API coercion. Scenarios sharing API names serialize access to the process-global fake provider registry; production ordering is unchanged. Earlier batch failure was reproduced as a cross-scenario registration collision; the same isolated case passed.

Following lifecycle tests add startup/reload restored-context scheduling, observer/error exclusion and aborted eligibility, busy-tool crossing and latest-request timestamp replacement. Composite current proof: six cases GREEN in q15-idle-lifecycle-green-2.log; the restored/reload test GREEN after correcting both required fake summary responses and re-registering its fake transport at the source reload hook (q15-idle-restore-green-2.log). `persisted_session_rearms_idle_compaction_after_process_restart` launches an isolated child process from the persisted transcript and passes 1/1 in `/tmp/claude/idle-compaction-process-restart-proof-final.out`. The crash/restart proof gap is closed; the independent lane final gate remains open.
