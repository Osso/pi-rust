# coding-agent bash-executor traceability

Frozen `packages/coding-agent/src/core/bash-executor.ts` at `258073c32`; whole module. Native `crates/pi-coding-agent-tools/src/core/bash_executor.rs`. [Contract/checkpoint](../../specs/bash-tool.md), [Bash integration](bash.md). Current-pin acceptance replaces the old `532f7d12` map; historical logs remain in the lane ledger.

Accumulator prerequisite follow-up replaces raw error-reporting threads with the shared claimable native-error slot and a task that first yields on the captured owning Tokio runtime. Retained callbacks reuse that handle even outside its entered scope; no queue or framework. Original native error identity and unhandled classification remain unchanged. Focused spill19 revalidation GREEN in `accumulator-deferred-retained.log`; unchanged byte/error assertions retained.

| Exact source symbol/branch | Native representation | Current proof |
|---|---|---|
| `BashExecutorOptions.onChunk`, `signal` | Optional fallible native chunk callback and shared reason-bearing signal | `differential_bash_hook_chunk_errors`: ASCII/D800 callback rejection, abort during callback; executor6 covers absent callback; stream16 fixtures include new chunk boundaries; post-change run pending |
| `BashResult.output/exitCode/cancelled/truncated/fullOutputPath` | Native text/path, optional binary64 exit, booleans | Direct source numeric10 preserves NaN/infinities/-0 before JSON projection; result/RPC/session bytes audited in [Bash trace](bash.md#binary64-exit-code-byte-audit) |
| `executeBashWithOperations` forwards command/cwd/signal only | Shared BashOperations; env/timeout/detach absent | Stream10 and lossless raw command/cwd/path tests |
| `onData`, `flushOutput`, `appendText`: streaming TextDecoder, ANSI splitting, sanitization, and CR removal | Shared incremental UTF-8 decoder; `pending_ansi` uses the bounded helper in [ANSI trace](ansi.md); empty sanitized text is not stored or sent to `onChunk` | Stream16 fixtures cover split CSI/OSC, incomplete UTF-8, long unfinished ANSI, ANSI-only chunks, and large-then-short output. Native `finish` flushes the decoder and pending ANSI text before building the result; post-change run pending. |
| `outputChunks`, UTF16 `outputBytes`, rolling limit | Native `JsString` chunks/counts; drop the oldest only while the remaining text still covers `DEFAULT_MAX_BYTES * 2` | Stream16 fixture covers one oversized chunk followed by a short tail; Spill19 hashes complete result/callback/file bytes, including three large chunks and multibyte text. Stream re-run pending. |
| `ensureTempFile`: threshold uses raw bytes; replay sanitized prior chunks; line-only truncation also persists; `finished(tempFileStream.end())` waits for completion | One native file/path state, shared POSIX tmpdir, eight random bytes; synchronous writes and close complete before the result returns | Spill19: raw-NUL empty file, byte/line-only thresholds, full replay, permissions, random basename shape, TMPDIR/TMP/TEMP mutations; helper Node11 |
| onChunk after buffer/file updates; synchronous reentry | Release collector lock before callback; return existing CallbackError | Valid reentry deadlock RED→GREEN in spill19; hook/chunk5 and raw-D800 callback-after-spill full-file case |
| Success/cancelled result; ordinary error; aborted catch | Flush pending output, await native file close, then read the abort signal before setting `cancelled`/`exitCode` | Executor6 and ordinary error/abort histories remain proven; final-flush callback-abort test added, post-change run pending. |
| Open/write/close unhandled stream errors; late writes after end | Original native Node error dispatched after originating callback; closed/failed stream states retained | Spill19 actual syscall faults compare constructor/string/own fields and callback hashes; ordinary error still closes; late spilled writes emit ERR_STREAM_WRITE_AFTER_END |
| Simultaneous write EIO/close EBADF | Same observed source error precedence | Combined existing syscall fixture added as19th history; `bash-spill-combined-error-red.log` PASSED falsifier (not RED), so no speculative precedence fix shipped |

## Proof lineage

- Actual spill RED8: `bash-executor-spill-red-5.log`. Later valid RED6: `bash-executor-spill-red-6.log`; initial close fixtures and async file-observation race are explicitly invalid, not acceptance evidence.
- Re-pin delta implementation and fixtures are complete; post-change stream/spill tests and touched-crate clippy are pending.
- `5aeea396`: first GREEN17; `f1040d8f`: fallible callback and18th full-file history; `76cade0a`: combined-fault19th history. Direct numeric and stream suites retain their separately recorded scope.
- Native chunk callback errors retain exact UTF16 through the approved message-only ToolError boundary; unhandled IO events retain original Node error records through shared uncaught authority. No panic carrier, writer queue, fallback or production fault seam.
- Final code/proof revision and warning-free workspace check are linked from the [Bash module checkpoint](bash.md). `/tmp/pi-rust-repin-core-tools/ledger.md` records commands, exact revisions and invalidation scope.

## Explicit policy boundaries

Native file IO stays synchronous, per parent approval; unhandled event dispatch uses a native thread, not a required Tokio runtime on custom operations. Independent-producer/event timing follows the approved Node-runtime-oddity policy, not an identical-scheduling claim. Values, callback boundaries, file states and diagnostics have actual frozen proof. Node streams' default file mode follows umask; compared modes match. Typed APIs exclude invalid JavaScript runtime input types. No remaining executor-specific unapproved gap.
