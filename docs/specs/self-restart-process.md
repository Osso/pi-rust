# Self-restart requests and process replacement

Port the current pinned `packages/coding-agent/src/core/self-restart.ts` contract, including request consumption, parent wait, persisted results/notices, process handoff, restart environment and startup event. [Traceability](../porting/traceability/self-restart.md) records source boundaries and proofs; [runtime contract](agent-session-runtime.md) governs lifecycle preparation.

## What it must do

### Requests and persisted state

- [x] Consume and remove restart environment variables before child creation; require the marker and nonempty session, and reject an invalid or unrelated supplied old PID.
- [x] Skip absent/current/zero parent waits; poll the selected live parent until exit or the frozen deadline.
- [x] Apply the handoff to Args, clearing provider/model/thinking and other session/input overrides exactly like frozen; no handoff leaves Args unchanged.
- [x] Append pending restart results in call order with the first matching detached job, then truthy restart notices with the correct same/spawn PID text. Keep ordinary interruption outcomes distinct from restart_self success.
- [x] (2026-12-11, QA r147 EEH F1) A detached job matches a pending call by its tool call ID wherever the job record keeps it: the live worker's, else the finished job's result. A bash call that the restart moved to the background and that finished before the restarted process resolved the batch therefore gets `Moved to background as job <id> during a Pi restart; …`, not the "rerun it if still needed" text. A call whose result the old process did not save and that has no job (for example a `read` in the same batch) keeps the interruption text, because the restarted process cannot know its result. Test: `main_process::restart_batches::restart_gives_a_finished_background_bash_call_its_job_result`.
- [x] Carry `interruptedRun` through the restart request and environment handoff; consume only the exact marker `1` as true, remove it from the environment, and persist the boolean in `self_restart` notice details.

### Process replacement

- [x] Call execve with the absolute executable path resolved at process startup, argv0, filtered restart arguments and restart environment. If an update replaced the file at that path, run the replacement.
- [x] On Linux, merge variables from `systemctl --user show-environment`, decode systemd C escapes, and preserve launch-owned `PATH`, `HOME`, `USER`, `LOGNAME`, and `SHELL`.
- [x] Start a consumed restart handoff with a `session_start` event whose reason is `restart` and whose `previous_session_file` is the handoff path; no handoff leaves the event unset.
- [x] Spawn a replacement and support both waiting for its exit and immediate return.
- [x] Built-in runtime restart defaults to actual exec-in-place, preserving kernel PID, without injected process hooks.
- [x] On Linux, when the new process consumes a same-PID restart request, reap inherited children that have exited or that finish later (2026-12-12). Do not stop them, delay startup until they exit, or take the exit status of commands the new runtime starts. Report child discovery or wait errors on stderr.
- [x] A pi server worker that restarts itself stays bound to its daemon pipe (2026-12-15, live on aso: after `restart_self`, every `host=` call failed with `Connection to pi server hub closed`, because the worker started its own `server.hubCommand` link). The daemon binds the pipe once. On that bind, the worker records `PI_WORKER_PIPE=<pid>:<computerUse>`. The exec keeps the PID, the stdio and the environment, so the new image binds the same pipe again at RPC startup, with the same project and computer-use values. A child process inherits the value but not the PID, so it does not bind. Test: `main_process::part_4::restarted_daemon_worker_keeps_routing_hub_traffic_through_its_daemon_pipe`.
- [x] On Linux, SIGHUP during a held turn restarts with the notice `Pi restarted on SIGHUP. Continue the session.`, records `interruptedRun: true`, and continues the same prompt after startup.
- [x] A SIGHUP that arrives because the controlling terminal closed (terminal ioctls on stdin fail with `EIO`) does not restart: interactive mode exits 129 like other dead-terminal errors. Restarting crashed on the dead terminal (QA r83: SIGABRT or exit 1 after tmux closed). Test: `interactive_crash::controlling_terminal_hangup_exits_129`.
- [x] Interactive mode handles an external SIGINT (`kill -INT`) like SIGTERM: it stops foreground commands, shuts down and exits 0 (user-approved 2026-12-09, QA r84). Ctrl+C in raw mode stays a key. Test: `self_restart_sighup_process::sigint_shuts_down_like_sigterm`.
- [x] In interactive `--no-session` mode, continue to handle SIGHUP after each in-memory restart. Each restart shows a notice without changing the process ID.
- [x] A startup self-restart opens the existing session and preserves its stored name, even when the restart argv contains `--name`.
- [x] Replace the supplied old PID with the current PID before restart callbacks.
- [x] Propagate original native/raw execve rejections; a returned execve raises the exact error.
- [x] Explicitly absent execve calls spawnSelfRestart with only `waitForExit:false`, forwards its exit code to exit, preserves either callback rejection, and raises the exact error if exit returns.
- [x] Exit/return callbacks retain the full JS number domain, including fractions, negative zero, non-finite and out-of-i32 values. Default process exit validates integer/safe-integer bounds with Node-exact errors and applies V8 Int32Value semantics.
- [x] Preserve arbitrary UTF-16 argument/environment values and native/raw callback rejections until the actual OS boundary.
- [x] Preserve JavaScript environment key ordering, including overwritten keys and numeric keys.
- [x] Real default exec/spawn validate NUL arguments/environment with exact native TypeError fields; oversized argv preserves each backend's exact errno/code/message/syscall/path/string.
- [x] Real exec clears stdio FD_CLOEXEC before the syscall, restores saved flags on failure, and reports fcntl failures after restoring earlier streams.
- [x] Before exec, write all queued stdout frames. Exec holds the stdout lock, so it never cuts a frame that another thread writes.
- [x] Spawn with the startup executable path, current working directory and inherited stdio; optional unref runs only for no-wait; waited null exits become zero. Preserve spawn/unref/awaited child errors.
- [x] No-wait default child launch errors remain uncaught after the zero return; preserve native code/errno/syscall/path/spawnargs and exit 1.
- [x] Unobserved native Error events retain their constructor/properties; raw JSON events become Node's ERR_UNHANDLED_ERROR with original context.
- [x] Actual successful default spawn runs without injected process hooks, creates another kernel PID and preserves env/cwd/session; deleted environment entries stay deleted.
- [x] The pinned Linux SIGHUP held-turn process regression passes with a private local provider and systemctl stub.

## How it works

- [Module traceability and syscall boundary](../porting/traceability/self-restart.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/self_restart.rs`: one dependency carrier, source dispatch and native process boundaries.
- `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs`: built-in process restarter selects the source exec-first function.
- `crates/pi-coding-agent/src/main_runner.rs`: maps a consumed startup handoff to the restart lifecycle event.
- `crates/pi-coding-agent/src/main_runner/startup_commands.rs`: snapshots `/proc/thread-self/children` at handoff and waits for those PIDs only.
- `crates/pi-coding-agent-storage/src/core/self_restart/native_execve.rs`: supplementary Node POSIX errno/stdio boundary.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/self_restart.rs`: argument/environment and actual process regression fixtures.
- `tests/main_process/part_4.rs`: `restarted_rpc_reaps_a_child_that_already_exited_before_exec` uses a Python launcher and `WNOWAIT` to leave a zombie at Pi startup. `restarted_rpc_reaps_a_runner_that_finishes_after_exec` uses `restart_self`, releases a running job, and checks the next command's exit status.
- `crates/pi-coding-agent/tests/self_restart_exec_env.rs`: explicit-environment exec safety and non-Unicode environment spawn.
- `crates/pi-coding-agent/tests/support/runtime_restart.rs`: constructor-default process restart and isolated systemd command boundary.
- `crates/pi-coding-agent/tests/self_restart_sighup_process.rs`: held-turn continuation, restart after executable replacement, and repeated in-memory SIGHUP.
- `crates/pi-coding-agent/src/main_runner.rs`: restart lifecycle event mapping test.
- `crates/pi-coding-agent-storage/src/core/self_restart.rs` (`process_tests`): real spawn backend failures.

- `crates/pi-coding-agent/tests/self_restart/process.rs::restart_exec_replaces_pid_and_handles_return_and_rejections`: current PID replaces supplied PID; native and raw rejections and the unexpected-return error survive exec.
- `crates/pi-coding-agent/tests/self_restart/process.rs::restart_spawn_only_forwards_no_wait_and_preserves_the_exit_code`: spawn receives the rewritten PID and only the no-wait option; exit receives exact number bits and a returning exit produces the specified error.
- `crates/pi-coding-agent/tests/self_restart/process.rs::restart_spawn_and_exit_callbacks_preserve_rejections`: native and raw rejections survive either callback without an additional exit call after spawn rejection.
- `crates/pi-coding-agent/tests/self_restart/process.rs::restart_exec_and_spawn_preserve_utf16_before_os_projection`: UTF-16 code units, NULs and callback rejections pass through both callbacks unchanged.
- `crates/pi-coding-agent/tests/self_restart/process.rs::restart_environment_keeps_overwrite_positions_and_orders_numeric_keys`: ordered environment entries preserve overwrite positions, numeric key order and launch-owned values.
- `crates/pi-coding-agent/tests/self_restart/process.rs::spawn_child_waits_for_exit_and_preserves_number_bits`: waited null exits yield zero, exact floating-point return bits survive and spawn receives executable/cwd/stdio.
- `crates/pi-coding-agent/tests/self_restart/process.rs::spawn_child_no_wait_calls_optional_unref_and_returns_zero`: unref is optional and called only for immediate return.
- `crates/pi-coding-agent/tests/self_restart/process.rs::spawn_child_preserves_spawn_unref_and_wait_errors`: exact native and raw errors survive all three child callbacks.
- `crates/pi-coding-agent/tests/self_restart/os_boundary.rs::default_exit_checks_integer_bounds_and_converts_to_int32`: private process exit codes and exact RangeError reports cover valid and invalid numbers.
- `crates/pi-coding-agent/tests/self_restart/os_boundary.rs::real_restart_backends_report_nul_arguments_and_environment`: real exec and spawn reject NULs with exact TypeError fields and strings.
- `crates/pi-coding-agent/tests/self_restart/os_boundary.rs::real_restart_backends_report_distinct_oversized_argv_errors`: oversized argv produces the distinct Linux execve and spawn errors.
- `crates/pi-coding-agent/tests/self_restart/stdio.rs::real_exec_inherits_cloexec_stdio_and_restores_flags_on_errors`: private processes prove physical stdio inheritance, full flag restore and partial restore after fcntl failure.
- `crates/pi-coding-agent/tests/self_restart/os_boundary.rs::default_no_wait_spawn_failure_exits_uncaught_after_zero_return`: a real spawn into a non-searchable cwd returns zero and then exits 1 with the exact EACCES fields.
- `crates/pi-coding-agent/tests/self_restart/os_boundary.rs::unobserved_native_and_raw_child_errors_exit_uncaught`: unobserved native errors retain their constructor and data; raw values become ERR_UNHANDLED_ERROR with context.
- `crates/pi-coding-agent/tests/self_restart/stdio.rs::a_restart_writes_the_queued_frames_whole`: a restart with a full pipe and queued frames.
- `crates/pi-coding-agent/tests/self_restart/os_boundary.rs::default_spawn_retains_cwd_session_environment_but_uses_new_pid`: actual default spawn preserves cwd, session data, stdio and retained environment in a new PID without restoring deleted variables.


## Out of scope

- Invalid JavaScript runtime input types excluded by typed Rust APIs; Windows branches remain the recorded platform gap.
- Replacement Node bootstrap re-marks stdio FD_CLOEXEC; native Rust bootstrap does not. Approved runtime-oddity gap, 2026-10-23. Success proves physical inheritance/targets/PID/output; failure restore/fcntl flags remain exact. See [source and proof](../porting/traceability/self-restart.md#native-execve-boundary).
- Old native executable override is removed: frozen public restart functions always select `process.execPath`.
