# Foreground agent wait slice

Frozen `extensions/agents-core/src/runtime.ts:196,2126-2295,3157-3168` bounds foreground wait_agent calls from the latest model request start.

## What it must do

- [x] Track supervisor model_request_start and clear the timestamp on agent_end.
- [x] A supervisor agent_start also sets the timestamp, to the start of the latest assistant message, or to the present time without one. Thus a `wait_agent` call restored after a restart ends 25 minutes after the request that made it, however many restarts occur (2026-12-16, agent_526; 2026-12-29, Osso Lang waited 52 minutes; `wait_slice_bounds_a_restored_wait_from_the_run_start`, `wait_slice_of_a_restored_wait_continues_from_the_request_that_made_the_call`).
- [x] Each coordination check resolves the main mailbox recipient again. If another process retires this runtime's main listener and the heartbeat restores it, mail that arrives after the restore still wakes the running wait (2026-12-16 hang; `wait_wakes_on_mail_after_its_listener_is_restored`).
- [x] Reset the timestamp on supervisor session_start; ignore child-runtime model_request_start, session_start and agent_end.
- [x] Finish the wait after 25 minutes from the latest model request start, not after 25 minutes from the tool call.
- [x] Return timedOut true and explicit no-cancellation text; keep active agents running.
- [x] Leave idle waits unbounded by the foreground deadline after agent_end.
- [x] Steering queued before `wait_agent` starts listening (for example while the assistant message that calls it streams) still wakes the wait, until the next supervisor model request delivers it; coordination wakes are not kept. Only a message to the waiting session itself wakes it: its own `steer_agent` call does not (2027-01-02; before, the next wait returned at once with no content and cost one model request; `main_process::child_pyrun_recovery::a_reminded_child_gets_its_job_result_and_reports_again`).
- [x] In a sub-agent, since 2027-01-02 also in a [foreman](foreman.md), `wait_agent` waits for its own background jobs and child agents without ending its turn. It returns when mail for the sub-agent is pending (a job end is mail; the text follows the tool result), when none of its jobs or agents runs, or after 25 minutes. It does not consume mail. Reason (World of Osso, 2026-12-28): the end of a sub-agent turn cancels its jobs, so lanes polled their logs. Test: `main_process::child_pyrun_recovery::a_child_waits_for_its_own_background_job_within_its_turn`.
- [x] (2026-12-28) A sub-agent (not a foreman) that ends its turn normally while its own background job runs gets one more prompt that names the job and tells it to call `wait_agent` or lose the job, and to write its full report again, because the parent gets only the last reply. Its next end is final and cancels the job, so a server that it started does not hold it open. An aborted or failed turn gets no prompt. Test: `main_process::child_pyrun_recovery::a_child_that_ends_its_turn_with_a_running_job_is_told_once`.
- [x] (2026-12-28) The main session's `wait_agent` leaves the results of a sub-agent's jobs and agents to that sub-agent. A sub-agent that got a steering message and ends a turn while its job runs is recorded as completed only with the end of its last turn: a new run replaces an end that waits for descendants. Test: `main_process::child_pyrun_recovery::a_reminded_child_gets_its_job_result_and_reports_again`.
- [x] (2026-12-28) An orderly Pi shutdown aborts a sub-agent but does not cancel its background jobs, because the sub-agent did not end: the reopened sub-agent still owns them. Before, a pi-server restart cancelled the job of each sub-agent whose turn it interrupted (World of Osso, 08:48:39Z). Test: `main_process::child_pyrun_recovery::an_orderly_shutdown_keeps_the_background_job_of_a_waiting_child_running`.
- [x] Prefer terminal/coordination input over a simultaneous deadline wake (terminal tested; coordination shares the same pre-timeout check in `wait_runtime.rs`).
- [x] (2026-12-31) `wait_agent` starts after the other calls of its batch, so it sees a job that a `pyrun_eval` of the same batch left in the background. Before, 247 of 815 waits of one session returned empty at once beside another call. The description says so.

## Child inactivity warning

- During an active child turn, send the direct parent one mailbox warning per period of inactivity of 10 minutes or more. It wakes `wait_agent` through normal coordination. Include the child, elapsed minutes and last activity, not the content of model output or tool arguments.
- Model request starts, nonempty streamed text, thinking or tool-call output, and tool starts, updates and finishes reset the timer. New progress permits another warning. Suppress warnings while `wait_agent`, `ask_questions`, `ask_secret` or `ask_supervisor` is active. An active Bash or Pyrun call moves to the background after 10 minutes, and that move is progress: warn only after 11 minutes, and for Bash not before its explicit timeout has expired. End monitoring on turn end or shutdown.
- Do not cancel, restart or steer the child. The parent's 25-minute wait deadline is independent.

## How it works

- [Agents-core traceability](../porting/traceability/agents-core.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/runtime.rs` — shared latest request timestamp.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/registration.rs` — supervisor model/session/agent hooks.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/wait_runtime.rs` — captured deadline, timer and poll checks.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/child_stall.rs` — child turn inactivity monitor and parent mailbox warning.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`, `runner.rs` — model request start/end event API and dispatch.
- `crates/pi-coding-agent-core/src/core/agent_session.rs` — forwards real model request events to extension runner.

## Tests asserting this spec

- `tests/agents_core_runtime.rs::wait_slice_uses_latest_model_request_and_does_not_cancel_active_agents` — real SQLite active child, extension event dispatch, paused Tokio deadline, agent_end reset.
- `tests/agents_core_runtime.rs::wait_slice_prefers_a_terminal_child_over_an_expired_deadline` — child finalized after the slice expired returns the terminal child, not `timedOut`.
- `tests/agents_core_runtime.rs::wait_slice_resets_on_session_start` — session_start clears the timestamp; the next wait has no deadline.
- `tests/agents_core_runtime.rs::wait_slice_ignores_child_runtime_lifecycle_events` — child-runtime model_request_start, session_start and agent_end leave the timestamp alone.
- `wait_runtime.rs::early_steering_tests` — steering announced before the wait registers wakes it; steering cleared by the next model request, and coordination, do not wake a later wait.
- `tests/agent_session_extension_events.rs::every_model_request_reaches_extensions_before_agent_end` — real AgentSession with faux provider forwards both model requests of a tool turn, then agent_end.
- `crates/pi-coding-agent/tests/print_mode_wire/part_2.rs::persisted_branch_resumes_in_real_rpc_without_inference` — checks the description in both RPC fixtures.

Child inactivity tests under `crates/pi-coding-agent/tests/agents_core_runtime/`:

- `part_6.rs::child_stall_warns_once_and_rearms_on_progress` — warns at 10 minutes, does not repeat without progress, and warns again 10 minutes after a tool update.
- `part_6.rs::child_stall_respects_waits_timeout_and_turn_end` — suppresses warnings during `ask_questions` and until the explicit Bash timeout expires; sends no further warning after turn end.
- `part_6.rs::child_stall_waits_for_the_background_move_of_a_command` — no warning when a Pyrun call ends by its background move at 10 minutes; a warning after 11 minutes without it.
- `part_6.rs::child_stall_resets_on_streamed_output_and_stops_on_shutdown` — streamed text resets the timer and session shutdown stops it.
- `stall_wake.rs::child_inactivity_warning_wakes_parent_wait_agents` — the warning wakes the parent's active wait and is delivered as parent-request mail.

## Out of scope

- Cancellation settlement changes and whole agents-runtime parity.
