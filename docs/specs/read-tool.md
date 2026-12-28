# Read tool

Frozen authority: `packages/coding-agent/src/core/tools/read.ts` at `e731bb033`, including the complete-head EOF changes from `b2ecd4ef8` and `ca9ba92c4`. [Current-pin branch traceability](../porting/traceability/read.md).

- Preserve file/image output, renderer classification, cancellation ordering and operation error boundaries from frozen. POSIX classification keeps literal backslashes; skill classification precedes docs, then resource names. Path-resolution errors propagate rather than downgrading classification.
- An abort immediately settles the returned operation with `Operation aborted`, regardless of the supplied reason. Pending underlying work continues; after path resolution/access it stops at frozen checkpoints, while MIME/stat/file/range continuations retain frozen sequencing. Late operation failures cannot replace an already settled abort.
- After MIME detection, read the optional live extension context model. For a successfully processed image, keep the model warning out of tool content and store the unsupported model ID in result details; render the warning for the user, including when the result is collapsed (`tool_renderers::collapsed_read_card_shows_the_unsupported_image_model_warning`); the hide-tool-output setting hides it together with the rest of the result. Omitted images do not get this warning detail.
- [x] An image that cannot be decoded (for example a PNG with a bad checksum) is omitted with `[Image omitted: could not be decoded as an image.]`; the size message is only for decodable images that cannot fit the inline limit (`image_process::reports_an_undecodable_image_instead_of_a_size_problem`).
- [x] A read waits for a running `edit` or `write` of the same file in the same Pi process, through the shared mutation queue: these tools truncate the file before they fill it, and a parallel read saw a part of it (`read_tool::read_waits_for_a_running_write_of_the_same_file`). Writes by other processes are not covered.
- The schema declares integer offsets and positive integer limits. Keep numeric runtime values in binary64 through line arithmetic, then apply JavaScript slice-index coercion at the array boundary.
- A range reader is one optional callback, not a callback plus a separate capability flag. Its absence disables head-range reads. Present callbacks select bounded head reads only for the frozen size/offset/limit conditions and read one byte beyond 10KB. If the head read stops before EOF, discard its last split entry because it may be a partial line. If it reaches EOF, count the complete final line even without a newline. Do not count the empty entry after a final newline. The continuation notice still says `of file` for a bounded head read.
- For oversized text files that do not use the head-range path, an optional stream selects pages only for integer offsets and non-negative integer limits. Decode UTF-8 across chunk boundaries, bound the returned selection by 10KB/2,000 lines, preserve total line/byte metadata, check abort during iteration, and close the stream after iteration. If streaming is unavailable or the range values are ineligible, use the full-read path.
- Local reads check R_OK and retain distinct open/read/close errors. A range read performs one positioned read and closes the handle even after read failure.
- Custom operations retain their diagnostics; an absent or empty detector MIME result selects text. Local errors use the [shared Node/libuv authority](node-libuv-errors.md).
- Renderers preserve compact skill/docs/resource priority, accept finite numeric strings for read line-range labels, do not syntax-highlight errors, and retain truncation notices. Execution failure messages reach finalized results/hooks/events unchanged; renderer failures retain their native identity until the renderer catch.
- The agent-config definition canonicalizes requested path and allowed root before access. Reject symlink/parent/sibling escapes with the frozen original-path diagnostic; preserve realpath errors and an empty root's frozen unrestricted behavior.

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/read.rs` — tool execution, file-access interfaces, and image output.
- `crates/pi-coding-agent-tools/src/core/tools/read/local_operations.rs` — local filesystem operations.
- `crates/pi-coding-agent-tools/src/core/tools/read/text.rs` — range/stream selection and text output formatting.
- `crates/pi-coding-agent-tools/src/core/tools/read/render.rs` — call and result renderers.
- `crates/pi-coding-agent-tools/src/core/tools/read_stream.rs` — incremental UTF-8 decoding and bounded line selection.
- `crates/pi-coding-agent/tests/read_tool.rs` — local, injected-stream, sparse-file, pagination, truncation, and error behavior.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/read_tool.rs` (included by `suite_tools`)
- [x] Reading a named pipe (FIFO), including through a symlink, fails at once with `<path> is a named pipe (FIFO); file tools only read and write regular files` instead of waiting for a peer, locally and in the sandbox worker (QA r91; `edit_write_tools::file_tools_refuse_a_named_pipe_instead_of_blocking`, `bwrap::operation_tests::worker_file_operations_refuse_a_named_pipe`).
