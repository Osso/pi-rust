# Detached Bash atomic JSON writer

The detached Bash runner writes JSON artifact records atomically. This contract covers only the writer. [Implementation/proofs](../porting/traceability/detached-bash-runner.md).

## What it must do


- [x] Real Bash activation surfaces the writer's original message at the high-level rejection boundary, without reporting activation success.

## How it works

- [Atomic writer proof matrix](../porting/traceability/detached-bash-runner.md#current-pin-atomic-writer-prerequisite).
- [Shared Node filesystem diagnostics](../porting/traceability/node-fs-errors.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/detached_bash_runner.rs`: write/close, read-open/fsync/close, rename and directory-sync sequence.
- `crates/pi-js-compat/src/node_fs.rs`: existing Node diagnostics; fd-only fsync omits a pathname like fd-only write/close.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bin/bash_runner_lifecycle.rs`: real process activation rejection and foreground/detach/completion histories.
- `crates/pi-coding-agent/tests/detached_bash_runner.rs`: native launch-manifest numeric environment key ordering and activation file handling.

## Known gaps (current cycle)

- [ ] Write shared JS JSON bytes plus one LF to `<path>.tmp`, creating with mode 0600 and truncating existing contents; close the write descriptor before proceeding — no automated test since the TS oracle removal.
- [ ] Reopen the temporary file read-only, fsync it and close in finally; then rename to the final path and independently open, fsync and close its directory — no automated test since the TS oracle removal.
- [ ] Preserve Node open/write/fsync/rename/close error messages and temporary/final file states at each failure boundary. A finally-close error overrides an earlier write/fsync error — no automated test since the TS oracle removal.

## Out of scope

External manifest schema reconciliation and other whole-runner branches remain assigned to the parent. No new writer queue, fallback or production fault-injection seam.
