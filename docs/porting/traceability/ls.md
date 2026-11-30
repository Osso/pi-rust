# coding-agent ls tool traceability

Port `packages/coding-agent/src/core/tools/ls.ts` across source pins `258073c32..e731bb033` (earlier common-pin baseline `4f9e6f8a4`); [source lock](../source-lock.json). Rust: `core/tools/ls.rs`. [Contract](../../specs/ls-tool.md).

## Symbol and branch map

| Frozen symbols / branches | Rust representation | Behavioral proof |
|---|---|---|
| `lsSchema`, `LsToolInput`, `DEFAULT_LIMIT`, `LsToolDetails`, `LsToolResult` | Schema minimum1 + raw `JsValue` arguments/details, normalized `f64` limits and `AgentToolResult`; default500 | `differential_ls_tool`, `differential_ls_numbers`; exact content/details including nonfinite wire projection |
| `LsOperations`, `defaultLsOperations`, `LsToolOptions` | `LsOperations`/`LocalLsOperations`, optional owned operation provider | `differential_ls_filesystem`:8 real-filesystem cases; injected numbers/abort differentials |
| `createLsToolDefinition`: name/label/approval/description/prompt/parameters; custom operations disable RTK | `create_ls_tool_definition`, `LsTool::with_options`, schema and contribution | Existing tool-definition/index/wrapper proofs; `differential_ls_tool`; custom fixtures work independently of installed RTK |
| Execute pre-abort, active abort, retained async producer, listener settlement | Shared [first-winner observer](../../specs/tool-promise-observer.md) | `differential_ls_abort`:9 actual frozen gated histories; read observer regression retained |
| Resolve `path || "."`; exists false/reject; root stat false/reject; readdir catch prefix | `list_with_operations`, shared path/native-error authorities | `ls_tool`; `core_ops_ls_exists_rejection_precedes_stat_and_readdir`; custom stat/readdir errors; filesystem missing/file/EACCES/post-exists ENOENT/post-stat ENOENT/ENOTDIR |
| Case-folded locale sort; stat each candidate before checking limit; skip failed entry stat; directory suffix; empty result without notices | `list_with_operations`, UTF-16 collator |17 injected numeric cases assert exact calls and results; filesystem dotfiles, ordinary entries, directory links and broken/cyclic/invalid-UTF-8-name skips |
| Byte/entry notices, their order, details presence, ordinary/empty/first-line-too-long output | Shared `truncate_head`, binary64 notice spelling | `ls_tool` byte cap; numeric differential; RTK combined byte/entry-limit and oversized-first-line frozen fixtures |
| `executeRtkLs`, `runRtkLs`, `attachCommandOutput`, `isMissingExecutableError`, `formatRtkLsError`, `isCommandError` | RTK spawn/shared capture + `RtkError`; missing ENOENT alone permits source-required filesystem path; maxBuffer stops retain captured stdout through its last newline | `ls_rtk` executable/missing-binary paths; `differential_ls_rtk_io`: ordinary stdout/stderr preference, BOM/U+0085 trimming, quiet failure, argv/cwd diagnostics, complete-line recovery on stdout/stderr overflow, entry-limit application, and child termination |
| `formatRtkLsOutput`: trimEnd/filter/slice using the normalized limit, independent entry comparison and byte truncation | JS whitespace, shared [slice index](../../specs/js-slice-index.md), native output formatter |17 executable numeric cases; RTK IO multiline/single-line/combined truncation cases |
| `formatLsCall`, `formatLsResult`, render callbacks | Lossless text, source numeric truthiness/spelling, reused `Text` component; native TypeError for incompatible component | `differential_ls_render_sequence`:16 frozen call/result frames, collapsed/expanded/hint, both warning types, raw text, images, zero/NaN/infinities/fractions; existing renderer tests |
| `createLsTool` | Shared result-cap wrapper around native tool | Shared wrapper/index proofs plus wrapped execution differential |

## Re-pin delta: `4f9e6f8a4` → `258073c32`

- VERIFIED: `lsSchema` adds `minimum: 1`; commits `97407967c`, `c44947129`, and `379874f11` add minimum-one validation, fractional flooring, and successful-entry limit checks. Commits `a6787ea7f` and `53882eab1` make type-safety cleanups.
- VERIFIED: Both filesystem and RTK paths floor supplied limits and apply the JavaScript minimum-one rule before listing.
- VERIFIED: Filesystem listing stats each candidate before enforcing the count cap. Unlistable entries are skipped; the limit notice appears only when another listable entry exists.
- INFERRED: The `catch unknown` change affects message coercion only when an injected TypeScript provider rejects with a non-`Error` value; local filesystem errors still carry their original message. Rust's typed operation interface represents failures as `io::Error`.
- VERIFIED: Current-pin targeted tests pass: `suite_tools` `ls_tool::` filter 9/9; injected and RTK number differentials 1/1 each (17 cases each); filesystem differential 1/1 (8 cases); RTK output differential 1/1. `cargo fmt --all -- --check` and strict touched-crate Clippy pass.

## Re-pin delta: `258073c32..e731bb033`

- VERIFIED (source diff `43222dbe8`): when `execFile` reports `ERR_CHILD_PROCESS_STDIO_MAXBUFFER`, the source resolves the captured stdout after removing its incomplete final line; normal entry and byte limits then apply.
- Rust mapping: `run_rtk_ls` treats stdout or stderr capture overflow as a partial listing and `retain_complete_rtk_lines` keeps only complete lines.
- VERIFIED: `differential_ls_rtk_io` passes 2/2, including the frozen 120-entry capture-limit result, complete-line handling for stdout/stderr overflow, and child termination when output is unbounded. Touched-crate Clippy `-D warnings`, `cargo check`, formatting, and source inventory pass.

## RED → GREEN evidence

Artifacts: `/tmp/pi-rust-repin-core-tools/`; command/revision proof ledger: `ledger.md`.

- Numeric REDs: `ls-numbers-red.log`, `ls-rtk-numbers-red.log`; GREEN `ls-numbers-green-1.log`. Signed/fractional/nonfinite limits no longer silently default or coerce to unsigned integers.
- Retained-producer RED: `ls-abort-producer-red.log`; GREEN `ls-read-abort-green-1.log`. Active abort no longer cancels custom producer work or invents a post-readdir check.
- Renderer RED: `ls-render-sequence-red.log`; GREEN `ls-render-sequence-green-3.log`. Reuse/hint spacing/warning truthiness fixed; direct nonfinite callback values stay numbers, not JSON null fixtures.
- RTK RED: `ls-rtk-io-red.log`, `ls-rtk-validation-red-2.log`; GREEN `ls-rtk-capture-checkpoint-green.log`, `ls-rtk-validation-green.log`, `ls-rtk-truncation-green.log`. Bounded shared capture removes byte-slice panic/unbounded reads; frozen trim/error/validation text retained. Final `ls-closure-focused.log` GREEN9/0 covers15 ordinary/validation/truncation cases, including both whitespace-only overflow labels, native safety, common-pin execution and ordinary/executable/fallback controls.
- Filesystem RED: `ls-filesystem-red.log`; GREEN `ls-filesystem-green.log`. Actual read/open failures now carry native `scandir` errors until the outer frozen prefix. Fixtures mutate real files at the observed exists→stat→readdir boundaries, not mocked error strings.

Strict Text reuse now resides unchanged in native `render_utils::set_text_component`, shared with find; no fallback replacement or ls behavior change. Its16-frame source differential and shared raw-path controls remain GREEN (`find-render-green.log`).

## Historical common-pin gate

At `f2a469ec`: `ls-closure-check.jsonl/.stderr` package all-target0 errors/0 warnings; focused9/0 and `ls-closure-custom-exists.log`1/0. Earlier unchanged numeric/renderer/abort/shared-capture and filesystem proofs remain valid. Parent `cc27ef61` removes the HarnessEvent prerequisite lint blocker and is merged. Five ls borrow-only lint findings were removed alongside six find findings without changing semantics.

## Explicit exclusions and gaps

| Status | Case | Classification |
|---|---|---|
| gap | Node execFile chunk-dependent overflow prefix | Approved2026-10-23 native-runtime policy: [shared capture](../../specs/child-process-capture.md) caps both streams, terminates/reaps early, and safely decodes UTF-8. This re-pin discards an incomplete final line; the exact Node stdout prefix still depends on chunk partitioning and is not claimed to match for arbitrary streams. |
| excluded | Invalid JavaScript runtime input types / malformed required typed metadata | Approved typed-Rust API boundary. `TruncationResult.maxBytes` is required; the renderer's nullish compatibility branch is not produced by valid typed results. |
| approved ownership | JS object identity/mutation through returned values | Owned values per2026-10-22 approval; built-in renderer component reuse is explicitly preserved rather than waived. |

No other ls semantic deviation. Shared filesystem, collation, path, wrapper and truncation contracts remain their own authorities; this row does not claim those whole modules are newly re-pinned.

Bug hunt 2026-11-29: the local readdir returns names in raw byte order like libuv scandir, so case-insensitive ties keep Node order (`A_` before `a_`) under the entry limit. Proof: `case_insensitive_ties_keep_node_readdir_byte_order`.
