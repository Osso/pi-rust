# Streaming output accumulator

The output accumulator streams tool output for `packages/coding-agent/src/core/tools/output-accumulator.ts`; the Rust implementation is `crates/pi-coding-agent-tool-support/src/core/tools/output_accumulator.rs`.

## What it must do

### Lifecycle and decoding
- [x] Decode UTF-8 across chunk boundaries, count raw and decoded bytes and lines, preserve original bytes for spill files, and track the current or most recently ended line's UTF-8 byte length.
- [x] `finish` flushes pending decoder bytes and is idempotent. Appending after finish returns an error.
- [x] The public `finish` operation flushes decoding only; it does not attach a stream-error listener.

### Snapshots and limits
- [x] A snapshot returns the retained decoded text, full truncation metadata, and either the original spill path or `fullOutputError` when persistence fails. Metadata uses the shared lossless JSON authority.
- [x] A final LF counts in total bytes but is excluded from byte-limit fit and spill checks. Exactly `maxBytes` of line data plus a final LF remains complete and does not create a spill file.
- [x] If clipping a partial first line would leave only blank lines, retain the rolling tail so truncation can show the overlong line's suffix before the blank tail.
- [x] Intended numeric limits preserve JavaScript binary64 comparison behavior; rolling-byte bounds use JavaScript `Math.max` semantics.

### Spill and errors
- [x] Mask secret values before text is retained or spilled, and create the spill file with mode 600 ([Secret filter](secret-filter.md)).
- [x] Synchronous append, finish, snapshot, and invalid-path failures return through `Result`, not panic. Temp-file open/write/close failures are stored in snapshots instead of reaching Bash as tool errors.
- [x] Record the first temp-file open/write/close error. A later snapshot omits `fullOutputPath` and returns its message in `fullOutputError`; closing a failed temp file does not reject.
- [x] Constructor path validation fails synchronously before a stream exists and retains the original path; a later close does not reopen it.
- [x] Resolve the temporary directory on first spill and use the supplied prefix plus eight cryptographic random bytes as sixteen lowercase hexadecimal digits. Retain the original path after close without reopening it.

## How it works

- [Porting traceability](../porting/traceability/output-accumulator.md) maps source branches to the native implementation and behavioral proofs.
- [Node tmpdir contract](node-tmpdir.md) records the shared spill-directory behavior.

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/core/tools/output_accumulator.rs` — decoder, rolling tail, counters, snapshots, spill, and stream lifecycle.
- `crates/pi-coding-agent-tools/src/core/tools/bash.rs` and `bash/output.rs` — accumulator consumer, truncation notice, and error propagation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/output_accumulator.rs`
- `crates/pi-coding-agent/tests/bash_core.rs`
- `crates/pi-coding-agent/tests/bash_tool.rs::shows_an_overlong_line_before_a_retained_trailing_blank_line`
- `crates/pi-coding-agent/tests/bash_tool.rs::returns_the_truncated_tail_when_full_output_cannot_be_saved`
- `crates/pi-coding-agent/tests/lossless_output_accumulator.rs`
- `crates/pi-coding-agent/tests/output_accumulator.rs::accumulator_spill_reads_tmpdir_at_first_spill_and_keeps_path_after_close`: spill-time temporary directory, prefix and hex suffix matching the eight bytes returned by the OS `getrandom`, independent paths, and persistence after the original file is moved.

## Out of scope

- Invalid JavaScript runtime input types are not represented by the native typed APIs.
- VERIFIED: the pinned TypeScript source throws `Error: UTF-8 buffer byte 13.5 is missing` for `maxBytes: 1.25` when rolling-tail code indexes a fractional Buffer property. The Rust API remains infallible; this approved out-of-domain typed-boundary gap is not an unrestricted numeric-parity claim.
