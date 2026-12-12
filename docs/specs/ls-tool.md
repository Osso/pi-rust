# Ls tool

[Traceability](../porting/traceability/ls.md).

## Approval
- [x] Skip tool approval like `read` and `grep` (user-approved 2026-12-09). `agent_session::never_ask_deny_runs_read_only_builtins_but_blocks_write`.

## Path errors
- [x] Only a missing path (or one through a regular file) is `Path not found: <path>`; other lookup failures (`ELOOP`, `EACCES`) report the Node `stat` error (QA round 97 follow-up, 2026-12-08). `ls_tool::reports_a_symlink_loop_with_its_cause_instead_of_path_not_found`.

## Sandbox profiles

Sandboxed listings use the [shared path expansion rules](find-tool.md#paths-and-processes).

- [x] 2026-12-11 (QA r147 EEG F1/F5): sandboxed ls (bwrap profiles) is one sandbox worker call that runs the local listing after the workspace check, not one bwrap process per entry. A root outside the workspace, directly or through a symlink, fails with `sandbox path escapes workspace: <path>` or `sandbox path symlink escapes workspace: <path>`; a missing root is still `Path not found: <path>`. The sandbox does not mount the targets of entries that link outside the workspace, so such entries are listed by name without a directory slash instead of being dropped. `bwrap_file_tools::sandboxed_ls_of_3000_entries_runs_in_one_worker_call`, `bwrap_file_tools::sandboxed_ls_and_find_report_outside_paths_as_escapes`.

## Numeric limits
- [x] Declare `minimum: 1` in the limit schema. Floor a fractional filesystem limit.
- [x] Apply `Math.max(1, Math.floor(limit ?? 500))` to both filesystem and RTK limits.
- [x] Stat candidates before enforcing the limit. A dangling entry does not count or trigger the
  limit notice. An empty directory returns the empty-directory result without a notice.
- [x] With a one-entry limit, RTK returns the first entry and a limit notice.
- [x] Use the floored filesystem limit in details and in the notice with its doubled value.
- [x] Use the normalized limit to select the RTK entries and decide whether to report the limit notice.
  `ls_rtk::normalizes_numeric_limits_for_local_and_rtk_listings`.
  Supervisor answer to an ask_questions request, 2026-12-07.

RTK uses the shared [slice-index helper](js-slice-index.md).
- [x] On RTK overflow, discard an incomplete final line instead of returning a maxBuffer error.
- [x] On RTK overflow, keep the complete stdout lines and apply the entry and byte limits.

## Rendering
- [x] Reuse the prior Text component in each call/result slot without stale output.
- [x] Render path, default, and numeric call labels. Preserve collapsed and expanded output,
  hints, text and image projection, and trimming.
- [x] Omit entry-limit warnings for zero or NaN. Keep the original spelling of other numeric
  values and keep the warning order.

## Remaining module cycle
- [x] Preserve local and injected IO and error ordering.
- [x] The [abort observer](tool-promise-observer.md) rejects promptly and lets later producer
  operations run.
- [x] Validate RTK file and arguments before its working directory. Preserve NUL diagnostics
  before spawn.
- [x] Preserve Node `scandir` errors through `Cannot read directory: `. Cover permission errors,
  disappearing or replaced paths, skipped broken, cyclic, or invalid UTF-8 entries, and directory
  symlink suffixes.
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
- `crates/pi-coding-agent/tests/ls_rtk.rs::normalizes_numeric_limits_for_local_and_rtk_listings`
  checks listing, notice, and details with an omitted or null limit, zero, negative, fractional,
  exact-size, NaN, and both infinite limits on each path.
- `crates/pi-coding-agent/tests/ls_rtk_io.rs::rtk_overflow_keeps_complete_lines_and_applies_entry_and_byte_limits`
  checks retained lines, both limits, and truncation details after capture overflow.
- `crates/pi-coding-agent/tests/ls_tool.rs::ls_renderers_update_each_prior_component_without_stale_text`
  checks component reuse in both renderer slots.
- `crates/pi-coding-agent/tests/ls_tool.rs::ls_renderers_show_call_labels_and_project_the_listing_preview`
  checks labels, collapsed and expanded previews, the expand hint, image fallback, and trimming.
- `crates/pi-coding-agent/tests/ls_tool.rs::ls_result_warnings_ignore_zero_and_nan_and_preserve_numeric_spelling_and_order`
  checks warning omission, numeric text, and warning order.
- `crates/pi-coding-agent/tests/ls_tool.rs::ls_injected_directory_requests_stop_at_the_first_error`
  checks the request sequence, short-circuiting, and errors at the injected filesystem boundary.
- `crates/pi-coding-agent/tests/ls_tool.rs::ls_abort_rejects_before_the_producer_resumes_directory_io`
  checks rejection before the pending operation resumes and observes a later directory read.
- `crates/pi-coding-agent/tests/ls_rtk.rs::reports_an_rtk_nul_argument_before_a_nul_working_directory`
  checks pre-spawn diagnostics and argument precedence. The executable name is fixed to `rtk`.
- `crates/pi-coding-agent/tests/ls_tool.rs::ls_reports_scandir_errors_after_a_directory_disappears_or_becomes_a_file`
  and `crates/pi-coding-agent/tests/ls_tool.rs::ls_reports_a_scandir_permission_error` check exact
  errors from local directory reads. `crates/pi-coding-agent/tests/ls_tool.rs::ls_skips_unstatable_names_and_marks_symlinks_to_directories`
  checks entry filtering and directory symlink suffixes.

`ls_rtk::rtk_fast_path_limit_errors_and_fallback` checks stdout on success, stderr preference and
stdout fallback on failure, JS whitespace, empty command-failure text, missing RTK and a 120-entry
capture with a one-entry limit. `ls_rtk_io::rtk_overflow_discards_unterminated_output_and_terminates_the_child`
checks both stream overflows and child termination.
