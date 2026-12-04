# Output accumulator — common-pin map

## Re-pin delta: `4f9e6f8a4..258073c32`

- Snapshot byte-fit and first-spill checks exclude one final LF. `totalBytes` still includes it; when all line content fits, `outputBytes` includes it too. The focused boundary test uses exactly `DEFAULT_MAX_BYTES` content bytes plus LF and proves no truncation or spill.
- `last_line_bytes()` retains the newest completed line through its LF, including when LF arrives in a separate chunk. The Bash consumer proves the 50,000-byte line notice reads `line 1 (line is 48.8KB)`; the split-chunk accumulator test proves the retained 10KB tail and original spill bytes.
- Rolling-tail snapshots preserve the terminal line or blank line after removing a trimmed first line. Current-pin corpus and lifecycle cases cover the final LF, split-line, complete-tail, blank-tail, and ended-line byte boundaries.
- Typed-boundary gap: the pinned source throws `Error: UTF-8 buffer byte 13.5 is missing` for `maxBytes: 1.25` when rolling-tail code reads a fractional Buffer property. Rust keeps the API infallible; this out-of-domain case is excluded from native parity and has a focused frozen-oracle test.

Source: entire `packages/coding-agent/src/core/tools/output-accumulator.ts` at immutable `4f9e6f8a4`. Native: `core/tools/output_accumulator.rs`; [contract](../../specs/output-accumulator.md). Common-pin map under recorded typed-input/owned-value/runtime policies; synchronous Result-carrier correction6de6717d is covered by the successor checkpoint. Parent7e8b0bbb merged at c0d5663a. This is not a workspace release claim.

Successor gate at c0d5663a: workspace all-target0errors/0warnings (`accumulator-result-workspace.*`); changed protected TS fixture/Biome0 (`accumulator-result-types.log`, `accumulator-result-biome.log`). Warning-mode all-target/all-feature clippy exits0 with1686 global diagnostics, zero primary findings on changed lines since e30c8276 (`accumulator-result-clippy.*`); not a package lint-clean claim. Manual changed-line Rust/TS readability audit completed; no new issues. Format0; inventory PASS686/186679,443done/19gap/50partial/174todo. Exact command/revision ledger: `/tmp/pi-rust-repin-core-tools/ledger.md`.

## Synchronous Result correction

The direct production panic_any introduced for path validation was not an acceptable synchronous error carrier. Original observable path/error parity did not justify it. Append, finish, snapshot and ensureTempFile now return Result<_, NativeNodeError>; post-finish append returns the original Error as well. Bash converts append errors into existing CallbackError and propagates finish/snapshot errors to ordinary message-only tool rejection. Only unclaimed deferred stream events use shared uncaught authority.

Existing full path-TypeError/state/metadata test first fails the former unit-return API (`accumulator-result-api-red.log`), then passes by receiving the original native error, not catching a panic.139+12/raw-prefix and7 lifecycle histories remain GREEN (`accumulator-result-core-green.log`). Successor adds finish-only first spill (one pending UTF8 byte flushes to three decoded bytes) and snapshot-only first spill (empty output with negative line limit and requested persistence). All three compare complete original error/snapshot/metadata JSON and resolved close against frozen source (`accumulator-result-first-spill-current.log`). These additional cases are immediately GREEN on6de6717d; no new production change or invented RED. Successor gates above cover the Result correction and added tests.

## Exact API and branch matrix

| Source symbol/branch | Native representation | Behavioral proof |
|---|---|---|
| OutputAccumulatorOptions: maxLines/maxBytes nullish defaults; tempFilePrefix | f64 limits, native UTF-16 prefix; default constants | Retained139 histories;12 explicit negative/fraction/±0/NaN/±Infinity/large-number histories; format/default/raw-prefix cases |
| OutputSnapshot: content/truncation/fullOutputPath/fullOutputError | JsString text/path/error, full TruncationResult, optional first path | Full values plus exact JSON.stringify metadata bytes in ordinary/numeric/sequence snapshots; spill-failure matrix compares the first error message and omitted path |
| Constructor stores limits/prefix; maxRollingBytes=Math.max(maxBytes*2,1) | Shared JS Math.max; no eager path generation |12 number histories; mutable tmpdir first-spill4; untouched/negative sequence |
| append: finished guard, raw byte accounting, streaming decode, decoded accounting, spill or raw-buffer retention; skip empty raw chunks | Shared TextDecoder authority, contiguous pending raw-byte buffer, source-order updates |139 corpus histories; incomplete UTF8, BOM/raw-only spill, empty append, post-finish rejection and intermediate snapshots in sequence histories |
| finish: idempotent; flush decoder; spill original raw chunks if decoded limit now exceeded | finished flag and spill of pending original bytes; not a write-stream finish event | Incomplete two-byte input spills only after decoder flush, disk remains original two bytes; repeated finish/late append sequence |
| snapshot: tail text/truncateTail, final-LF-excluded byte fit, global count/limit overrides, truncatedBy fallback, optional persistence | Shared exact [truncate](coding-agent-truncate.md) and JS-number limits |139+12 full metadata/JSON histories; final LF remains in totals but alone does not truncate; untouched negative limits persist only when requested; same path after close |
| closeTempFile: absent stream no-op; clear reference; record close errors | File option, stream-presence flag, first-error message | Close-before-spill, repeated close, append-after-close sequences; e731 spill-error histories compare close and snapshot behavior |
| getLastLineBytes | Current open-line or most recently ended-line UTF8 byte count | Per-chunk and after-finish checks; split euro, invalid/incomplete/BOM input, newline/open-line transitions, and Bash line-size notice |
| appendDecodedText: empty fast path, UTF8 counts, rolling threshold, newline count/last newline/open and most-recently-ended line | Byte-derived UTF-8 `String` tail; byte length from the decoded string, not the original raw chunks |139 historical corpus histories plus final-LF, ended-line, intermediate rolling snapshots and decoder-flush sequence |
| trimTail: raw double subtraction, fractional Buffer property, continuation-byte skip, boundary tracking, slice coercion | Borrow decoded tail bytes; shared JS slice index; decode the selected byte suffix. Public trimming starts only after tail bytes exceed twice the immutable rolling bound | Integer/multibyte/fractional numeric and rolling histories; fractional missing-property gap above |
| getSnapshotText: intact boundary, partial first line with/without newline; retain the overlong first line if clipping it would leave only blank lines | Borrowed UTF-8 slice, LF split and JavaScript trim; shared truncation constructs the public UTF-16 `JsString` | Rolling sequence and retained corpus; `bash_tool::shows_an_overlong_line_before_a_retained_trailing_blank_line` proves the pinned user-visible case; two targeted fixtures below |
| shouldUseTempFile: raw OR decoded bytes OR lines, excluding one final LF from byte thresholds | Source comparisons against f64 limits | Raw-only BOM spill, decoder-flush-only spill, final-LF fit, line threshold, byte threshold and numeric histories |
| ensureTempFile: first-path guard, lazy random path, stream construction, replay then new bytes; record the first open/write error | Original path retained; synchronous path validation; native file plus optional error message; write contiguous pending raw bytes before the chunk that triggers the spill | Mutable tmpdir4, default/custom/raw-prefix naming, complete disk hex, retained-path/append-after-close sequence; e731 open/write fault snapshots; `lossless_output_accumulator::spill_*_error_is_recorded_in_snapshot` checks ENOTDIR/ENOSPC messages and omitted paths |
| defaultTempFilePath/byteLength | Node join/tmpdir; eight OS RNG bytes, lowercase hex; Node UTF8 encoder | Default/custom artifact format and raw-D800 prefix with actual disk bytes; no timestamp/counter suffix |

At `5f5c15c07`, decoded rolling text stays in UTF-8 because it originates from the streaming byte decoder. The separate pending raw bytes and incoming bytes remain the spill authority, including malformed UTF-8 and BOM bytes; they are never reconstructed from decoded text. Public snapshot content, truncation content, paths and errors retain their `JsString` representation.

`differential_output_accumulator::targeted_cases` adds `rolling-js-blank` (U+00A0) and `rolling-js-nonblank` (U+0085). Each uses an 8-byte limit and the UTF-8 encoding of 25 × `é`, `🙂`, LF, the selected character, LF. The first retains the partial first line because JavaScript trim considers the suffix blank; the second drops it because U+0085 is not JavaScript whitespace.

Source's sole built-in consumer is bash.ts:626,678–681: it passes each operation buffer to append without mutating it. Its `finishOutput` finishes decoding, snapshots to persist, awaits close, then snapshots again so a recorded spill error reaches the final result. Native retention copies incoming bytes into one contiguous pending buffer rather than allocating a buffer for each chunk. On first spill, it writes the pending bytes in input order before writing the triggering chunk. This changes neither raw-byte accounting nor streaming decoder or recorded spill-error semantics. No built-in alias mutation is required under the recorded object-identity policy. Snapshot values are owned, not mutable references into later state.

## Numeric and byte proof

- Initial `accumulator-current-baseline.log` failure was the test's serde_json integer-versus-float distinction, not a writer bug. The fixture first added exact source JSON.stringify metadata bytes against the production lossless serialization authority; only then compared JavaScript values. `accumulator-current-byte-audit.log` GREEN139, no field assertion removed.
- `accumulator-numeric-source-contract.log` GREEN12 before the native f64 API change; `accumulator-numeric-api-red.log` records the former usize-only compile boundary.
- A real numeric differential exposed the shared suffix helper flooring1.25 too early. Parent cleared the prerequisite. Direct source contract, direct RED ('t' versus 'st') and line-limit API RED precede the shared repair. All1741 direct truncate cases plus139+12 accumulator histories GREEN in `accumulator-numeric-shared-green.log`.
- Common-pin discrepancy retained: fractional Buffer indexes are undefined; only slice floors. A fractional byte budget can therefore retain too many bytes or decode continuation bytes as U+FFFD. Native follows frozen, not its UTF8-safe comment.
- At `258073c32`, a fractional rolling index can instead reach an explicit missing-property throw (`maxBytes: 1.25`, byte `13.5`, message `UTF-8 buffer byte 13.5 is missing`). This typed-boundary difference is approved: the Rust API remains infallible, and the case is documented by `fractional_rolling_byte_index_throws_outside_the_typed_domain`, not treated as numeric parity.

## Historical stream-fault model at 258073c32

This section records the prior-pin behavior. Source commit `d029e512f` supersedes it by recording temp-file errors in snapshots; see the e731bb033 re-pin section below.

Pre-repin synchronous-IO classification was a main ruling, not user approval. `accumulator-stream-seven-faults-red-2.log` disproves it at the 258073c32 pin:

- Open EACCES, first write EIO and buffered replay write EIO: append returns. No stream listener means uncaught; an awaiting close listener rejects close. Native formerly exited during append in all six cases.
- Descriptor close EBADF occurs after the stream finish event resolves close and removes its listener: uncaught, not a close rejection.

Parent-approved model: Mutex<Option<Box<NativeNodeError>>> slot; close's synchronous prefix claims it. A task on the captured owning Tokio runtime first yields, then atomically takes any unclaimed error through shared uncaught authority. Stream finish clears the listener before descriptor-close errors enter that slot. No queue, delay timer or framework. Public accumulator finish only flushes its decoder. Production `bin/pi.rs` and the probes use current-thread Tokio.

`accumulator-stream-seven-metadata-green.log` matches all seven event/exit histories and original error fields. Historical `accumulator-stream-nine-faults-green.log` included combined write+close precedence and is not current-pin proof for those cases. **VERIFIED gap:** the original test's first combined write+close case returned EIO/write from the pinned Node oracle while its static expectation was EBADF/close, so that run stopped before the Rust comparison. These synthetic dual syscall faults are outside the approved OS-fault parity bar; the current test excludes both combined modes. The source oracle wraps exported `fs.close` for the close-only case because the previous C-only injection produced no close error in the pinned Node stream; it matches the temporary descriptor path. The native child uses the descriptor-only C fixture, which affects real file syscalls, never protocol pipes. Keep the source wrapper only while C interposition does not produce the frozen close error. Current exact proof passes all seven remaining histories (`/tmp/pi-rust-repin2/triage-tools/isolated/accumulator-stream-after-a196796ab.log`). Source must demonstrate actual error code/syscall first; only random artifact paths are normalized. Error name/message/code/errno/syscall/path remain compared.

Initial replay fixture predicted syscall writev; observed frozen reports write, so the test was corrected rather than production altered. The old production close-syscall function-pointer seam and incorrect close-rejection unit were removed; process fault proof replaces them.

The shared yielding-slot authority also replaces executor spill's raw spawned thread. Captured runtime ownership preserves retained callbacks invoked outside its entered scope. `accumulator-deferred-retained.log` GREEN executor19, accumulator139+12/artifact format, and existing uncaught/raw-path consumers. Bash now forwards the original close rejection's message, never relabeling an open/write error as close.

## Synchronous validation and lifecycle

`accumulator-path-sync-red.log` proves NUL paths incorrectly deferred EINVAL. Shared Node path validation now throws original TypeError/ERR_INVALID_ARG_VALUE before a stream exists, retaining the computed raw path. `accumulator-path-sync-green.log` compares original error, snapshot, exact metadata JSON and successful close after rejected construction. No retry or OS path coercion.

`differential_accumulator_sequences` exercises intermediate snapshots, decoder-flush-only spill, BOM/raw-only spill, repeated finish, post-finish append rejection, close-before-spill, append-after-close without reopening, untouched negative limits, empty append and partial-line rolling. It compares complete metadata, exact metadata bytes, last-line bytes, path retention and full disk hex after close. Initial six histories GREEN `accumulator-sequence-green.log`; expanded seven histories plus19 Bash tool tests and source/native callback boundaries GREEN `accumulator-final-sequence-bash.log`.

## Path and entropy

[Shared POSIX tmpdir](../../specs/node-tmpdir.md) and first-spill4 prove lazy directory selection and first-path retention after close. Initial import-only failure is not behavioral RED; valid `tmpdir-accumulator-red-2.log` precedes e5155f38 correction. Twelve combined directory consumers passed at ea60354a.

Frozen uses crypto.randomBytes(8); native timestamp XOR counter was replaced by existing getrandom OS authority, big-endian sixteen-digit lowercase hex. Parent requested format-only assertions: no RNG injection, entropy-shaped test or new dependency. Default/custom prefix format and original file bytes pass; default raw-D800 prefix retains exact UTF16 through snapshot and repairs only at the actual OS boundary (`accumulator-default-raw-prefix-green-2.log`). Initial raw-prefix attempt was a test import/constructor compile error, not behavioral evidence.

## Re-pin delta: `e731bb033` spill failures

- Source commit `d029e512f` records the first temp-file error. The final snapshot exposes `fullOutputError` and omits `fullOutputPath`; `bash.ts` closes the stream before taking that snapshot and renders the error in the truncation notice.
- `differential_accumulator_open_errors` passes 1/1 across seven open/write/replay-write/close fault histories, comparing snapshots and close behavior with the frozen source. `bash_tool::returns_the_truncated_tail_when_full_output_cannot_be_saved` passes 1/1 for user-visible ENOENT recovery.

## Re-pin delta: `258073c32` → `e731bb033`

- Source commit `4aaeca666` retains the rolling tail when removing its clipped first line would leave only blank lines. The Bash end-to-end blank-tail test proves the retained suffix and original spill bytes.
