# session-transcript-spool.ts

## Whole-module audit — storage-3 (2026-10-25)

All71 frozen lines were compared to the current implementation: one public callback function; plain-path pass-through; `.jsonl.zst` selection; mkdtemp; exclusive0600 output; worker success/failure/timeout; callback throw; finally cleanup and cleanup-error precedence. The six existing source/native fixtures plus the recorded real90-second deadline proof cover those realistic branches. The in-process/runtime liveness deviation remains the existing approved gap below. `copy_spool_bytes` is now pub(super) solely so history can retain the same codec/IO error authority; no spool behavior changes. Current scoped clippy has zero diagnostics in this module. Whole manager/control acceptance remains separate.

## Callback and worker error re-pin (2026-10-25)

`repin_storage_spool::spool_callback_and_worker_errors_match_frozen_cleanup_and_error_values` compile-RED exposed the missing throwable callback API. The current API takes/returns `CallbackError`; real frozen/native probes compare valid decompressed bytes/mode, TypeError+custom code and null callback throws, invalid zstd and truncated-frame worker failures. The worker propagates the lossless `String(error)`, matching frozen MessagePort semantics rather than stderr message/newline flattening. The std Read-only boundary converts codec/FS errors once; output open/write errors retain Node records. `SessionManagerError` retains the callback in its source chain and uses the shared `pi_js_compat::callback_error::throw_callback_uncaught` authority for unobserved throws. Existing manager/read callers propagate or catch at their frozen sites.

GREEN log: `/tmp/pi-rust-repin-storage/spool-callback-green-attempt2.log`; initial missing carrier was resolved by fast-forwarding parent `0c700e231` (no local shared-crate edit). The subsequent shared mkdtemp proof is recorded below. The cleanup error branches below have frozen proof; the later approved in-process replacement removes the packaged executable dependency.

## Shared mkdtemp authority (2026-10-25)

Parent approved shared `pi_js_compat::node_fs::mkdtemp` rather than a spool-only replacement. `spool_mkdtemp_failures_preserve_frozen_template_path_and_errno` reproduces tempfile's lost errno/random-path wrapper versus frozen ENOENT and ENOTDIR with `mkdtemp` and the original `pi-transcript-XXXXXX` template. `shared_mkdtemp_keeps_frozen_template_errors_and_suffix_format` compile-RED→GREEN covers the new public helper against actual frozen mkdtempSync: six ASCII-alphanumeric suffix chars, exclusive0700 directory, exact NUL-prefix and missing-parent errors. `rustix`'s existing pinned dependency enables its `rand` feature; no new dependency/version. The spool uses shared Node tmpdir/path authority and explicit cleanup, not tempfile's error wrapper. Source/private-directory ownership is unchanged.

Logs: `/tmp/pi-rust-repin-storage/spool-mkdtemp-{red,green-attempt}.log`, `shared-mkdtemp-compile-red.log`. Random suffix values are format-only proofs, never normalized deterministic fixtures. Runtime-oddity GAP: libc suffix RNG/collision exhaustion and warning behavior are not reproduced; native uses the same alphanumeric alphabet and256 collision attempts. [Contract](../../specs/node-mkdtemp.md).

## Cleanup failure precedence (2026-10-25)

`cleanup_failure_overrides_callback_failure_with_frozen_rm_error` makes the real callback chmod its own temporary directory000 and throw. Frozen cleanup replaces the callback failure with `EACCES, Permission denied: '<temporary>'`, positive errno13 and syscall`rm`; native previously emitted negative libuv errno and `rmdir`. Parent-approved shared `node_fs::node_rm_recursive_error_record` follows the four Node C++ error cases and explicit unknown case; existing `node_rm_error` delegates except its distinct nonrecursive EISDIR validation. [Node source provenance](../node-rm-source-lock.json) and existing [license](../vendor/Node-LICENSE). Actual source/native paths are checked against each side's own recorded private directory before substituting only that nondeterministic path in comparison; no other error fields/messages are normalized. Test restores permissions and deletes both private error fixtures. Logs `spool-cleanup-{red,green}.log`.

The plain-path matrix covers existing/missing/other/empty pass-through and already-removed private directories. A real callback that replaces its directory with a regular file reproduces a separate ENOTDIR RED; type-aware recursive cleanup now removes the replacement like frozen, instead of assuming a directory.

Consumer audit: frozen `packages/coding-agent/src/core/session-tool-output.ts:326-327` uses `rmSync(tempPath,{force:true})` in `finally`; frozen `packages/orchestrator/src/storage.ts:27-32` checks existence then uses `rmSync(machinePath)` (not unlink). Native tool migration and orchestrator storage use `node_rm_error`, so their non-permission filesystem failures now use the same Node rm authority rather than unlink errors. Their force/exists guards still skip missing files; nonrecursive EISDIR and permission messages stay unchanged. Bash spill and clipboard-temp cleanup do not call this adapter, so this shared mapping causes no behavior change there; no out-of-scope consumer changes were made.

## In-process Worker boundary (2026-10-25)

`withSeekableSessionTranscript` maps to `with_seekable_session_transcript`. Plain paths pass through; archives decode off-thread into shared-mkdtemp private directories with exclusive0600 output, exact callback/error propagation and explicit cleanup. Native waits on `recv_timeout(90s)` and has no packaged executable, hidden worker CLI dispatch, subprocess stderr wire, test package setup or fallback. Parent approved this replacement after the actual frozen FIFO probe.

`oracle/storage-spool-timeout-probe.mts` loads the unmodified pinned module: a FIFO-blocked open returns the exact timeout error after90052ms, but Node remains alive until external timeout at100s (exit124), `/tmp/storage2-frozen-timeout.log`. `Worker.terminate()` therefore does not release that blocked syscall. `archived_spool_needs_no_packaged_pi_binary` was RED on missing package/pi and GREEN after replacement; `repin_storage_spool`6/6 passes including byte/mode/callback/corruption/cleanup and mkdir/rm errors (`/tmp/storage2-spool-green.log`).

| gap | Blocked-OS-call cancellation and process liveness differ between Node Worker and Rust thread; approved2026-10-25. |

Recorded focused timeout/kill, callback/corruption cleanup and large-history proofs: [integration ledger](session-storage-integration.md). Release/SDK decoding no longer requires a worker asset, as proved by the missing-package regression. Fork test originally RED on stale plain File::open ENOENT.

Failure-boundary tests: `spool_callback_and_corruption_failures_cleanup_private_files` proves exact decompressed bytes, private0600 output, callback error preserved, no leftover plaintext, corrupt/truncated worker error cleanup. Earlier subprocess kill/reap proof is historical and invalidated by thread replacement. FIFO is failure injection, not a primary transcript/schema fixture.

Bug hunt 2026-11-29: a timed-out spool cancels its worker (frozen `finally` → `worker.terminate()`); the copy loop stops at the next read and closes the archive. Proof: `timed_out_spool_stops_reading_the_archive` (the FIFO writer gets `BrokenPipe` instead of finishing the archive).

## Bounded FIFO proof (2026-12-04)

`timed_out_spool_stops_reading_the_archive` checks the 90-second default and runs the archive path with a 200 ms timeout. It uses a real FIFO and checks the exact timeout error, that the read callback did not run, that only the FIFO remains, and that the writer receives `BrokenPipe`.

`storage_thread_90second_timeout_cleans_spool` runs in the routine suite (user decision 2026-12-04, after it was briefly `#[ignore]`d in fee454b5c). It is the only proof that the public API passes the 90-second timeout: it checks the 90–100 second bounds and cleanup with a FIFO blocked at open, then releases the blocked open. The timeout is a `std::thread` `recv_timeout`, so a paused tokio clock cannot shorten it. It costs about 91 s on one of the suite's test threads.
