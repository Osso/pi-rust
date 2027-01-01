# Pyrun evaluations

One `pyrun_eval` call is one Python process: it starts, evaluates, returns its result and ends. A call that moves to the background is the same process until its work ends. No Python state stays for a later call (user decision 2026-12-25; before, a `session_id` parameter kept a process and its `ctx` alive between calls). The transport and proof map are in [Pyrun traceability](../porting/traceability/pyrun-extension.md#runner).

## What it must do

- [x] (2026-12-31) The result text has every console line, up to about the last 1 MB; a longer output starts with a line that says so. The general output cap then shortens it with a notice and a saved file. Only the live text and the saved details keep the last 300 lines. Before, a result over 300 lines lost its start without a notice, also in the saved file.
- [x] Show a Python command builder example with `.run()` to display output and return the exit code. Reserve `.capture().run()` for processing or withholding output.

- [x] Tell agents not to import `json`, `Path`, `os`, `re`, `sys`, `time`, or `collections` because the Pyrun runner preloads them.
- [x] When the configured runner's file name is `pyrun-rs-jsonl`, give the model the text of `<runner> --guide` in place of the lines on the pyrun-jsonl helpers: pyrun-rs is not CPython. Read it once when the extension registers. The pyrun-jsonl text is never used for pyrun-rs. The text for other runners does not change. The guide describes the local runner only, not the runner of a `host=` call (`pyrun_runner_guide`).
- [x] Pyrun is optional: with no configured runner and no `pyrun-jsonl`, `pyrun_eval` is absent without an error. If `PI_PYRUN_RUNNER_COMMAND` or `PI_PYRUN_RUNNER` names a program that is not an available executable, or the `--guide` of pyrun-rs fails or is empty, Pi still starts: `pyrun_eval` stays registered, its guideline states the reason, and each call without `host` fails with it (`pyrun_runner_guide`, `main_process::part_3::an_unusable_configured_pyrun_runner_fails_only_its_calls`).
- [x] (2026-12-28) The system prompt names a `pi.agents.*` or `pi.messages.send` method only when its tool is active in the session, because the bridge refuses the others with `Tool is not active: <tool>` (`system_prompt::pyrun_guideline_names_only_methods_whose_tool_is_active`).
- [x] The result text for the model has the output, value or error, without the submitted source: the model has it in its tool call. `details.executed` keeps the source for the views. A result without output is `(no output)`. The terminal view still hides the source in results that were saved with it. Tests: `pyrun_extension::part_2::the_model_text_has_the_output_without_the_source`, `lossless_tests::result_renderer_strips_executed_units_without_repairing_remaining_output`.
- [x] (2027-01-01) Do not evaluate a last line that is only `PY` or `EOF`, the leftover end of a shell heredoc. Before, all of the code ran and the call then failed with `NameError` (`pyrun_extension::part_2::a_leftover_heredoc_end_line_is_not_evaluated`).
- [x] Reject `pi.commands.run("grants", ...)` before opening the interactive grant selector. Leave the user’s `/grants` command available.

### Process lifetime

- [x] Give each call its own Python process with an empty `ctx`, also for direct RPC calls and sessions without a file (`main_process::direct_rpc_pyrun_calls_keep_no_state_and_reject_a_session_id`, `pyrun_extension::part_1::each_evaluation_has_its_own_process_that_ends_with_its_result`).
- [x] End the process and its process group when the call returns a result or an error. Cancelling a call also ends the commands it started (`pyrun_extension::part_1::an_aborted_evaluation_ends_its_process_and_the_command_it_started`; background jobs: [detached runtime cancellation](detached-runtime-cancellation.md)).
- [x] Reject a call that still sends a non-empty `session_id`, before it runs anything, with an error that says that Pyrun sessions were removed and that state belongs in a file. A `null` or empty value never named a session and is accepted. An evaluation that an older Pi version started with a `session_id` is still recovered after an update.
- [x] An orderly Pi shutdown ends a foreground evaluation that has no durable launch (`main_process::an_orderly_shutdown_ends_a_foreground_evaluation_without_a_session_file`).
- [x] Run Python in the evaluation context's cwd, including bwrap-wrapped runners.
- [x] Runner processes set `PI_SESSION_ID` to the current Pi session ID and `PI_TOOL` to `pyrun`, including inside bwrap. These values override inherited values. They are for display only, not a security boundary (`pyrun_exports_current_session_context`).
- [x] Under a restricted sandbox profile, mount the runner's virtual environment and its Python runtime, including the `home` path named in `pyvenv.cfg` when it is a symlinked alias of the runtime (uv tool installs), so the runner starts.
- [x] Omit `host` for local evaluations. A call that names this host also runs locally. A call to another host goes through the Pi server hub, with optional `cwd`. It can move to a background job on the remote worker, automatically or on the caller's request, and its finished job mails the caller (2026-12-10, user-approved; see [detached tools](agent-session-detached-tools.md)). A direct RPC evaluation without a durable tool owner (no persisted session) runs in the foreground.
- [x] The evaluation and its descendants attest to their Pi session through the live worker or the recorded detached runner (`tool_sessions::pyrun_is_attested_to_its_session`).
- [x] On Linux, a process that outlives its Pyrun or Bash call keeps its session: the call's runner adopts it and stays until the last such process ends. The result of the call does not wait for it. The runner collects an adopted process as soon as it ends, also while the call runs; otherwise a program that waits for its end hangs (2026-12-31, `main_process::part_3::an_adopted_process_that_ends_during_the_call_disappears`). Pyrun itself ends the processes of `.spawn()` with their call, so this applies to processes that leave its process group, for example with `setsid`. After the runner itself is killed, such a process is unknown to pi server (`main_process::part_3::a_process_that_outlives_its_call_stays_below_the_session_process`).

Persisted Pyrun calls on aso follow the shared [Pi firewall diagnostic contract](agent-session-detached-tools.md#pi-firewall-diagnostics-on-aso-req-5cdab53c).

### Runner and bridge protocol

- [x] Preserve omitted fields, explicit JSON `null`, JavaScript number formatting and final-result key order across runner messages.
- [x] Return explicit `null` as a handled Pi result, omit `result` for an unhandled request, and return bridge errors as error replies. A refused `pi.agents.spawn`, `pi.agents.attachSession` or `pi.messages.send` raises its reason in the script; before 2026-12-30 it returned a normal result with a placeholder agent ID.
- [x] Every `pi_request` carries an `id`, and its reply echoes that `id`. Replies may arrive in any order. A runner `pi_request` without an `id` fails the evaluation. pyrun-jsonl lets several threads in one evaluation call `pi.*` at the same time and gives each thread its own reply (user decision 2026-12-15; `pyrun_extension::part_1::concurrent_pi_requests_are_answered_by_id_in_any_order`).

`pi.compact(...)` returns `{"started": true}` to acknowledge the request, not to confirm completion. The foreground turn can report `Agent run aborted` even if compaction succeeds. Before retrying, check the saved session JSONL for a new `compaction` entry from that request.

### Detached evaluation

- [x] In a persisted RPC session, `detach_running_tool` returns `detached: true` for a running model-issued `pyrun_eval` call, and the same background job completes (`main_process::rpc_detaches_model_pyrun_and_background_job_completes`).
- [x] Reject an already-aborted durable evaluation before starting its runner.
- [x] Write version-4 launch manifests and validate their checksum, version and required field shapes. Ignore the `sessionSocketPath` field and the `session_id` parameter of older manifests.
- [x] Match a restored tool call while ignoring only its volatile `params.pi` snapshot.
- [x] On restart, process complete output records without retaining all progress records. Keep the bounded console and terminal result. Include a terminal appended during progress processing before the reader reaches EOF. Ignore an unfinished final line. A malformed complete line takes precedence over duplicate terminal records.
- [x] After abrupt parent exit, recover an unanswered child `pyrun_eval` call only from its original local foreground durable launch (2026-12-12, Supervisor decision, `ba8f42482`). This applies when the call omits `host` or names this host. Wait for the original runner or read its saved result before the next model request. Require a matching child session, supervisor session path, execution ID, tool-call ID, and parameters. Skip calls with no matching launch and calls to another host. Do not launch a new evaluation or change recovery for a registered or activated background job. Tests: `rpc_reopen_recovers_a_child_foreground_pyrun_result_once` and `rpc_reopen_recovers_a_child_foreground_pyrun_result_once_with_explicit_local_host` (`main_process::child_pyrun_recovery`).
- [x] If a model-issued `pyrun_eval` or `bash` call to another host has no saved result after interruption, report that the outcome is unknown. Do not repeat the command automatically. Check the remote result before retrying. Calls that name this host still use local recovery. Test: `daemon_restore_reports_unknown_remote_outcomes_without_replaying_commands`.
- [x] Answer the Pi bridge requests of a background job while the session runs a turn, also when the turn waits in one long tool such as `wait_agent`. `wait_agent` neither wakes for these requests nor returns them. Tests: `agent_session_runtime_mailbox` `delivery::detached_pyrun_bridge_answers_a_job_while_the_turn_is_running`, `agents_core_runtime::part_4::wait_leaves_a_pyrun_bridge_request_for_its_handler` (2026-12-24).
- [x] Dispatch foreground Pi bridge requests without blocking detached-job observation, and stop response polling when the evaluation has settled.
- [x] Raw bridge payloads do not outlive the job: the runner removes the foreground bridge request and response files when the job ends, and a later answer does not create the response file again. Tool results can hold secrets that the secret filter does not recognize. When the runner is stopped or killed, the session that waits for it removes them; without such a session, the next [job cleanup](detached-job-cleanup.md) does. Tests: `foreground_bridge_preserves_saved_legacy_and_live_observer_replies`, `bridge_files_are_removed_when_the_foreground_runner_dies`, `late_bridge_answer_is_not_written_after_the_runner_removed_the_bridge_files` (2026-12-25).
- [x] 2026-12-12 (Supervisor decision): if the worker that accepted a foreground `pi.*` request exits without a reply, return an explicit “outcome unknown” error to the original Python caller. Do not retry or stop the evaluation. A saved reply takes priority. Use the accepting worker's identity, not the launch supervisor's. Keep waiting when exit is not proved, including legacy acknowledgements without the optional `observer` identity.
- [x] `pi.restart()` returns `{"started": true}` to the evaluation that asked for it before the process is replaced, and that detached evaluation keeps running and completes; an abort that reaches a detached evaluation does not cancel its background job (`main_process::rpc_pyrun_restart_request_is_answered_before_the_process_restarts`). (Bug fix: the bridge request was never answered, so the job and its Python process waited forever, or the restart's turn abort cancelled the job it had just detached.)
- [x] Once a detach succeeds, return the detached result even if the job settles before the evaluation observes the detach; the outcome arrives as the detached tool-call completion. (Bug fix: a job that completed in that window was returned as an error whose message was its completion summary.)
- Known gap: a foreground (non-durable) evaluation, such as a direct RPC `pyrun_eval` call or one in a session without a file, answers `pi.restart()` only after the restart returns, so the process is replaced first and the evaluation ends without the `{"started": true}` reply.
- Consume a previously queued bridge request without dispatching it or sending a response if the recorded job is terminal (`Completed`, `Aborted`, or `Failed`) and its owner and runner identity match. Reject requests for other nonrunning jobs, missing records or mismatched identities as errors. This is an approved behavior difference from pinned TypeScript, which throws for the matching terminal-job case. The wire format is unchanged.

## How it works

- [Transport and proof map](../porting/traceability/pyrun-extension.md#runner)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/runner.rs` — one process per evaluation; `runner/line_protocol.rs` — output lines and bridge replies; `runner/wire.rs` — wire types.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/detached_runner.rs` — launch manifest and detached settlement.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/detached_evaluation.rs` and `detached_evaluation/{restore,results,foreground_bridge,json_lines}.rs` — durable launch, restore and foreground observation.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/eval_tool.rs` — result formatting and bounded console history.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/index.rs` — extension registration.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/index/executor.rs` — runner cwd, sandbox and environment, and foreground evaluation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/pyrun_extension.rs` — process lifetime, cwd, JSON semantics, bridge replies and abort behavior.
- `crates/pi-coding-agent/tests/bin/pyrun_detached_lifecycle.rs` — real detached launches through production dispatch; `FreshRun::DetachedCompletesBeforeObserved` settles the job inside the detach callback.
- `crates/pi-coding-agent/tests/detached_pyrun.rs` — manifest validation and invocation.
- `crates/pi-coding-agent/tests/detached_pyrun_evaluation.rs` — restore, replay, bridge and observation behavior.
- `crates/pi-coding-agent/tests/detached_pyrun_runner_process.rs` — process-boundary settlement and bridge behavior.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/backend.rs` (`runner_starts_when_pyvenv_home_is_a_symlinked_runtime_alias`) — real bwrap launch of a uv-style venv runner.

## Windows workers (2026-12-12)

- [x] A persisted worker runs evaluations in the foreground. See [Windows worker limits](server.md#native-windows-spoke-2026-12-12).

## Out of scope

- OS-fault injection and scheduler-race proof beyond the repository's standing parity policy.
