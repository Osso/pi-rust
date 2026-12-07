# Detached Bash atomic JSON writer

The detached Bash runner writes JSON artifact records atomically. This contract covers only the writer. [Implementation/proofs](../porting/traceability/detached-bash-runner.md).

## What it must do


- [x] Real Bash activation surfaces the writer's original message at the high-level rejection boundary, without reporting activation success.
- [x] Write shared JS JSON bytes plus one LF to `<path>.tmp`, creating with mode 0600 and truncating existing contents; close the write descriptor before proceeding.
- [x] Reopen the temporary file read-only, fsync it and close in finally; then rename to the final path and independently open, fsync and close its directory.
- [x] Preserve Node open/write/fsync/rename/close error messages and temporary/final file states at each failure boundary. A finally-close error overrides an earlier write/fsync error.

## How it works

- [Atomic writer proof matrix](../porting/traceability/detached-bash-runner.md#current-pin-atomic-writer-prerequisite).
- [Shared Node filesystem diagnostics](../porting/traceability/node-fs-errors.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/detached_bash_runner/artifact_io.rs`: write/close, read-open/fsync/close, rename and directory-sync sequence.
- `crates/pi-js-compat/src/node_fs.rs`: existing Node diagnostics; fd-only fsync omits a pathname like fd-only write/close.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bin/bash_runner_lifecycle.rs`: real process activation rejection and foreground/detach/completion histories.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs`: native launch-manifest numeric environment key ordering and activation file handling.
- `crates/pi-coding-agent/tests/differential_bash_atomic_writer.rs::atomic_writer_preserves_exact_bytes_modes_and_fault_boundaries`: exact JSON bytes, permissions, truncation, read-only reopen, sync order, and injected errors with file states.

## Out of scope

External manifest schema reconciliation and other whole-runner branches remain assigned to the parent. No new writer queue, fallback or production fault-injection seam.
