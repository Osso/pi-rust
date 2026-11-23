# coding-agent find tool traceability

Frozen baseline `packages/coding-agent/src/core/tools/find.ts` at immutable `4f9e6f8a4`; current re-pin target `258073c32` is mapped below. [Source lock](../source-lock.json). Rust: `core/tools/find.rs`. [Contract](../../specs/find-tool.md).

## Symbol and branch map

| Frozen symbols / branches | Native representation | Behavioral proof |
|---|---|---|
| `findSchema`, `FindToolInput`, `DEFAULT_LIMIT`, `FindToolDetails` | Schema includes `limit.minimum: 1`; normalize with `max(1, floor(limit ?? 1000))` | `limit_schema_requires_a_positive_number`; `differential_find_numbers`:17 custom cases; actual FD numeric argv and output cases; nonfinite wire projection retained |
| `FindOperations`, `defaultFindOperations` placeholder, `FindToolOptions` | Owned `FindOperations`/optional provider; explicit custom glob capability | Exact exists/glob/ignore/pattern/root/limit traces, missing/throw/empty cases; default branch uses real executable fixtures |
| `toPosixPath`, custom absolute/relative mapping | POSIX literal strings; absolute custom results use Node `path.relative`, relative results remain unchanged | `differential_find_paths`:8 frozen paths cover absolute, relative, trailing separator, prefix-collision, backslash and raw UTF-16 cases. Deleted cwd remains an explicit failure-matrix case |
| `createFindToolDefinition` metadata/name/label/approval/description/snippet/parameters | Native definition and contribution/schema authority | Retained common-pin execution/index/wrapper/renderer tests; raw callback behavior below |
| Execute preabort, settle first-winner, listener lifetime, retained producer | Existing shared [observer](../../specs/tool-promise-observer.md), existing source-position inner checks | `differential_find_abort`:5 gated success/rejection/preabort histories; no later glob after aborted exists, but active operations finish |
| Custom exists false/reject, glob reject/empty | IO error carrier retains message/UTF-16 until tool boundary |11-case `differential_find_failures`: missing, ASCII/raw-unit errors, empty-at-zero, deleted ambient cwd; exact operation traces |
| Custom result mapping, normalized `limit + 1` probe, result slice and `count > limit` notice | Shared prefix/path/truncation plus JS number/slice semantics |17 numeric cases compare callback limit, retained output, notice and details; single oversized result and650-result combined byte/entry caps remain in failure matrix |
| `ensureTool("fd", true)`, missing fd | Whole [PATH-only tools manager](tools-manager.md); no config/HOME/install/download path | Frozen missing-PATH case returns exact error; version-success/exec-disappearance fixture proves no alternate retry/fallback |
| Git ancestor walk, `.git` exclusion, optional `--no-require-git`, `--max-results limit+1`, rooted `--full-path` patterns, lowercase `--ignore-case`, leading `./` removal, `--` separator | Real fd argv with raw `JsString` until native validation/encoding; abort is checked after the async git walk |46 actual process cases compare argv and output, including escaped roots with glob metacharacters; real-fd `.git`, nested-root and flag-pattern controls. Old-only Windows pattern rewrite remains excluded |
| Spawn error event / synchronous argument throw | Shared Node validator before encoding; native spawn formatter after syscall | Raw NUL+surrogate args[7] diagnostic; actual version-success/exec-ENOENT race in failure matrix |
| stdout readline, stderr per-data conversion, child close, nonzero/no-output vs nonzero/output, terminal-CR removal | Existing two readers share [LineBuffer](../../specs/node-readline.md); EOF-driven capture, concurrent process wait, per-read stderr repair; preserve filename spaces |46-case `differential_find_process`: numeric/pattern argv, CR/LF/CRLF, whitespace, BOM/U+0085, malformed stdout/stderr, quiet errors, nonzero output, null exit code, inherited late descendant pipe output; full argv/results/errors |
| FD `path.relative` output, platform separator restoration, empty normalized output; result slicing before byte/entry truncation | Shared Node path logic plus FD-only trailing-separator restoration and shared head truncation | Actual process relative/prefix/backslash/blank-line/space cases; exact-limit and overflow cases; oversized line and650-line FD byte/entry notices |
| `stopChild`, abort after stdio EOF, close-time aborted check; abort after git discovery | One SIGTERM through the child's process-lifetime wait; drain/reap existing readers. After the async git walk, abort prevents starting fd. Existing SIGTERM helper remains shared with grep | `differential_find_child_abort`:2 real handler-marker cases with stdio open/closed; held-git-IO history proves abort rejects without starting a child |
| `formatFindCall`, `formatFindResult`, render callbacks | Exact text/numeric truthiness/hints; existing strict Text setter shared with ls; fallible native HandlerError |19 frozen frames: reuse, invalid/empty/raw paths, zero/NaN/infinities/fractions, collapsed/expanded, images, combined warnings, wrong Container TypeErrors and subsequent state reuse |
| `createFindTool` | Shared result-cap wrapper | Retained common-pin wrapped execution/index proof; no new cap or alternate path |

## Source discrepancies intentionally preserved

- The 258073c32 source removes the old custom string-prefix projection: absolute custom paths use `path.relative(searchPath, path)`, while relative custom paths stay unchanged. fd output also uses `path.relative`; the 8-case frozen path differential proves prefix-collision, relative-path and trailing-separator behavior.
- The 258073c32 source checks `signal.aborted` after the async `.git` lookup. A held-filesystem-access differential proves the observer rejects and fd does not start after the lookup settles; no production hook or timer-order guess.

## Explicit exclusions and gaps

| Status | Case | Classification |
|---|---|---|
| gap | Windows path.sep/win32 paths and signal behavior | Approved Windows-platform gap2026-10-22; exact current cycle covers POSIX. Old-only pattern rewriting is deleted rather than retained as compatibility. |
| gap | Native byte-read partition versus Node data-event chunks; implicit readline elapsed-time CRLF window | Approved native-runtime/timer-interleaving policy2026-10-23. Stderr still decodes each native chunk as frozen does each event; no Node chunk-size/timer emulation. Byte-level CR/LF/CRLF/UTF-8 semantics stay shared/exact. |
| shared runtime policy | Node process.cwd cache oddities / implicit spawnSync version maxBuffer | [Cwd authority](process-cwd.md) / [tools-manager gap](tools-manager.md); do not duplicate emulation here. |
| excluded | Invalid JavaScript runtime input types and malformed required typed metadata | Approved typed native API domain. Raw UTF-16 strings and valid binary64 numbers are not excluded. Incompatible prior UI components remain valid context values and are explicitly tested as errors. |
| approved ownership | Mutation through JS returned references | Owned values per2026-10-22 approval; built-in Text component identity reuse explicitly preserved. |

Native stderr byte-reader body now lives unchanged in `utils::child_process::read_utf8_chunks`, shared with grep; existing FD42 actual-process regression remains GREEN (`grep-protocol-green.log`). No capture lifetime/parser/callback policy changed by that move.

## Current re-pin status

The 258073c32 re-pin is complete. RED fixtures are in `4690b6fef`; implementation is in `aa1629538`; readability splits are in `6639757a6` and `a6e0ef14c`. Current-pin proofs pass: 17 numeric cases, 8 path cases, 46 actual-process cases, 11 failure/cap cases, 5 custom-abort histories, 2 real-child abort histories, and 6 `find_tool` tests. Touched-crate Clippy, `cargo fmt --all -- --check`, source inventory (846 rows; done418, gap23, partial1, todo404), and `git diff --check a2c31316b HEAD` pass. `rust-code-analysis-cli` is unavailable; manual changed-line readability audit found no violations.

## RED → GREEN proof ledger

Artifacts: `/tmp/pi-rust-repin-core-tools/`; `ledger.md` records commands/revisions and invalidation scope.

- Numeric: `find-numbers-red.log` → `find-numbers-green-1.log` (17 frozen custom cases +ordinary4).
- Paths: `find-paths-red.log` → `find-paths-green.log` (8 frozen cases, numeric17, ordinary4, lossless-session18;24 tests GREEN).
- Process/readline: `find-process-red-2.log` / `find-process-red-3.log` → `find-process-green-2.log`; expanded42-case final scope GREEN in `find-process-final-42.log`. Shared file/FIFO3 and bytechunk2 GREEN; shared dependency clippy passes; workspace all-target0/0 at1de72606.
- Abort: `find-abort-red.log` → `find-abort-green.log`; `find-child-abort-red-2.log` → `find-child-abort-green.log`. Late-git ordering GREEN in `find-child-late-ordering-2.log`.
- Rendering: `find-render-red.log` → `find-render-green.log` (find16+LS16+raw-path12);19-frame error-branding follow-up GREEN in `find-render-branding-green-2.log`.

Remaining11-case failure matrix GREEN in `find-failures-first-2.log` and `find-failures-final-green.log`; actual missing/spawn failures, raw messages, empty results, deleted cwd and combined caps covered. No remaining module branch gap beyond classified exclusions above. Final merged code after2b977df8: `find-closure-check.jsonl/.stderr` package all-target0 errors/0 warnings. `find-closure-clippy.*` has zero find/ls/new-setter findings; old render-utils hyperlink borrow and package-global536 lib/581 lib-test findings remain parent-owned, so no package-wide clippy-pass/ready claim. Ten new find/tools-manager/RTK IO oracle fixtures pass the pinned strict no-emit compiler through the protected canonical config builder (`find-oracle-types-green.log`), without changing frozen bytes/compiler options or suppressing diagnostics. Source-lib ES2024 Promise.withResolvers type errors were removed with one ordinary synchronous Promise gate helper; gated runtime histories remain GREEN3/0 (`find-gate-fixture-types-runtime.log`).
