# Ls tool

[Traceability](../porting/traceability/ls.md).

## Numeric limits
- [x] Declare `minimum: 1` in the limit schema. At execution, apply JavaScript `Math.max(1, Math.floor(limit ?? 500))` semantics to both filesystem and RTK paths.
- [x] Filesystem listing stats each candidate before enforcing the limit. Stat failures do not count or trigger the limit notice; empty results return the frozen empty-directory result without a notice.
- [x] RTK listing applies `Array.slice` using the normalized limit; its entry-limit flag compares line count to that same normalized value.
- [x] Use the normalized limit in details and notice text, including its doubled value. JSON wire serializes non-finite numbers as null.
- [x] Use the shared [slice-index authority](js-slice-index.md) for RTK slicing.
- [x] If RTK reaches Node's `ERR_CHILD_PROCESS_STDIO_MAXBUFFER`, keep captured stdout through its last complete line and apply the normal entry and byte limits instead of returning a maxBuffer error.

## Rendering
- [x] Reuse the prior Text component in each call/result slot; update its text without stale output.
- [x] Match path/default and numeric call labels, exact collapsed/expanded output/hints, text/image projection and trimming.
- [x] Apply source warning truthiness: zero/NaN omit entry-limit warning; other numeric values retain original spelling. Join byte/entry warnings in source order.

## Remaining module cycle
- [x] Exact local/injected IO and error ordering.
- [x] [First-winner abort observer](tool-promise-observer.md) rejects promptly without cancelling retained producer work or skipping later operations.
- [x] RTK validates file/argv before cwd through shared Node string validation; preserve NUL diagnostics and ordering before native encoding/spawn.
- [x] Local filesystem errors preserve Node `scandir` messages through the shared native-error carrier until the outer `Cannot read directory: ` boundary. Real files prove EACCES, post-stat ENOENT/ENOTDIR, post-exists stat ENOENT, skipped broken/cyclic/invalid-UTF-8 entries and directory symlink suffixes.
- [ ] Ordinary RTK stdout/stderr preference, JS trimming, command-failure text and missing-executable
  behavior (native test missing for the complete output matrix; the oracle test was deleted in
  5885d8c56).
- [x] [Shared bounded capture](child-process-capture.md) caps both streams and terminates early with UTF-8-safe output; chunk-dependent Node overflow prefix is an explicit runtime gap.
- [x] Whole current-pin symbol/branch map; typed invalid-runtime exclusions and approved overflow-prefix gap explicit.

## Proof
VERIFIED: `suite_tools` `ls_tool::` filter passes 9/9 tests, including the schema minimum, fractional flooring, and dangling-entry limit notice cases. `differential_ls_numbers` passes17 injected-operation cases and17 fake-RTK cases; exact traces prove fractional limits floor consistently and filesystem limit checks occur after candidate stat. `differential_ls_filesystem` passes8 real-filesystem boundary cases.

`ls_rtk::rtk_fast_path_limit_errors_and_fallback` checks ordinary stdout, limit notices, stderr
on failure and missing RTK. `differential_ls_rtk_io::rtk_overflow_discards_unterminated_output_and_terminates_the_child`
checks both stream overflows and child termination. No native test covers the complete process-output
matrix or the 120-entry capture case yet; the oracle test was deleted in 5885d8c56.
Renderer16-frame and abort9-history differentials retain the built-in state/lifetime proof. Strict touched-crate Clippy, `cargo check`, and `cargo fmt --all -- --check` pass. Final gate logs and revisions live in the core-tools ledger.

No new dependency or numeric deviation.
