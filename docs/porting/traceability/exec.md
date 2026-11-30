# coding-agent exec traceability

Pinned source: `packages/coding-agent/src/core/exec.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Proof: real process tests in `crates/pi-coding-agent/tests/exec.rs` through `suite_core_2::exec` (11 pass), plus `suite_core_1::child_process` (10 pass). Output chunk timing is scheduling-dependent, so the proof uses concrete process outcomes and captured bytes rather than a stream differential.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `ExecOptions` | Optional abort signal and positive timeout; zero disables the timeout | `ExecOptions`; `ignores_non_positive_timeouts`, abort/timeout tests |
| `ExecResult` | `stdout`, `stderr`, exit `code`, and whether this call sent a signal | `ExecResult`; capture, signal-code, timeout, and abort tests |
| `spawn` with `shell:false`, ignored stdin, piped stdio | Run the requested command in `cwd` | `spawn_exec_child`; `runs_in_the_requested_directory` |
| Spawn error path | Return code 1 and the Node spawn error in `stderr` | `node_spawn_error_message`; `reports_spawn_failures_as_code_one` |
| Abort signal and timeout | Send SIGTERM; set `killed`; ignore non-positive timeouts | `start_terminator`; existing immediate/during-abort and timeout tests |
| SIGKILL escalation | After 5 seconds, send SIGKILL only while `exitCode` and `signalCode` are unset | `kill_after_grace_if_running`; `escalates_timeout_to_sigkill_when_the_child_ignores_sigterm` |
| Exit code | Preserve a numeric exit code; use `128 + signal` for signal exits; use 1 if neither is available | `signal_terminated_exit_code`; tests assert 143 for SIGTERM and 137 for SIGKILL, with external SIGKILL leaving `killed` false |
| `StringDecoder` | Preserve UTF-8 characters split across data chunks; replace invalid or incomplete bytes at stream end | Rust retains captured bytes and decodes after the streams drain; split-write and invalid-byte tests |
| Exit observation during pipe drain | Do not SIGKILL a process that exited while descendants still hold output pipes | Rust-only `wait_for_child_process_with_exit_flag` sets an atomic flag when the child status arrives; existing child-process drain tests remain green |

## Exclusions

- `killed` uses `Arc<AtomicBool>` shared with the terminator task.
- Rust adds a shared exit-notification helper in `pi-coding-agent-base` so the grace timer can observe child exit before inherited pipes finish draining. The existing `wait_for_child_process` behavior is unchanged.

## Discrepancies

- GAP (VERIFIED against frozen source and Rust error handling): if a pipe read fails after partial output, TypeScript retains captured stdout/stderr and uses `error.message` when stderr is empty; Rust's shared wait returns only the read error, so `exec_command` returns an error-only result. This is an approved OS/runtime stream-fault gap.

Bug hunt 2026-11-30: `killProcess` parity: a timeout/abort sets `killed` before signalling, and an already-exited child (pipes still draining from a background writer) is not signalled (Node `proc.kill` is a no-op; Rust also avoided signalling a reaped, possibly reused pid). Rust reported `killed=false` there. Proof: `timeout_during_the_post_exit_pipe_drain_reports_killed`.
