# Common-pin re-pin: `367d0b41a` → `057ff305b`

VERIFIED (2026-12-02, Git): the [source lock](source-lock.json) selects `057ff305bdd1045932e4fc44924571d1f26bf816`, tree `7c265f84e1f7ab8cb493a092f68c253d40a773ca`. The prepared source checkout is clean. All 2,372 tracked entries match their Git modes and blob hashes (CRLF normalization only for `pi-test.bat` and `pi-test.ps1`). The retired type patch still fails `git apply --check` for both provider files; it was not applied.

## Dependency verification

VERIFIED (source diff and local package manifests): manifests, workspace lock and tracked catalog are byte-identical to the previous pin. The root and three package-local dependency directories resolve inside the prepared checkout. All 24 locked workspace links resolve to their locked targets, all 400 installed non-link package versions match, and the 78 absent entries are optional. `tsx`, `tsgo` and `vitest` resolve to executable files inside the checkout. No source or dependency preparation was necessary.

## Changed product rows

VERIFIED (Git): 23 changed paths: 9 product TypeScript files (8 modified, 1 added), 7 TypeScript tests/helpers, 1 MJS test executable fixture and 6 Markdown documents (4 under `packages/`). The [21 package-path classification](repin-classification.json) includes all package paths; the two other documents are `docs/specs/server-worker-executables.md` and `docs/specs/tool-backgrounding.md`. Only the nine product rows enter the active [matrix](coverage.md).

Audit base: integrated Rust worker selection `f00c7672c35989c7f1276e998bed589b41bbd021`. Its server implementation and settings manager are byte-identical to the worktree's pre-repin `2667eab0c` versions; the latter includes the three previously proven later TS deltas below. Existing native process regressions and trace receipts are identified here, not reported as new test runs.

| Source row (`packages/` prefix) | New behavior and evidence | Status |
|---|---|---|
| `coding-agent/src/cli/server-command.ts` | Exact validated `resumeSessionId` selects map entry for `start_session` and each owned-session restore; fresh starts ignore wire override fields. Rust `handle_start_session` and `reopen_owned_session` do the same, with existing admission and mismatch checks. The mapped startup error still differs; see below. | Partial |
| `coding-agent/src/cli/server-daemon.ts` | Load `server` from global settings, parse map before bind, store map on state, pass state to restore. Rust reads the map from global settings and other server values from merged settings with `project_trusted: false`, no project layer or overrides, so these values agree. Existing real-daemon map rejection and selection tests cover the changed paths. | Done |
| `coding-agent/src/cli/server-launch.ts` | New `spawnRpcWorker`: stock runtime launch unchanged; mapped executable uses `argv0: pi-rpc`; Node POSIX replaces wrapper via `execve` at same PID (no shell fallback); Bun launches directly. Rust uses direct native launch, same successful intent but the failed Node `execve` path differs. Windows remains an approved platform gap. | Partial |
| `coding-agent/src/cli/server-worker.ts` | Exact map lookup, no default CLI prefix for mapped worker, same `--mode rpc` / `--session` / `--name` / `--subagent-of` construction and pipe/cwd/env behavior. Native mapped worker regression checks identity and selection after restart; error response differs. | Partial |
| `coding-agent/src/core/server-settings.ts` (new) | Global `ServerSettings` shape and `parseWorkerExecutables`: absent map empty; non-object rejected; every value must be an absolute string; exact keys and lexical paths, no file checks. Mapped to `load_worker_executables` and generic settings. [Trace](traceability/server-settings.md). | Done |
| `coding-agent/src/core/settings-manager.ts` | Type-only import and replacement of inline server type; no change to merge/load/write or serialization. Native lossless `JsObject` settings already carry the new field; the daemon handles its validation. No new writer or persistence format. | Done |
| `coding-agent/src/core/tools/bash-runner.ts` | Exact published `5ff7bd972` foreground completion re-read, proven and integrated before re-pin. [Receipt proof](traceability/bash.md#foreground-receipt-recheck-5ff7bd972). | Done |
| `tui/src/components/editor-history-search.ts` | Exact published `5a2e829f9` whole-lowercase first match and grapheme-to-original UTF-16 offsets, proven and integrated before re-pin. [Trace](traceability/editor-history-search.md). | Done |
| `tui/src/wrap-ansi.ts` | Exact published `1de45929a` zero-width prefix retention, proven and integrated before re-pin. [Trace](traceability/wrap-ansi.md). | Done |

VERIFIED (inventory): 906 unique rows / 210,732 lines; 874 done, 29 approved gap, 3 partial, 0 todo. Unchanged rows retain base status. No new gap approval.

## Mapped launch discrepancy

VERIFIED (frozen module runtime, Node v26.13.0 under `scripts/test-sandbox.py`): invoked `spawnRpcWorker` and separately `startWorker` plus startup `rpcCommand(..., { untilExit: true })` on three ordinary bad executable paths in a private temporary directory. The mapped Node child has a PID, reports no `ChildProcess` `error` event, exits at code 1, and sends a pending `get_state` failure with the child's `execve` stderr. The paths are (1) absent file, (2) executable plain text without interpreter, (3) present non-executable file. The message content includes:

| Case | Frozen error text within child stderr | Rust `f00c7672c` error text by source audit |
|---|---|---|
| Absent | `Error: ENOENT, No such file or directory '<path>'`; `errno: 2`, `syscall: 'execve'` | `spawn <path> ENOENT` |
| Headerless executable | `Error: ENOEXEC, Exec format error '<path>'`; `errno: 8`, `syscall: 'execve'` | `spawn ENOEXEC` |
| No execute permission | `Error: EACCES, Permission denied '<path>'`; `errno: 13`, `syscall: 'execve'` | `spawn <path> EACCES` |

Rust `start_worker` / `spawn_worker_command` instead return `failed_worker` on `Command::spawn` error. `node_spawn_error_record` uses the `spawn` syscall text; `send_rpc_command` returns it as the first startup response. `registerStartedWorker` / `read_worker_start_state` wrap the failed response in `RPC worker startup failed: <JSON>`, so the difference reaches the `start_session` error and owned-session restore warning. Even excluding V8 stack frames, the message, syscall, exit lifecycle and diagnostic differ. This is not just an approved Node stack or scheduling gap. The native test `daemon_mapped_worker_executables_do_not_retry_with_shell_or_default_launcher` checks rejection, ENOENT containment and no shell marker, not the frozen failure response. The probe did not execute the Rust daemon anew, and no full server wire comparison is claimed.

The successful native identity, global-only exact key selection, fresh/unmapped default, refusal of unknown IDs and no shell retry are covered by `daemon_selects_only_global_exact_worker_executables_on_resume_and_restore`, `daemon_mapped_worker_executables_do_not_retry_with_shell_or_default_launcher`, and the mapped mismatch case in `daemon_restore_rejects_a_worker_reporting_a_different_session_id`. This is not a new bidirectional server wire gate. The open slice needs a real frozen/native mapped-failure response and restore-warning comparison; keep the three dependent rows partial until the discrepancy is resolved or explicitly classified by the user.

## Previously proven TS deltas now in the common pin

VERIFIED (source Git diff and SHA-256): all three module files at `057ff305b` are byte-identical to the exact published deltas below. These are not new standalone locks or unproven ports.

| Published TS commit and module SHA-256 | Integrated Rust and previous evidence |
|---|---|
| `5a2e829f9` history: `e2b94fe903bb946b1552f4f277376934fab0cc313517594d11f88e9da6134943` | `c46ff1aba` merged by `65d4d4cac`; native exact sigma, expanded lowercase and grapheme-offset cases in [history trace](traceability/editor-history-search.md). |
| `1de45929a` wrap: `582eeab6f30dfb9624ab2bf23dbdd3d0cefb79c3a7a6f7e73bec731f06bc039e` | `698354c9d`, `268f0a926` merged by `23eb4dcdc`; native ANSI/link/raw UTF-16 regressions and published-width-one fixture in [wrap trace](traceability/wrap-ansi.md). Protected live oracle at the new pin returned both historical width-one wrap fixtures exactly. Removed their override from `raw_utils.rs` so every result now uses the common oracle. |
| `5ff7bd972` Bash: `85f2ff4b30e80544cdf10e4da858ad739369928407fa42a8825aca98263dc794` | `c74526468` merged by `2667eab0c`; native RED/GREEN real runner race and forced TS/Rust replay for exit, cancellation, timeout and missing receipt in [Bash trace](traceability/bash.md#foreground-receipt-recheck-5ff7bd972). Receipt writer and serialization are unchanged. |

## Infrastructure verification

VERIFIED: protected `oracle/typecheck-reference.mjs check` and `oracle/session-name-reference.mjs` both returned the new source path. All 45 infrastructure tests passed: 14 Node type/reference tests plus 12 RPC-lifecycle/typecheck-report tests, 3 Python inventory tests, 16 Python sandbox tests. The strict no-emit public-index check continues to pass while the invalid fixture still reports TS2322. `scripts/source-inventory.py` passes with the counts above.

VERIFIED at `beb6929d0`: the focused `pi-tui` `suite_core` raw UTF-16 differential passed (192 live Rust/TS comparisons, no stored wrap overrides). Strict Clippy for that target and `cargo fmt --check` passed.

VERIFIED at `a13d9882c`: both server-command and archive-list oracles now initialize the required empty `workerExecutables` map. Protected smoke requests with the common `tsconfig.json` returned `not_found` for an unknown resume ID and an empty successful session list, respectively. These checks are fixture readiness, not mapped-worker wire proof. No workspace acceptance gate, deployment or push is part of this re-pin.
