# Ls tool

[Traceability](../porting/traceability/ls.md).

## Numeric limits
- [x] Declare `minimum: 1` in the limit schema. Floor a fractional filesystem limit.
- [ ] Apply `Math.max(1, Math.floor(limit ?? 500))` to both filesystem and RTK limits.
  Native tests do not cover the full set of numeric cases on both paths.
- [x] Stat candidates before enforcing the limit. A dangling entry does not count or trigger the
  limit notice. An empty directory returns the empty-directory result without a notice.
- [x] With a one-entry limit, RTK returns the first entry and a limit notice.
- [x] Use the floored filesystem limit in details and in the notice with its doubled value.
- [ ] Use the normalized limit for all RTK slice and notice cases. Serialize non-finite numbers
  as null on the wire. No native ls test covers these edge cases.

RTK uses the shared [slice-index helper](js-slice-index.md).
- [x] On RTK overflow, discard an incomplete final line instead of returning a maxBuffer error.
- [ ] On RTK overflow, keep the complete stdout lines and apply the entry and byte limits. The
  native overflow test does not include a complete line before overflow.

## Rendering
- [ ] Reuse the prior Text component in each call/result slot without stale output.
- [ ] Render path, default, and numeric call labels. Preserve collapsed and expanded output,
  hints, text and image projection, and trimming.
- [ ] Omit entry-limit warnings for zero or NaN. Keep the original spelling of other numeric
  values and keep the warning order.

No native ls renderer test covers these requirements.

## Remaining module cycle
- [ ] Preserve local and injected IO and error ordering. No native test covers the full sequence.
- [ ] The [abort observer](tool-promise-observer.md) rejects promptly and lets later producer
  operations run. No native test covers this sequence for ls.
- [ ] Validate RTK file and arguments before its working directory. Preserve NUL diagnostics
  before spawn. No native RTK test covers this validation order.
- [ ] Preserve Node `scandir` errors through `Cannot read directory: `. Cover permission errors,
  disappearing or replaced paths, skipped broken, cyclic, or invalid UTF-8 entries, and directory
  symlink suffixes. No native ls test covers this complete set.
- [x] Ordinary RTK stdout/stderr preference, JS trimming, command-failure text and missing-executable
  behavior (`ls_rtk::rtk_fast_path_limit_errors_and_fallback`).
- [x] [Shared bounded capture](child-process-capture.md) caps both streams and terminates early with UTF-8-safe output; chunk-dependent Node overflow prefix is an explicit runtime gap.

## Proof

- `crates/pi-coding-agent/tests/ls_tool.rs::advertises_a_positive_entry_limit_minimum` checks the schema.
- `crates/pi-coding-agent/tests/ls_tool.rs::floors_fractional_entry_limits` checks the filesystem
  result, details, and notice.
- `crates/pi-coding-agent/tests/ls_tool.rs::skips_unlistable_entries_before_reporting_the_entry_limit`
  checks that a dangling entry does not count. `crates/pi-coding-agent/tests/ls_tool.rs::reports_empty_directories`
  checks the empty result.
- `crates/pi-coding-agent/tests/ls_tool.rs::reports_missing_and_non_directory_paths` checks ordinary
  path errors. `crates/pi-coding-agent/tests/custom_operation_errors.rs::filesystem_custom_operations_keep_their_error_text`
  checks the outer error text for an injected failure.

`ls_rtk::rtk_fast_path_limit_errors_and_fallback` checks stdout on success, stderr preference and
stdout fallback on failure, JS whitespace, empty command-failure text, missing RTK and a 120-entry
capture with a one-entry limit. `ls_rtk_io::rtk_overflow_discards_unterminated_output_and_terminates_the_child`
checks both stream overflows and child termination.
