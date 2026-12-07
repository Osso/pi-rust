# Child process output capture

Shared `utils::child_process::capture_child_process` extends the existing wait/read authority; no second output-reader implementation.

- [x] Preserve existing unbounded wait behavior when no cap/signal is configured, including idle grace for inherited pipes.
- [x] Apply a configured byte cap independently to stdout/stderr; retain bounded bytes, destroy captured pipes, then send the explicit configured kill signal and reap on overflow or abort. Existing callers explicitly use SIGKILL; footer execFile parity uses SIGTERM (approved2026-10-24). No alternate signal escalation is added.
- [x] Stop output readers after completion and report read failures explicitly rather than treating them as successful EOF.
- [x] Streaming consumers can request stdout/stderr identity for each chunk. The bytes-only
  callback still decodes a character split across chunks.
- [x] Expose the stop reason separately from captured status/bytes. RTK retains frozen stdout/stderr maxBuffer labels and ordinary command-error formatting.
- [x] RTK decodes output safely and clamps at a UTF-8 boundary, including replacement expansion; no byte-index panic.

## Runtime gap
Node execFile's chunk-dependent UTF-16 overflow prefix is not reproduced. User approval2026-10-23: sensible bounded native capture, exact configured cap/ordinary output/error labels, explicit prefix gap. This replaces the old post-read approximation; both streams are now bounded before producer completion.

## Proof
`crates/pi-coding-agent/tests/child_process_kill_signal.rs::overflow_uses_requested_sigterm_and_closes_pipes_before_the_child_trap`
checks that overflow sends SIGTERM and closes stdout before the child's trap can write to it.
It also checks that an explicit SIGKILL does not run the SIGTERM trap.

`crates/pi-coding-agent/tests/ls_rtk_io.rs::rtk_overflow_discards_unterminated_output_and_terminates_the_child`
checks that overflow on either stream discards the incomplete final line and stops the child.

`crates/pi-coding-agent/tests/bash_tool.rs::bash_gap_local_streams_keep_independent_utf8_suffixes`
asserts `middle€�` when stderr writes `middle` between stdout chunks of `€` and ends with its
own incomplete character.
`crates/pi-coding-agent/tests/bash_tool.rs::decodes_utf8_characters_split_across_chunks`
checks split-character decoding through the bytes-only callback.
