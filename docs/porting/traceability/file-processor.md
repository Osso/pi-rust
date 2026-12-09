# Coding-agent file processor traceability

Frozen source: `packages/coding-agent/src/cli/file-processor.ts` at `258073c32c31095f6c887f64585f3820893aa130` (85 lines).
Rust: `crates/pi-coding-agent/src/cli/file_processor.rs`.

Status: done. The parser retains `@` in `Args.file_args`; the shared read-path resolver strips it once at the filesystem boundary.

| Source behavior | Rust representation | Proof |
|---|---|---|
| Resolve each argument against `cwd`, expand path variants, strip one leading `@`; report missing paths with the resolved absolute path | `resolve_read_path` | Relative, retained-`@`, and missing-path tests |
| Only a missing path (`ENOENT`) reports `File not found: <path>`; other lookup failures (`ELOOP`, `EACCES`) report `Could not read file <path>: <node stat error>` (QA round 97 EBB, 2026-12-08) | `metadata_error` | `reports_a_symlink_loop_with_its_cause_instead_of_not_found` |
| Reject directories with `<path> is a directory; @ arguments must be files` before reading | `metadata.is_dir()` and `FileProcessorError` | `reports_directory_arguments_with_the_source_message` |
| Read each non-directory file once; skip only after the resulting byte buffer is empty | `tokio::fs::read`, then `content.is_empty()` | Current-pin source/native named-pipe differential; `skips_empty_files_and_keeps_argument_order` |
| Detect image MIME from the bytes that were read | `detect_supported_image_mime_type(&content)` | Current-pin pipe differential; PNG/BMP tests |
| Decode non-images as UTF-8 with replacement and wrap them in `<file>` tags | `String::from_utf8_lossy` and `ProcessedFiles.text` | `processes_text_files_normally`; source `block-images.test.ts` |
| Convert supported images, then append hints or an omitted-image message and return any attachment | `process_image_argument` | PNG/BMP tests; omitted-image behavior remains covered by `utils::image_process` tests |
| Emit CLI attachment keys in `type`, `mimeType`, `data` order (`file-processor.ts:79` at the [common pin](../source-lock.json)) | `process_image_argument` sets order on the attachment's `ModelProperties`; the session writer and print JSON encoder preserve it | `file_processor_png_matches_frozen_session_jsonl_bytes` uses the pinned file processor and session writer to compare the complete user-message line, and checks both readers |
| On read failure, prefix the Node promises-read error with `Could not read file <path>:` | `node_promises_read_error` and `FileProcessorError` | `reports_read_failures_with_the_source_node_message` |
| `autoResizeImages` defaults to true | `ProcessFileOptions` default | PNG/BMP tests |

## Proof

- **VERIFIED (Node v26.11.1):** pinned `test/file-arguments.test.ts` passes 3/3, including named-pipe content and `@`-prefix handling; `test/block-images.test.ts` passes 9/9; `test/image-resize-callers.test.ts` passes 2/2. Logs: `/tmp/pi-rust-repin2/cli/logs/file-arguments-source-node-26.11.1.log` and `file-processor-image-source-node-26.11.1.log`.
- **VERIFIED (Node v26.11.1):** `suite_tools file_processor` passes 11/11. It includes `differential_file_processor_pipe::file_processor_reads_size_zero_pipe_once_like_the_pinned_source`, directory/read-error cases, image/text cases, and the retained-`@` boundary. Log: `/tmp/pi-rust-repin2/cli/logs/file-processor-targeted-current-pin-node-26.11.1-precommit.log`.
- The PNG JSONL regression uses Node v26.11.1 and the common pin `0da55c1d3`. It fails on the old Rust `type`, `data`, `mimeType` order. Proof: `/tmp/pi-rust-fix-native-key-order-logs/{red,green}-image.log`.
- **UNVERIFIED:** the pinned CLI-level directory test in `test/suite/print-mode-cli.test.ts` could not run because its spawned Node process could not import the absent workspace build artifact `node_modules/@earendil-works/pi-ai/dist/compat.js`. Log: `/tmp/pi-rust-repin2/cli/logs/file-processor-directory-source-node-26.11.1.log`. The source branch and direct Rust error boundary are covered separately.

## Semantics and gaps

- The source prints errors and calls `process.exit(1)`; the Rust function returns `FileProcessorError`, and the CLI presents the error.
- The source reads bytes before MIME detection. This handles named pipes whose metadata length is zero and avoids a second content read.
- `process.cwd()` is an explicit Rust parameter, matching the source caller's `cwd` argument.

## Historical Q5 MIME correction

At pin `4f9e6f8a4`, the file processor used the file-based MIME helper and preserved its error message. The current pin reads the content once and detects MIME from those bytes. The old persistent error oracle is not used for current-pin error paths because the source calls `process.exit(1)`; the current-pin pipe case uses a successful source-oracle request instead.
