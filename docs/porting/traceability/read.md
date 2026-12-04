# Coding-agent read tool — current-pin traceability

## Shared slice-index correction (current pin)

Ls/RTK reuse exposed a negative-fraction bug in read's private slice helper: sign was tested before ToIntegerOrInfinity. Actual-frozen limit:-0.5 and negative-subnormal RED (`read-negative-fraction-slice-red.log`) select no lines in frozen but the full file natively. Read now delegates [shared js_slice_index](../../specs/js-slice-index.md), truncating before sign/clamp.17-case numeric differential GREEN in `ls-numbers-green-1.log`; no new read deviation.

Frozen source: `packages/coding-agent/src/core/tools/read.ts` at `e731bb033` (743 lines). The 4f9e6f8a4 and 258073c32 proofs remain historical; current re-pin behavior is recorded below.
Rust: `crates/pi-coding-agent-tools/src/core/tools/read.rs`. Contract: [read-tool](../../specs/read-tool.md). Historical 532f7d12 evidence is superseded by the current-pin proofs below.

## Shared Promise observer

Read's existing first-winner/retained-producer body now lives in [core/tools/abortable](../../specs/tool-promise-observer.md), shared with ls. Current frozen read abort differential remains GREEN alongside nine ls gated scenarios (`ls-read-abort-green-1.log`); no new read abort deviation.

## Symbol and branch coverage

| Frozen statements / symbols | Native behavior | Current-pin proof |
|---|---|---|
| 26–41 readSchema, ReadToolInput, ReadToolDetails | Required string path; integer offset and positive integer limit schema; runtime number arithmetic remains binary64; optional truncation/image-model details | `read_tool::read_schema_uses_integer_offsets_and_positive_limits`, `differential_read_tool`, `differential_read_numbers`; invalid JS runtime input types remain excluded by the typed-API decision |
| 44–60 CompactReadClassification, eight resource basenames | Skill/docs/resource classification, all exact resource names; no old-only AGENTS.override.md | `differential_tool_renderers::read_renderer_branch_matrix_matches_frozen` |
| 64–79 ReadFileStat, ReadOperations | Custom full read/access; optional range/stat/MIME/stream; stat numbers keep NaN/Infinity; empty MIME is text | `differential_read_numbers` (15 custom-operation cases, operation traces and tagged nonfinite metadata) |
| 81–99 readLocalRange, defaultReadOperations | R_OK; one positioned read; bounded returned bytes; explicit close with finally error precedence; native open/stat/access/read/close messages | `read_tool`, `differential_read_filesystem`, `custom_operation_errors`, `lossless_local_path_validation`; shared [node-fs authority](node-fs-errors.md) |
| 101–122 isPathWithinRoot, resolveAgentConfigReadPath, resolveReadToolPath | Empty root unrestricted; requested/root realpaths in parallel; root equality/contained paths allowed, sibling/parent/symlink escapes denied before access | `differential_read_config_root` (10 real-filesystem cases, including missing/NUL/root aliases) |
| 124–139 options/render args | Default image resize true; custom operations; file_path nullish preference for rendering | `read_tool`, `differential_read_model_note`, renderer differential |
| 142–160 formatReadLineRange, formatReadCall, trimTrailingEmptyLines | Shared line-range formatter accepts finite numbers and numeric strings; malformed ranges are omitted; shared hyperlink/shortening path errors; trailing empty-line trimming | `differential_render_utils` line-range cases, `differential_tool_renderers::read_renderer_branch_matrix_matches_frozen`, `differential_render_home`, `differential_read_classification` |
| 162–167 imageUnsupportedByModel detail | Optional live context model read after MIME; successful images keep the warning out of tool content and store the text-only model ID in details; omitted images have no warning detail | `differential_read_model_note` (8 cases: absent/text/image/mixed context × processed/omitted); collapsed and expanded warning rendering in `differential_tool_renderers` |
| 169–204 canUseHeadRangeRead, readTextBuffer | Size > 10KB, optional range callback, offset <= 1, absent limit or limit > 2000; otherwise consider the optional bounded stream before full read | `differential_read_numbers`, `read_tool::avoids_full_reads_for_oversized_files` |
| 206–256 toPosixPath, getPiDocsClassification, getCompactReadClassification | POSIX literal backslashes; skill before docs before resources; README/docs/examples containment; path/config errors propagate | `differential_read_classification` (12 isolated-process cases, including deleted cwd, hyperlink and malformed package URL); renderer basename matrix |
| 258–280 formatCompactReadCall | Exact skill styling and docs/resource labels, range and expand hint | Classification and renderer differentials |
| 282–322 formatReadResult | Collapsed success hidden except the image-model user warning; errors are not syntax-highlighted; expanded/all vs collapsed/10 lines; visible result starts with LF even when no lines are visible; plain lines use foreground styling, others use syntax highlighting; tabs replaced per line; only trailing empty lines removed. Notices follow the body: more-lines hint, truncation warning, then image-model warning. First-line/line/byte truncation warnings retain nullish maxima. | `differential_tool_renderers::read_renderer_branch_matrix_matches_frozen` |
| 324–344 createReadToolDefinitionInternal metadata | Name/label/read-only approval, description, schema, snippet/guidelines; no retired constrainedSampling | `differential_tools_index`, `differential_tool_renderers`, execution differentials |
| 345–376 promise setup, path/access/MIME and cancellation | Pre-abort rejects before work; prompt abort settlement independent from retained underlying work; path/access checkpoints; MIME continuation follows frozen | `read_tool::aborted_reads_return_the_source_error`, `differential_read_abort` (12 gated operation/result/trace cases) |
| 377–402 image branch | MIME truthiness, full read, processImage options, omitted text, processed hints/image content and text-only model ID details | `read_tool`, model-note differential; empty detector string guarded in numeric-operation differential |
| 403–462 text branch | Node UTF-8 decode; `ReadLineState` indexes LF byte offsets in the decoded text and `ReadSelection` borrows the selected contiguous range without rejoining lines. Exclude a final newline from line count; distinguish head-read completeness with one extra byte; drop an incomplete trailing line; preserve blank-line page boundaries (add LF to truncation input when the selection ends on a blank line); actual byte metadata for oversized first lines; resolved shell-quoted fallback path; native Array.slice index coercion. Streamed pages preserve BOM and decode across chunks and at EOF. | Two ported upstream read regressions, `differential_read_numbers`, `read_tool`; `differential_read_tool` adds four cases on `é\r\n\n🙂\n\n` (full read, offset 2/limit 1, offset 3/limit 2, offset 4/limit 0), plus two real stream pages (limit 1 for leading BOM, offset 3/limit 1 for a scalar split at the 64 KiB boundary followed by incomplete UTF-8 at EOF). |
| 463–471 final settlement and rejection | Final abort check; listener removal; late IO failures cannot overwrite abort; custom error messages remain exact | Abort differential; `custom_operation_errors` |
| 475–488 renderCall/renderResult | Same rendered Text output and fallback boundary; native Text values are owned rather than reused through a JS reference | Renderer differentials, `tool_execution_renderer_errors`; consumer audit below |
| 492–505 exported createReadToolDefinition, createAgentConfigReadToolDefinition, createReadTool | Definition with optional context; restricted root factory; context-free AgentTool wrapper and shared output cap | Execution/config-root/model-note/index differentials; [wrapper traceability](tool-definition-wrapper.md) |

## Error and returned-component consumer audit

`ToolError` remains message-only under the approved frozen-consumer audit. Frozen `agent-core/src/agent-loop.ts:798–804,845–850` converts Error.message (String only for non-Errors); afterToolCall receives that converted result (868–887). Coding-agent `agent-session.ts:2398–2403` does the same before its after hook; `1152–1170` emits tool_result with content/details/isError, not a rejection object. Tool-definition wrapper `119/155`, extension wrapper `26`, bwrap, SSH/minimal-mode/renderer overrides and sandbox/gondolin adapters propagate the promise without inspecting error fields. Permission-tool rejection is discarded at `permissions/mcp-permission-prompt.ts:93–101`. Print/RPC consume finalized result/events (`modes/json-event.ts:57–65`); no consumer reads an execute error's code/class/String(Error) prefix. Read renderer errors are different: PathError/ConfigError→HandlerError retains the native error, until ToolExecution's real renderer catch substitutes its fallback.

Frozen read renderers reuse their previous Text and mutate it through the returned reference. `tool-execution.ts:363–402` clears the render container, stores the returned component and adds it; it has no identity-dependent branch for this plain Text. Native owned Text output therefore follows the approved owned-return/reference-mutation decision (2026-10-22), with no lost built-in consumer behavior. Image/terminal/highlighting and shared path-helper contracts remain in their own module traceability.

## Source discrepancies preserved

Fractional/negative slice operands can produce fractional or counterintuitive remaining-line notices: frozen notice arithmetic uses uncoerced values. A fractional startLine on an oversized first line reads `allLines[startLine]` as undefined even though `Array.slice` coerced its index. The 258073c32 source now throws `Line ${startLine} is missing from ${path}` at that boundary; Rust matches it rather than silently flooring the property access. `differential_read_tool` and `differential_read_numbers` cover these cases.

## 258073c32 re-pin proof

The two changed upstream regression tests are ported to `read_tool.rs`: blank lines at the 2,000-line page boundary remain available on the next page, and an oversized first line reports the actual file byte size when the head read cuts a multibyte character. Additional tests cover schema metadata and a relative file path with spaces/apostrophes in the shell fallback.

Current-pin proof: `suite_tools read_tool::` passes 17 tests, including the read execution differential; `differential_read_model_note` passes 1; `differential_read_numbers` passes 1; and the read renderer branch matrix passes 1. `differential_render_utils` covers numeric-string line ranges, ANSI/C1 display sanitization, and text output. Mechanical consumers also pass `tree_tool_arguments_and_entry_truthiness_match_frozen` and `differential_read_line_range_in_html_preview_matches_frozen`. The read-model oracle fixture now supplies the model ID required by the new details contract.

## e731bb033 re-pin proof

Source commit `266c3cd73` adds optional `createReadStream`, `canUseStreamRead`, incremental `selectLinesFromStream`, and `formatStreamReadResult`. Rust adds the optional signal-aware `ReadStream` operation, a local async file reader with explicit stat/close boundaries, split-chunk UTF-8 decoding, bounded line selection, total line/byte accounting, and streamed output formatting. The stream path runs only for files larger than 10KB when the head-range path is not selected and offset/limit values satisfy the frozen integer constraints; otherwise Rust retains the current full-read behavior.

- VERIFIED: `read_tool::streams_oversized_pages_with_split_utf8_without_full_reads` proves a one-byte chunk source preserves multibyte UTF-8, pagination text, zero full-file reads, and exactly one stream close.
- VERIFIED: `read_tool::local_reads_use_streaming_for_oversized_offset_pages` exercises the real local stream path.
- VERIFIED: `read_tool::caps_streamed_reads_at_the_default_line_limit` checks the streamed 2,000-line cap and the full file line count.
- VERIFIED: `read_tool::streams_later_pages_of_sparse_multi_gigabyte_files` checks a 2 GiB sparse file, oversized first-line output, and exact selected-byte metadata.
- VERIFIED: the final `suite_tools` run passes 212 tests, including the read source differential; the final three-target test run also passes `suite_tool_data` (112) and `change_working_directory_tool` (11).

`crates/pi-coding-agent-tools/src/core/tools/read_stream.rs` is included in the implementation inventory for the new selector. The old `read_tool::` count in the 258073c32 proof is historical.

Current pin 57306b4d8, read.ts:226: streamed reads reuse the [shared UTF-8 decoder](js-compat.md#shared-utf-8-textdecoder-srctext_decoderrs) in BOM-preserving mode (`ignoreBOM: true`). Native `read_stream::tests` cover split BOM and malformed/incomplete UTF-8, selected-byte accounting, read error propagation and abort before reading.

## Streamed page storage (`329163234`)

VERIFIED by source inspection: pinned `selectLinesFromStream` (`read.ts:219–302`) checks the previous stored line and UTF-8 byte totals with strict `>` comparisons. It retains the current line even when that check detects that a cap has already been exceeded, then stops retaining subsequent lines. The per-line piece check also uses the previous byte count (`<= DEFAULT_MAX_BYTES`), so the piece that crosses that cap is retained. Rust `read_stream.rs::LineSelector` preserves these boundaries with one reusable current-line string and one joined content string, replacing the per-piece/per-line vectors and final join. The blank-line adjustment is made on the UTF-16 truncation input, not the returned stored content.

Retention is independent of accounting: the selector continues to decode and scan through EOF, counts every selected line and its decoded UTF-8 bytes (including separators), records the actual first-line byte count and final blank-line state, and computes the full file line count even after it stops storing text. The streamed read delimiter remains LF only; CR is part of the line content, unlike the shared Node readline parser.

`differential_read_tool` adds a file with 3,000 multibyte `éx` lines, a skipped first line, a blank line and a final `last` line. The offset 2 case exercises storage caps and continued accounting; offset 3001/limit 2 exercises a later bounded page near EOF. These fixture additions are recorded by inspection; no new test result or timing is claimed here.

## Complete-head EOF delta (`b2ecd4ef8`, `ca9ba92c4`)

`split_read_lines` checks the raw buffer length against the file size. A bounded head read drops a cut trailing entry or the empty entry after a final newline, but keeps a complete final line with no newline at EOF.

VERIFIED against both TypeScript revisions with `coding-agent-read-tool-oracle.ts`: for a 10,241-byte file with no final newline, `totalLines` changes from `1` at `0da55c1d3` to `2` at `ca9ba92c4`; the notice and other truncation fields do not change. Native regression: `read_tool::counts_the_final_line_when_head_read_reaches_eof`.

## Proof ledger

Lane artifacts are under `/tmp/pi-rust-repin-core-tools/`. Historical read proof through `bb7ddaba` (empty MIME truthiness); subsequent line-range and stream decoder changes are mapped above.

| Evidence | Scope / result |
|---|---|
| read-optional-range-{red,green}.log; read-renderer-{red,green}.log | Missing callback-vs-flag behavior; 17 renderer branches corrected and matched |
| read-model-note-{red-2,green}.log; read-config-root-{red,green}.log | Live model notes and canonical config-root factory, behavioral RED/GREEN |
| read-abort-{red-2,green}.log | All 12 gated abort cases failed prompt settlement/order before the fix and matched afterward |
| read-classification-{red-2,green,green-2}.log; config-regressions-17.log | POSIX/classification/config/hyperlink failures; current-pin classification, config, keybindings/system-prompt batch 26 passed |
| read-empty-mime-{red,green}.log | Empty custom MIME rejected the wrong branch before correction; all 15 numeric/custom-operation cases pass |
| read-final-matrix-23.log | 31 tests passed across 11 read/error/renderer/lossless targets; one isolated child entry point ignored by runner |
| config-all-consumer-carriers-green.log; config-helper-workspace-35.log | Config consumer native identity/UTF-16 follow-up passed; workspace all-target check warning-free at db3ad23a |

No unimplemented read.ts export or branch remains under the approved POSIX/typed-API/owned-value contracts. Workspace milestone lint/readability/independent gates are parent-owned, not implied by this module's behavioral proof.

Bug hunt 2026-11-30: the image-model note reads the live context model after the image is read and successfully processed (frozen read.ts:577), not before the read; text reads and omitted images no longer consult the model. Proof: `read_image_note_uses_the_model_selected_when_the_image_finishes_processing`.
