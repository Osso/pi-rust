# coding-agent output-guard traceability

Pinned source: `packages/coding-agent/src/core/output-guard.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Proof: five splitter unit tests in `crates/pi-coding-agent-data/src/core/output_guard.rs`; three process tests in `crates/pi-coding-agent/tests/output_guard.rs` verify ordered raw stdout, takeover-state transitions, and intact UTF-8 bytes at a surrogate boundary (one isolated probe child is ignored). On Linux, `large_stdout_line_avoids_a_full_utf16_copy` measures peak RSS growth for an 8 MiB line. The splitter counts UTF-16 units while slicing the original UTF-8 text.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `RAW_STDOUT_MAX_CHUNK_LENGTH` | 1024 | `RAW_STDOUT_MAX_CHUNK_LENGTH` |
| `RAW_STDOUT_RETRY_DELAY_MS` | 10 | `RAW_STDOUT_RETRY_DELAY` |
| `splitRawStdoutText` | Newline-terminated chunks, capped at 1024 UTF-16 units; never split a surrogate pair between chunks | `split_raw_stdout_text`; `splits_complete_lines_as_separate_chunks`, `splits_long_lines_at_1024_units`, `prefers_a_newline_inside_the_chunk_window`, `keeps_surrogate_pairs_together_at_the_utf16_boundary`; real writer test `preserves_an_astral_character_at_a_raw_stdout_chunk_boundary` |
| `writeRawStdout` | Empty text ignored; chunks queued in order | `write_raw_stdout`; probe test asserts order and no duplication |
| `writeRawStdoutChunk` retry | `ENOBUFS`/`EAGAIN`/`EWOULDBLOCK` retried after 10 ms | `write_chunk_with_retry`/`is_retryable` |
| Writer failure | `process.exit(1)` | `std::process::exit(1)` (unreachable with a healthy stdout) |
| `waitForRawStdoutBackpressure` | Resolves when the queue drains | `wait_for_raw_stdout_backpressure` over a `watch` counter; probe test |
| `flushRawStdout` | Waits for backpressure, then writes an empty chunk | `flush_raw_stdout`; probe test |
| `takeOverStdout`/`restoreStdout`/`isStdoutTakenOver` | Process-wide takeover flag | `take_over_stdout`/`restore_stdout`/`is_stdout_taken_over`; probe asserts `true,false,false` |

## Approved deviation (user decision 2026-10-18)

The source replaces `process.stdout.write` so stray writes are rerouted to stderr. Rust cannot intercept `println!`, so the port keeps the writer, queue, backpressure, and the takeover flag, and prevents stray stdout writes statically with `#![deny(clippy::print_stdout)]` at the crate root. No file-descriptor redirection happens.

## Exclusions

- The writer owns a dedicated thread and an ordered channel instead of a promise chain.
- `takeOverStdout` is idempotent and `restoreStdout` is a no-op when not taken over; both end in the same flag state as the source.

## Re-pin 258073c32 delta

- When a chunk boundary would end on a high surrogate, the source moves the boundary back one UTF-16 unit. Rust now uses the same rule, so separately encoded chunks retain the complete UTF-8 character.

Bug hunt 2026-11-30: the takeover flag lives in `pi-coding-agent-base::console`; `write_stdout`/`console_log` route to stderr while stdout is taken over, as the frozen replaced `process.stdout.write` does (e.g. the missing fd/rg hint during an RPC session). Raw stdout writes are unaffected. Proof: `console_writes_go_to_stderr_while_stdout_is_taken_over`.

Bug hunt w81 (`0da55c1d3`): `select_session_for_process` sends the picker terminal's writes to stderr during takeover and to stdout otherwise. `resume_picker_uses_stderr_when_stdout_is_redirected` confirms that Escape exits 0, the saved session and terminal cleanup appear on stderr, and the redirected file stays empty. The config selector, CLI login, and package trust prompts run before takeover; runtime trust, first-time setup, and missing-session-directory prompts require interactive mode, when the guard is off.
