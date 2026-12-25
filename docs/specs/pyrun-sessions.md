# Pyrun named sessions

A named Pyrun evaluation keeps Python context for a Pi session, `session_id` and working directory. A sub-agent is its own Pi session. Named interpreters share a proxy for the persisted session and runner command/arguments; an unnamed evaluation uses a fresh interpreter. The transport and proof map are in [Pyrun traceability](../porting/traceability/pyrun-extension.md#session-proxy).

## What it must do

- [x] Tell agents not to import `json`, `Path`, `os`, `re`, `sys`, `time`, or `collections` because the Pyrun runner preloads them.
- [x] The result text for the model has the output, value or error, without the submitted source: the model has it in its tool call. `details.executed` keeps the source for the views. A result without output is `(no output)`. The terminal view still hides the source in results that were saved with it. Tests: `pyrun_extension::part_2::the_model_text_has_the_output_without_the_source`, `lossless_tests::result_renderer_strips_executed_units_without_repairing_remaining_output`.
- [x] Reject `pi.commands.run("grants", ...)` before opening the interactive grant selector. Leave the user’s `/grants` command available.

### Session identity and lifetime

- [x] Key the shared proxy by persisted session path, runner command and arguments; exclude environment, session name and cwd from the proxy key.
- [x] Key each Python interpreter by the evaluating Pi session, `session_id` and request cwd; reuse `ctx` for the same key and isolate the rest. A sub-agent uses its parent's proxy, but the same name and cwd give it its own `ctx`. (Bug fix 2026-12-23: the key had no Pi session, so a parent and its sub-agents shared `ctx`.)
- [x] When a sub-agent completes, fails or is cancelled, stop its idle named interpreters within the proxy's two-second check; a busy one stops after its evaluation. A resumed sub-agent starts with an empty `ctx`. The contexts of its parent and siblings stay, and so do those of a sub-agent that a Pi restart interrupts while it is active (`child_pyrun_recovery::a_completed_child_loses_its_named_pyrun_context_and_the_parent_keeps_its_own`, `child_pyrun_recovery::a_closed_child_loses_its_named_pyrun_context_and_the_parent_keeps_its_own`, `pyrun_session_proxy::a_released_pi_session_loses_only_its_own_contexts`).
- [x] Give unnamed calls fresh Python interpreters and separate runner processes.
- [x] Run Python in the evaluation context's cwd, including bwrap-wrapped runners.
- [x] New runner processes set `PI_SESSION_ID` to the current Pi session ID (not the Python context name) and `PI_TOOL` to `pyrun`, including inside bwrap. These values override inherited values. They are for display only, not a security boundary (`pyrun_exports_current_session_context`).
- [x] Under a restricted sandbox profile, mount the runner's virtual environment and its Python runtime, including the `home` path named in `pyvenv.cfg` when it is a symlinked alias of the runtime (uv tool installs), so the runner starts.
- [x] Optional `host` and `cwd` route evaluations through the Pi server hub. A named remote context is reused across tool calls from the same caller session/agent, host and cwd, independently of per-call tool-execution IDs. A `host=` evaluation can move to a background job on the remote worker, automatically or on the caller's request, and its finished job mails the caller (2026-12-10, user-approved; see [detached tools](agent-session-detached-tools.md)). A direct RPC evaluation without a durable tool owner (no persisted session) runs in the foreground under the same `session_id` rules: unnamed calls get a fresh runner, named calls use the session proxy (or a per-name runner when the Pi session has no file) and reject while busy (`main_process::direct_rpc_pyrun_calls_follow_session_id_rules`, `main_process::direct_rpc_pyrun_calls_follow_session_id_rules_without_a_session_file`).
- [x] Keep persisted named contexts across an in-place `restart_self` with the same owner process identity (`main_process::direct_rpc_pyrun_calls_follow_session_id_rules`).
- [x] Transfer ownership on a new request to the existing proxy. After a worker replacement, an idle interpreter can expire before the new owner contacts the proxy. Reopening the Pi session alone does not restore `ctx` (`a_new_owner_takes_over_a_named_session_before_the_old_owner_is_reaped`, `proxy_exits_after_its_owner_is_gone_and_python_is_idle`).
- [x] Expire each Python interpreter independently after its idle interval (one hour by default), even when another name on the same proxy is busy (`pyrun_session_proxy::an_idle_interpreter_is_reaped_while_another_name_is_busy`). After owner exit, expire idle interpreters and remove the proxy socket and log when no connection or interpreter remains.
- [x] Start the proxy outside the owner's process tree so Pi restarts do not leave an unreaped child.
- [x] Secrets Broker accepts only callers that descend from a Pi process, so it rejects its tools (for example `mysql-gc`) in a named session. The `session_id` description tells the model to run them without `session_id` (2026-12-25). A proxy started as a child of the worker would not solve this: it moves to PID 1 when the worker exits, and named contexts must survive that.
- [x] At startup, the launcher records the proxy PID and start time for its Pi session. The proxy and its descendants attest to that session only while its registered worker is live and the session is not archived. Reusing a proxy does not create a missing record. Normal capability and grant checks still apply. (2026-12-23) This includes ordinary sessions; before, only remote tool sessions were recorded, and `authsudo` from a named context opened the system dialog instead of a Pi question (`pyrun_proxy_requires_its_own_live_worker`, `tool_sessions::named_pyrun_retains_its_attested_session`).
- [x] When the owner runs in a systemd user service, start the proxy in its own user scope. Stopping the service's control group must not kill the proxy or its running named evaluation. The owner and idle expiry rules still apply (`named_context_and_running_evaluation_survive_owner_service_stop`, approved 2026-12-05).
- [x] Reject a second evaluation of a busy named session immediately with the supported wait, cancel or alternate-session guidance.
- [x] Cancel Python when the requesting socket disconnects, and do not connect for an already-aborted request.

### Runner and bridge protocol

- [x] Write at most one request to a runner until that request's final result, parse failure, callback failure or abort completes.
- [x] Preserve omitted fields, explicit JSON `null`, JavaScript number formatting and final-result key order across runner and proxy messages.
- [x] Send the evaluation cwd on each session request and relay progress messages and Pi bridge requests over the same connection.
- [x] Return explicit `null` as a handled Pi result, omit `result` for an unhandled request, and return bridge errors as error replies.
- [x] Every `pi_request` carries an `id`, and its reply echoes that `id`, on the runner stdio and on the session-proxy connection. Replies may arrive in any order; the proxy routes each one to its waiting request by `id`. A runner `pi_request` without an `id` fails the evaluation. pyrun-jsonl lets several threads in one evaluation call `pi.*` at the same time and gives each thread its own reply (user decision 2026-12-15; `pyrun_session_proxy::named_session_routes_concurrent_pi_bridge_replies_by_id`). (Bug fix: replies were matched by line order, so concurrent `pi.tools.call` from a thread pool hung or returned another thread's result.)
- [x] Keep runner startup serialized and share one proxy startup among concurrent ensures.

### Detached evaluation

- [x] In a persisted RPC session, `detach_running_tool` returns `detached: true` for a running model-issued `pyrun_eval` call, and the same background job completes (`main_process::rpc_detaches_model_pyrun_and_background_job_completes`).
- [x] Start or reuse a named proxy before launching a detached named evaluation; launch unnamed evaluations without a socket.
- [x] Reject an already-aborted durable evaluation before starting its runner.
- [x] Write version-4 launch manifests with an optional `sessionSocketPath` and validate their checksum, version and required field shapes.
- [x] Match a restored tool call while ignoring only its volatile `params.pi` snapshot.
- [x] On restart, process complete output records without retaining all progress records. Keep the bounded console and terminal result. Include a terminal appended during progress processing before the reader reaches EOF. Ignore an unfinished final line. A malformed complete line takes precedence over duplicate terminal records.
- [x] 2026-12-12 (Supervisor decision, `ba8f42482`): after abrupt parent exit, recover an unanswered `pyrun_eval` call only from its original local foreground durable launch. Wait for the original runner or read its saved result before the next model request. Require a matching child session, supervisor session path, execution ID, tool-call ID, and parameters. Skip calls with no matching launch and calls with `host=`. Do not launch a new evaluation or change recovery for a registered or activated background job. Proof: `main_process::child_pyrun_recovery::rpc_reopen_recovers_a_child_foreground_pyrun_result_once`.
- [x] Answer the Pi bridge requests of a background job while the session runs a turn, also when the turn waits in one long tool such as `wait_agent`. `wait_agent` neither wakes for these requests nor returns them. Tests: `agent_session_runtime_mailbox` `delivery::detached_pyrun_bridge_answers_a_job_while_the_turn_is_running`, `agents_core_runtime::part_4::wait_leaves_a_pyrun_bridge_request_for_its_handler` (2026-12-24).
- [x] Dispatch foreground Pi bridge requests without blocking detached-job observation, and stop response polling when the evaluation has settled.
- [x] 2026-12-12 (Supervisor decision): if the worker that accepted a foreground `pi.*` request exits without a reply, return an explicit “outcome unknown” error to the original Python caller. Do not retry or stop the evaluation. A saved reply takes priority. Use the accepting worker's identity, not the launch supervisor's. Keep waiting when exit is not proved, including legacy acknowledgements without the optional `observer` identity.
- [x] `pi.restart()` returns `{"started": true}` to the evaluation that asked for it before the process is replaced, and that detached evaluation keeps running and completes; an abort that reaches a detached evaluation does not cancel its background job (`main_process::rpc_pyrun_restart_request_is_answered_before_the_process_restarts`). (Bug fix: the bridge request was never answered, so the job and its Python process waited forever, or the restart's turn abort cancelled the job it had just detached.)
- [x] Once a detach succeeds, return the detached result even if the job settles before the evaluation observes the detach; the outcome arrives as the detached tool-call completion. (Bug fix: a job that completed in that window was returned as an error whose message was its completion summary.)
- Known gap: a foreground (non-durable) evaluation, such as a direct RPC `pyrun_eval` call or one in a session without a file, answers `pi.restart()` only after the restart returns, so the process is replaced first and the evaluation ends without the `{"started": true}` reply.
- Consume a previously queued bridge request without dispatching it or sending a response if the recorded job is terminal (`Completed`, `Aborted`, or `Failed`) and its owner and runner identity match. Reject requests for other nonrunning jobs, missing records or mismatched identities as errors. This is an approved behavior difference from pinned TypeScript, which throws for the matching terminal-job case. The wire format is unchanged.

## How it works

- [Transport, lifecycle and proof map](../porting/traceability/pyrun-extension.md#session-proxy)
- [Native architecture placeholder](../wiki/systems/pyrun-sessions.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/session_proxy.rs` — named-session socket proxy; `session_proxy/launcher.rs` — proxy start/join; `session_proxy/client.rs` — client request and reply relay.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/runner.rs` — JSONL runner client; `runner/wire.rs` — wire types.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/detached_runner.rs` — launch manifest and detached settlement.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/detached_evaluation.rs` and `detached_evaluation/{restore,results,foreground_bridge,json_lines}.rs` — durable launch, restore and foreground observation.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/eval_tool.rs` — result formatting and bounded console history.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/index.rs` — extension registration.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/index/executor.rs` — runner cwd selection.
- `crates/pi-coding-agent/src/bin/pi.rs` — internal proxy dispatch before Tokio startup.
- `crates/pi-coding-agent/src/cli_entry.rs` — asynchronous internal proxy dispatch for library callers.
- `crates/pi-coding-agent/src/internal_runner.rs` — internal mode constant and synchronous dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/pyrun_session_proxy.rs` — shared proxy, per-name/cwd contexts, process-tree ownership, startup, owner transfer, idle restart, busy rejection, cancellation and bridge relay.
- `crates/pi-coding-agent/tests/pyrun_extension.rs` — FIFO, cwd, JSON semantics, bridge replies and abort behavior.
- `crates/pi-coding-agent/tests/bin/pyrun_detached_lifecycle.rs` — real named and unnamed detached launches, cwd, context reuse and Pi bridge relay through production dispatch; `FreshRun::DetachedCompletesBeforeObserved` settles the job inside the detach callback.
- `crates/pi-coding-agent/tests/detached_pyrun.rs` — manifest validation and invocation.
- `crates/pi-coding-agent/tests/detached_pyrun_evaluation.rs` — restore, replay, bridge and observation behavior.
- `crates/pi-coding-agent/tests/detached_pyrun_runner_process.rs` — process-boundary settlement and bridge behavior.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/backend.rs` (`runner_starts_when_pyvenv_home_is_a_symlinked_runtime_alias`) — real bwrap launch of a uv-style venv runner.

## Windows workers (2026-12-12)

- [x] A persisted worker runs unnamed evaluations in the foreground. Named sessions that require the Unix proxy return an error. See [Windows worker limits](server.md#native-windows-spoke-2026-12-12).

## Out of scope

- Windows named-pipe transport for the Unix-socket proxy.
- OS-fault injection and scheduler-race proof beyond the repository's standing parity policy.
