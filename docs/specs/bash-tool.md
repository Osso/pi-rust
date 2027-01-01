# Bash tool

The Bash tool executes shell commands and can detach running jobs. [Module map](../porting/traceability/bash.md).

On [Windows workers](server.md#native-windows-spoke-2026-12-12), local Git Bash calls stay in the foreground, including in persisted sessions. The detached runner requirements below apply to Unix.

Persisted Bash calls on aso follow the shared [Pi firewall diagnostic contract](agent-session-detached-tools.md#pi-firewall-diagnostics-on-aso-req-5cdab53c).

## What it must do

- [x] An optional remote server `host` and `cwd` route the original command and timeout through the hub, before local command or process setup. Omitted/local host keeps local shell behavior; direct remote use requires an extension context.
- [x] Preserve truthy command-prefix behavior, pass the spawn hook's command/cwd/env to both execution paths, and inherit ordinary `PI_*` environment values.
- [x] Child shells set `PI_SESSION_ID` to the current Pi session ID and `PI_TOOL` to `bash` for the tool or `user_bash` for `!` and `!!`, including inside bwrap. These values override inherited values. They are for display only, not a security boundary (`bash_tool_exports_current_session_context`, `user_bash_exports_current_session_context`).
- [x] Preserve custom-operation timeout values, initial/stream/final updates, split timeout error mapping, detached status text and truthy optional log paths. Custom exit codes retain the full declared binary64 domain through the tool/executor/session/UI carriers, with JS number status spelling. A null custom-operation exit code fails with `Command terminated without an exit code`.
- [x] Map local signal termination to `128 + signal`; when background writers keep pipes open after the shell exits, timeout errors include the shell code and its one-decimal exit time. Preserve plain timeout text when the shell is still running.
- [x] Preserve absent environments for standalone custom executors; local operations resolve shell defaults only when env is absent. Tool-hook environments remain explicitly supplied. Executor streaming strips the initial UTF-8 BOM (including split prefixes), preserves later BOMs, and never flushes incomplete trailing bytes, matching frozen TextDecoder calls. The accumulator and executor use one shared decoder; per-read Buffer text decoding remains distinct.
- [x] Local shell output uses the shared rearmed post-exit idle-grace wait, not fixed-duration reader joins. Detached output remains drained without callbacks; durable files poll every 1000ms, so short foreground artifact-backed commands can return no streamed output (frozen behavior). Open/spawn/argv diagnostics use shared Node authorities.
- [x] (QA r152, 2026-12-11) When a caller supplies `BashDetachOptions.artifacts` to local operations, the timer and detach polls read only the bytes after the last forwarded offset. Each poll sends its new bytes in one callback, or none for an empty read. Tests: `poll_durable_output_reads_only_bytes_after_the_forwarded_offset`, `durable_output_flushes_new_bytes_at_detach`.
- [x] Source-optional adopt callback receives native child PID, original command/cwd, shared exit completion, detach timestamp and cancellable timeout ownership. Foreground exit remains in the race while adoption awaits it. If handoff fails while the command still runs, stop and reap the unclaimed process before cleaning foreground artifacts. Return the original rejection unless cleanup itself fails (`bash_adopt::rejected_adoption_reaps_the_unclaimed_process_before_returning_the_error`, 2026-12-12). Preserve frozen's omitted artifacts field in the adoption payload as a source discrepancy.
- [x] Streaming pipe read errors and durable timer read failures reach the shared uncaught authority with original Node name/message/code/errno/syscall/path. A detach poll invoked inside pre-aborted Promise setup rejects; a later detach-event poll throw remains uncaught. Shared bounded-capture error behavior is unchanged.
- [x] Runner launch/manifest timeout milliseconds preserve finite binary64 fractions and existing TS integer bytes/checksums. Runtime adds signed milliseconds to the shared JS wall clock; negative manifest values expire immediately, never abs() into a future delay.
- [x] A `timeout` that is not a positive finite number (0, negative, NaN, infinity) fails with `Invalid timeout: must be a positive number of seconds`; the `timeout` parameter description states that it must be positive (QA r146 EEE F3, `bash_tool::part_1::rejects_invalid_timeouts`; harness env: `harness_env::part_2::returns_non_zero_exit_codes_and_timeout_errors`).
- [x] Detached timeout and mailbox cancellation send SIGTERM, then SIGKILL after one second; foreground cancellation kills the payload process group immediately.
- [x] After a timeout, if the payload leader exits on SIGTERM while a same-group child remains, wait until the process group exits after the one-second SIGKILL escalation.
- [x] If a payload exits while activation registration is in progress, publish foreground completion and wait for the live activation intent before finalizing the detached job.
- [x] Reject non-object activation/manifest JSON, malformed required activation fields, missing required manifest fields, and an invalid manifest checksum before the payload starts.
- [x] Foreground completion files are external JSON ingress, not typed custom-operation input: preserve raw exit-code values, nullish defaults and JS truthiness. Read/JSON failures retain Node messages; file text uses Node UTF-8 repair and JS trim.
- [x] If the first foreground completion read yields no valid receipt and the runner is still alive, keep polling. After observing runner exit, read the receipt once more. A valid receipt drains remaining output (none after a foreground abort) before reporting timeout, cancellation, or exit status, in that order. Without a valid receipt, report the runner error first, then cancellation, then the missing-result error. See [the `5ff7bd972` race proof](../porting/traceability/bash.md#foreground-receipt-recheck-5ff7bd972).
- [x] Runner detach activates synchronously before reporting success and protects the detached runner from immediate foreground abort. Advance the output offset before `onData` and drain completion output before settling, so reentrant detach does not duplicate or drop the chunk written just before completion. Update throttle records its timestamp before invoking callbacks.
- [x] Foreground cancellation stops the payload process group, including a process that ignores SIGTERM. The runner's timeout path keeps its separate SIGTERM-then-SIGKILL escalation.
- [x] When interactive mode exits 129 without disposing its runtime (closed terminal, dead-terminal error), it first creates the cancellation marker of every foreground runner-owned command still observed, so the runner kills the payload group instead of leaving it running (QA r84: `sleep 600` outlived a tmux kill-pane). Test: `interactive_crash::controlling_terminal_hangup_stops_a_running_foreground_bash_command`.
- [x] Durable output descriptors close immediately around spawn preparation, before child observation/tracking. A close failure rejects and overrides a simultaneous spawn-validation failure, preserving source finally semantics.
- [x] On POSIX, a shell name with a literal backslash but no `/` uses `PATH` lookup. If that name exists in both the working directory and a directory on `PATH`, the `PATH` copy wins when the working directory is not on `PATH`.
- [x] Stdin-transport writes remain asynchronous under backpressure. Timeout and abort must each stop the process group before it can emit delayed output, even if the shell reads one line and then leaves stdin open without reading more. Stdin pipe errors remain ignored.
- [x] Local foreground artifact cleanup follows frozen recursive-force removal for files/directories and ignores absent/non-directory-parent paths; invalid paths reject instead of silently succeeding. Cleanup rejection takes precedence over timeout/spawn errors. Async spawn errors enter cleanup; synchronous spawn/argument failures do not.
- [x] A callback-triggered abort follows the executor's cancelled-result branch. Existing hooks remain optional.
- [x] Polling a runner-owned output file reads only the bytes after the forwarded offset, so memory and I/O per poll follow the new output, not the file size (QA r69: a 600 MB output peaked at 1.6 GiB; `runner_owned::output_polling_tests::polling_reads_only_bytes_after_the_forwarded_offset`).
- [x] Each poll reads and forwards at most 1 MiB of runner-owned output (`BASH_RUNNER_OUTPUT_CHUNK_BYTES`) and continues without sleeping while a backlog remains, so peak memory does not follow a fast producer's backlog. Between chunks the observer yields to the runtime and checks for abort; after an abort it stops forwarding, and the result is the aborted result even if the payload finished meanwhile. The full-output file and the truncated tail of a normal run are unchanged (QA r146 EEE F1/F2: a 600 MB burst peaked at 1.8 GiB; a 1.5 GB burst took 5.5 s to abort, and a 2 GB burst finished as a success after abort). Tests: `bash-runner-output-burst` (`tests/bin/bash_runner_output_burst.rs`): `burst_backlog_keeps_peak_memory_bounded`, `abort_during_a_burst_returns_promptly_and_stops_the_payload`, `large_output_keeps_the_full_output_file_and_tail`.
- [x] (QA r151, 2026-12-11) A restored Bash call reads a finished log in bounded pieces. After the initial update, it publishes the tail once, not each piece as live progress. The full-output file keeps every byte. The detached runner computes the log's SHA-256 and byte count with bounded memory. Test: `detached_bash_runner::part_3::terminal_input_and_restored_bash_stream_a_96_mib_log`.
- [x] Executor callbacks run outside collector locks, including synchronous onData reentry. Spill files retain complete sanitized bytes through rolling-buffer truncation, byte/line thresholds and ordinary-operation errors.

- [x] Bash tool accumulator spill errors keep the truncated tail, omit `fullOutputPath`, and render `Could not save the full output: <error>` in the notice.
- [x] Complete local process, timeout/abort/stdio/durable-output/adoption and runner-owned restore/detach behavior with exact error/callback boundaries and native UTF-16. A truncated blank-only result returns that line instead of the empty-output marker. For an overlong retained line followed by blanks, show its byte-limited suffix and blank tail; use the first retained line number and omit the line-size estimate when the retained last-line byte count does not describe the clipped line.
- [x] Render elapsed durations with JavaScript `toFixed(1)`. Do not append Bash-local `Elapsed` or `Took` labels or mutate `endedAt`; the shared tool card renders one elapsed duration and completion clock, with the one-second partial-render invalidation interval.

- [x] Present environment maps retain declared string-or-undefined values for hooks/custom operations. Local spawn and detached JSON omit undefined entries; absent env, empty env and undefined properties remain distinct before those boundaries.
- [x] Preserve stdout/stderr identity for local stream decoding. A UTF-8 character may span writes on one pipe with ASCII on the other; each pipe keeps its own incomplete suffix and flushes it on detach or completion.
  Limit: runner-owned (saved-session) commands write both streams to one durable output file, as `cmd >file 2>&1` would. Bytes interleave there, so a UTF-8 character that the other stream splits decodes as replacement characters. Separating the streams would change the durable output format.
- [x] A static background lifecycle needs no resolver callback. Restored terminal jobs stream an existing labeled output file or propagate its read error; timeout status spells absent timeout as `undefined`.
- [x] Initial onUpdate runs before registering the detach handle; its synchronous registry observation cannot detach an unregistered call.
- [x] Spawn-hook and executor onChunk failures reject at their synchronous boundaries with exact UTF-16 messages.
- [x] Synchronous custom-operation onData → onUpdate failures reject execution with exact UTF-16 errors; actual stream/timer callback failures remain uncaught.
- [x] After a temp-file spill open/write/close failure, preserve the in-memory truncated tail, return no full-output path, and do not report a process-level uncaught spill error. A failure after the result returns cannot change that result. Close temp files on success, cancellation and ordinary rejection.
- [x] Treat empty full-output paths as absent for footer removal and warnings.
- [x] Reuse call/result components across frames; incompatible prior components preserve native TypeError identity, including recovery on subsequent valid frames.
- [x] Partial result rendering starts one per-state one-second invalidation interval on the existing owner executor; final/error results cancel it. Restarted intervals have distinct cancellation lifetimes, so queued stale ticks cannot invalidate. Generic UI elapsed text remains unchanged.
- [x] Preserve finite fractional launch/manifest timeout milliseconds and existing manifest bytes/checksums.
- [x] (QA r138 F1) Under read-only and workspace-write a bash call can move to the background; its detached runner runs the payload inside bwrap with the call's profile.

## How it works

- [Traceability and retained/retired proof inventory](../porting/traceability/bash.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/bash.rs`: definition and execution; `bash/output.rs`: streaming callback, throttled updates and result formatting; `bash/local_exec.rs`, `bash/runner_owned.rs` and `bash/render.rs`: local and runner adapters and renderers.
- `crates/pi-coding-agent-tools/src/core/bash_executor.rs`: sanitized streaming, spill/error/cancellation result.
- [Output accumulator](../porting/traceability/output-accumulator.md): default accumulator behavior consumed by bash; configurable API is separately scoped.
- [Child process](../porting/traceability/child-process.md): shared capture, callbacks, error and deferred spawn boundaries.
- [Atomic writer](bash-atomic-writer.md): cleared detached activation/manifest persistence prerequisite.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bash_core.rs::bash_truncation_notice_reports_an_ended_long_line_size` — native truncation notice.
- `crates/pi-coding-agent/tests/lossless_bash.rs` — native spawn-hook and custom-operation command/cwd/environment units.
- `crates/pi-coding-agent/tests/agent_session.rs::bash_exit_numbers_use_js_spelling_in_session_jsonl_and_rpc_bytes` — persisted and RPC exit number formatting.
- `crates/pi-coding-agent/tests/interactive_components_c.rs` — native Bash completion, cancelled and elapsed display.
- `crates/pi-coding-agent/tests/bash_tool.rs`: local signal exit, #11613 timeout detail, overlong-line/blank-tail output, conditional partial-line notice, and spill-open failure recovery.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs`: direct Bash rendering leaves duration state to the shared card; rebuilt Bash cards show one shared duration in both expansion states.
- `crates/pi-coding-agent/tests/bash_tool_detach.rs`: retained real shell spawn-hook behavior.
- `crates/pi-coding-agent/tests/bash_executor.rs`: native sanitation, callbacks, output spill, process exit and cancellation.
- `crates/pi-coding-agent/tests/bash_executor_stream.rs::abort_from_final_flush_callback_is_reflected_in_result`: native callback-triggered cancellation.
- `cargo test -j4 -p pi-coding-agent --test bash-runner-lifecycle`: test-only harness=false target runs native tool, lifecycle, coordinator and runner processes; histories cover normal/nonzero/timeout/abort, raw completion ingress and filesystem failures, synchronous detach, completed-call refusal and immediate post-detach abort, including activation intent during registration.
- Durable descriptor-close EBADF remains an approved OS-fault test-boundary gap; see [Bash traceability](../porting/traceability/bash.md#durable-descriptor-close-and-precedence).
- `cargo test -p pi-coding-agent --test bash-runner-output-burst`: test-only harness=false target with real runner processes; a 400 MB backlog grows observer peak RSS by less than 64 MiB, an abort during a 1.5 GB burst returns `Command aborted` within 1.5 s and stops the payload, and a 50 MB output keeps a byte-identical full-output file and its tail (QA r146 EEE F1/F2).
- `crates/pi-coding-agent/tests/bash_stdin.rs`: successful stdin transport.
- `crates/pi-coding-agent/tests/bash_stdin_lifetime.rs`: native isolated-child cases for POSIX literal-backslash shell lookup (`PATH` wins over the working-directory copy) and blocked legacy stdin transport (the shim reads one line, holds stdin open, and must stop before delayed output on timeout and on abort).
- `crates/pi-coding-agent/tests/bash_hook_chunk_errors.rs::native_lifecycle_getter_rejects_before_updates_or_execution`: native failure before update or execution.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs::foreground_cancellation_marker_kills_the_payload_group`: real runner and TERM-resistant payload prove the foreground cancellation marker stops the process group with SIGKILL before timeout.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs::waits_for_surviving_child_after_payload_leader_exits_on_sigterm`: a same-group child survives the shell leader's SIGTERM; the runner waits through grace escalation.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs::negative_manifest_timeout_expires_before_the_payload_can_complete`: native signed-deadline expiry.
- `crates/pi-coding-agent/tests/bash_adopt.rs::adoption_started_before_exit_keeps_running_after_the_foreground_exit_wins`: native exit/adoption race.
- `crates/pi-coding-agent/tests/bin/bwrap_detached_lifecycle.rs::sandboxed_bash_detaches_and_keeps_its_profile` — (QA r138 F1) read-only and workspace-write calls auto-detach under real bwrap; the background payload cannot write outside the workspace, and only workspace-write writes inside it.
- `crates/pi-coding-agent/tests/lossless_bash.rs::bash_gap_undefined_environment_is_distinct_from_missing_and_empty` — hooks/custom operations keep undefined and UTF-16 string values as distinct entries.
- `crates/pi-coding-agent/tests/bash_tool.rs::bash_gap_local_spawn_omits_undefined_environment_properties` — absent, empty, undefined and empty-string environments produce different child outputs.
- `crates/pi-coding-agent/tests/bin/bash_runner_lifecycle.rs::bash_gap_tool_launch_omits_undefined_env` — a real runner payload does not get the undefined environment entry and gets the kept one.
- `crates/pi-coding-agent/tests/bash_tool.rs::bash_gap_local_streams_keep_independent_utf8_suffixes` — split UTF-8 on stdout survives intervening stderr text; trailing incomplete stderr flushes on completion.
- `crates/pi-coding-agent/tests/bash_tool.rs::bash_gap_detach_flushes_each_pending_utf8_suffix_before_disabling_callbacks` — detachment flushes both pending byte suffixes and ignores subsequent output.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs::bash_gap_static_lifecycle_replays_terminal_output_and_errors` — completed, failed, aborted and timeout records replay labeled output; a directory read produces EISDIR.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs::bash_gap_initial_update_cannot_detach_unregistered_call` — initial update observes no running call; execution observes registration and a non-aborted detach signal.
- `crates/pi-coding-agent/tests/bash_hook_chunk_errors.rs::bash_gap_spawn_hook_failure_preserves_utf16_before_execution` — a lone surrogate in the hook error survives rejection before updates or execution.
- `crates/pi-coding-agent/tests/bash_executor_stream.rs::bash_gap_executor_chunk_failure_preserves_utf16_and_stops_execution` — a synchronous chunk callback failure retains its lone surrogate and stops additional chunks.
- `crates/pi-coding-agent/tests/bash_hook_chunk_errors.rs::bash_gap_synchronous_data_update_failure_rejects_with_exact_utf16` — custom onData failure rejects rather than advancing execution.
- `crates/pi-coding-agent/tests/bash_hook_chunk_errors.rs::bash_gap_async_stream_and_timer_callback_errors_remain_uncaught` — isolated stream and timer errors reach the process crash handler with exact UTF-16.
- `crates/pi-coding-agent/tests/bash_uncaught.rs` — a write-only output file makes an initial detach return `EACCES`. Removing the output file before a timer or later detach poll sends `ENOENT` to the process crash handler.
- `crates/pi-coding-agent/tests/bash_executor.rs::bash_gap_executor_spill_faults_return_exact_tail_without_path` — missing-directory open failure and injected write/close errors preserve the exact tail and suppress the full-output path without process failure.
- `crates/pi-coding-agent/tests/bash_executor.rs::bash_gap_executor_spill_descriptors_close_on_every_settlement` — real spill descriptors close on success, cancellation and rejection; a retained callback cannot alter the closed artifact or returned result.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::bash_gap_empty_full_output_path_keeps_footer_without_path_warning` — empty paths preserve footer text but omit the path warning.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::bash_gap_call_component_reuse_and_type_error_recovery` — call rendering retains identity, produces a native TypeError for incompatible input, and recovers on the next frame.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::bash_gap_result_component_reuse_and_type_error_recovery` — result rendering retains identity, produces a native TypeError for incompatible input, and recovers on the next frame.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::bash_gap_partial_render_interval_is_owner_bound_and_cancellable` — one interval on the renderer owner, cancellation on final/error, restart and stale-tick rejection.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs::bash_gap_manifest_preserves_fractional_and_integer_timeout_bytes` — exact persisted JSON bytes and literal checksums for 1, 1.25 and -1.25 milliseconds.
Historical suites not linked in the current matrix are not promoted into acceptance evidence.

## Known gaps (current cycle)

- [x] [Child envp ordering](../porting/traceability/child-process.md#accepted-runtime-gap-child-envp-order) is an accepted runtime gap (user decision 2026-10-24): native std Command sorts envp. No replacement spawn backend or change to pre-spawn validation order.
- [x] Package-wide lint: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` passes (2026-12-04) and the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.


## Out of scope

Unrelated lanes, network/deployment, unapproved semantic deviations and new emulation of Node/V8/libuv runtime oddities. Valid binary64 values, arbitrary human text and external process/file JSON are not typed-core exclusions.
