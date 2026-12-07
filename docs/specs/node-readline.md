# Shared Node readline boundary

One byte-to-line authority for agent-core file reads and coding-agent fd output. [Agent-core trace](../porting/traceability/harness-nodejs-env.md); [find trace](../porting/traceability/find.md).

## What it must do

- [x] Preserve the existing agent-core LineBuffer algorithm: CR/LF/CRLF delimiters, lossy UTF-8 only at complete-line/EOF boundaries, no invented final empty line, binary64 line-limit comparison after a completed line.
- [x] Explicit input chunks split within a UTF-8 scalar or CRLF retain the same public byte/line behavior; online consumers can take completed lines without discarding partial bytes or CRLF state.
- [x] File reads still stop/close at the requested line limit before FIFO writer EOF and abort a pending FIFO read promptly.
- [x] FD output uses the same parser, including bare CR and malformed UTF-8; stdout/stderr content and exact JS trimming remain visible through the tool's existing result/error boundaries.

## How it works

- [Find module mapping](../porting/traceability/find.md).

## Implementation inventory

- `crates/pi-js-compat/src/node_readline.rs`: shared LineBuffer, originally moved from agent-core. At `230fb91f1`, scans for CR/LF delimiters and decodes complete lines directly from the input slice when no partial bytes are pending. Only unfinished lines need accumulation across chunks; a completed split line appends its final slice before lossy UTF-8 decoding. A CR emits the line immediately and leaves a flag to consume one following LF, even after an empty chunk or a completed-line drain. The limit comparison remains after line emission; reaching it discards the unconsumed suffix of that feed call, preserving the pending CRLF flag. The frozen file reader separately returns an empty result for nonpositive limits before opening the stream (`harness/env/nodejs.ts:407–423`).
- `crates/pi-agent-core/src/harness/env/nodejs/read_lines.rs`: existing file/limit/abort reader; finishes an already-completed line when early limit reached.
- `crates/pi-coding-agent-tools/src/core/tools/find.rs`: existing FD reader consumes bytes through the shared buffer; retains EOF-driven lifetime, not another module's idle-grace capture policy.
- `crates/pi-coding-agent-tools/src/core/tools/grep/rg_search.rs`: online rg consumer drains completed lines through mem::take only.
- `crates/pi-coding-agent-base/src/utils/child_process.rs`: existing per-chunk UTF-8 pipe reader moved from find for shared find/grep stderr decoding, without a second reader algorithm.

## Tests asserting this spec

- `crates/pi-agent-core/tests/harness_env.rs::line_reader_closes_fifo_at_limit_before_writer_eof` — asserts complete lines and closed reader while the writer stays open.
- `crates/pi-agent-core/tests/harness_env.rs::line_reader_aborts_pending_fifo_read_before_writer_eof` — asserts Abort error before writer EOF after partial data was read.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_decodes_line_endings_and_invalid_bytes_without_trimming_names` — asserts actual fd stdout behavior.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_preserves_stdout_on_failure_and_trims_stderr_with_js_whitespace` — asserts failure results, malformed bytes and exact JS whitespace trimming.

- `crates/pi-coding-agent/tests/find_tool.rs`: native find results, limits, and missing paths.
- `crates/pi-js-compat/tests/node_readline.rs`: direct chunk-splitting/malformed-byte contract. Added at `230fb91f1`: mixed delimiters and empty lines, CRLF split by an empty chunk, a limit reached after completing a split line and then a CR-terminated line (including drain and subsequent LF), and zero-limit comparison only after a completed line. Fixture coverage recorded by source inspection; no new run result or timing claimed.

## Known gaps (current cycle)

None.

## Out of scope

No new line-parser algorithm, capture loop, dependency, timer-window emulation or unrelated agent-core behavior change.
