# coding-agent bash-executor traceability

Frozen `packages/coding-agent/src/core/bash-executor.ts` at `258073c32`; whole module. Native `crates/pi-coding-agent-tools/src/core/bash_executor.rs`. [Contract/checkpoint](../../specs/bash-tool.md), [Bash integration](bash.md). Current-pin acceptance replaces the old `532f7d12` map; historical logs remain in the lane ledger.

Accumulator prerequisite follow-up replaces raw error-reporting threads with the shared claimable native-error slot and a task that first yields on the captured owning Tokio runtime. Retained callbacks reuse that handle even outside its entered scope; no queue or framework. Original native error identity and unhandled classification remain unchanged. Focused spill19 revalidation GREEN in `accumulator-deferred-retained.log`; unchanged byte/error assertions retained.

| Exact source symbol/branch | Native representation | Current proof |
|---|---|---|
| `BashExecutorOptions.onChunk`, `signal` | Optional fallible native chunk callback and shared reason-bearing signal | `differential_bash_hook_chunk_errors`: ASCII/D800 callback rejection, abort during callback; executor6 covers absent callback; stream16 passes the pinned chunk-boundary cases |
| `BashResult.output/exitCode/cancelled/truncated/fullOutputPath` | Native text/path, optional binary64 exit, booleans | Direct source numeric10 preserves NaN/infinities/-0 before JSON projection; result/RPC/session bytes audited in [Bash trace](bash.md#binary64-exit-code-byte-audit) |
| `executeBashWithOperations` forwards command/cwd/signal only | Shared BashOperations; env/timeout/detach absent | Stream10 and lossless raw command/cwd/path tests |
| `onData`, `flushOutput`, `appendText`: streaming TextDecoder, ANSI splitting, sanitization, and CR removal | Shared incremental UTF-8 decoder; `pending_ansi` uses the bounded helper in [ANSI trace](ansi.md); empty sanitized text is not stored or sent to `onChunk` | Stream16 passes split CSI/OSC, incomplete UTF-8, long unfinished ANSI, ANSI-only chunks, and large-then-short output. Native `finish` flushes the decoder and pending ANSI text before building the result. |
| `outputChunks`, UTF16 `outputBytes`, rolling limit | Native `JsString` chunks/counts; drop the oldest only while the remaining text still covers `DEFAULT_MAX_BYTES * 2` | Stream16 passes the oversized-then-short tail; Spill19 hashes complete result/callback/file bytes, including three large chunks and multibyte text. |
| `ensureTempFile`: threshold uses raw bytes; replay sanitized prior chunks; line-only truncation also persists; `finished(tempFileStream.end())` waits for completion | One native file/path state, shared POSIX tmpdir, eight random bytes; synchronous writes and close complete before the result returns | Spill19: raw-NUL empty file, byte/line-only thresholds, full replay, permissions, random basename shape, TMPDIR/TMP/TEMP mutations; helper Node11 |
| onChunk after buffer/file updates; synchronous reentry | Release collector lock before callback; return existing CallbackError | Valid reentry deadlock RED→GREEN in spill19; hook/chunk5 and raw-D800 callback-after-spill full-file case |
| Success/cancelled result; ordinary error; aborted catch | Flush pending output, await native file close, then read the abort signal before setting `cancelled`/`exitCode` | Executor6, stream16, final-flush callback-abort test, and ordinary error/abort histories pass. |
| Temp-file open/write/close failures; late writes after end | A spill failure preserves the rolling in-memory tail, marks `SpillFile::Failed`, and omits `fullOutputPath`; a late error cannot change a result already returned | VERIFIED (2026-11-26): the 19-history `executor_spill_lifetime_environment_and_reentrant_callbacks_match_frozen` differential passes 1/1 at `/tmp/pi-rust-repin3/core-modes/bash-spill-d029-877f57838.log`; it checks no path for open/write/close failures and compares late-write results. |
| Simultaneous write EIO/close EBADF | Both mark the spill as failed; the executor does not expose a spill path or file error | VERIFIED (2026-11-26): case 17 in the same differential passes with a truncated result and no returned path. |

The pinned Node 26 close-failure oracle injects an error through `WriteStream._destroy`: Node's stream close path bypasses the fixture's LD_PRELOAD `close`/`uv_fs_close` hooks. The Rust child keeps the existing syscall fault injection. Retire the oracle hook if a deterministic source-side close-error seam becomes available.

## Proof lineage

- Actual spill RED8: `bash-executor-spill-red-5.log`. Later valid RED6: `bash-executor-spill-red-6.log`; initial close fixtures and async file-observation race are explicitly invalid, not acceptance evidence.
- Re-pin delta proof: `suite_interactive ansi::` passes 6 tests; stream16 passes 2 tests, direct Bash executor passes 7 tests, and Spill19 passes 1 isolated integration test. VERIFIED (2026-11-26): the e731 executor failure behavior passes the 19-history spill differential at `/tmp/pi-rust-repin3/core-modes/bash-spill-d029-877f57838.log`.
- `cargo clippy -p pi-coding-agent-base -p pi-coding-agent-tools -p pi-coding-agent --all-targets -- -D warnings`: PASS.
- `5aeea396`: first GREEN17; `f1040d8f`: fallible callback and18th full-file history; `76cade0a`: combined-fault19th history. Direct numeric and stream suites retain their separately recorded scope.
- Native chunk callback errors retain exact UTF16 through the approved message-only ToolError boundary; unhandled IO events retain original Node error records through shared uncaught authority. No panic carrier, writer queue, fallback or production fault seam.
- Final code/proof revision and warning-free workspace check are linked from the [Bash module checkpoint](bash.md). `/tmp/pi-rust-repin-core-tools/ledger.md` records commands, exact revisions and invalidation scope.

## Explicit policy boundaries

Native file IO stays synchronous. Temp-file open/write/close failures are contained as `SpillFile::Failed`; the executor keeps the tail, omits `fullOutputPath`, and does not defer a spill error to the uncaught boundary. VERIFIED (2026-11-26): the 19-history differential passes 1/1. Independent-producer/event timing follows the approved Node-runtime-oddity policy, not an identical-scheduling claim. Node streams' default file mode follows umask; compared modes match. Typed APIs exclude invalid JavaScript runtime input types.
