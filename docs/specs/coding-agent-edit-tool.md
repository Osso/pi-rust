# Coding-agent edit tool

The edit tool replaces text in a file and reports the changes. [Traceability](../porting/traceability/edit.md).
The [agent-core Edit record](edit.md) is a separate module.

## Arguments
- [x] Prepare arbitrary JSON arguments: parse string edits only when the parsed value is an array.
  Malformed and non-array strings remain unchanged.
  `edit_write_tools::gap_e_prepare_preserves_non_array_edits_strings`.
- [x] Append valid legacy oldText/newText after existing edits. Remove both legacy keys and preserve
  all other values, UTF-16 and JS key order. Overriding an existing edits property retains its slot.
  `edit_write_tools::gap_e_prepare_appends_legacy_edits_preserving_utf16_and_key_order`.
- [x] Reject an empty edit array without editing the file.
- [x] Validate nonempty arrays and malformed field pairs before path resolution or execution.
  JavaScript runtime-error text for excluded input types is not modeled.

## Execution
- [x] Preserve original path and content units across local and injected access, read, and write
  operations and the shared mutation queue.
- [x] Keep the queue locked through operation settlement. Access failures observe abort first;
  read and write failures retain their original order.
- [x] Match access-error code/String(error) selection at the actual catch boundary, including
  original name/code, empty messages/names and failing JSON code coercion.
  `custom_operation_errors::gap_e_edit_access_error_selection_at_execution_boundary`.
- [x] When an old text is missing but occurs exactly once with other whitespace or commas, refuse the
  edit and show the line range and the full matched span in the error. Show up to 160 UTF-16 code
  units of surrounding text on each side, stopping at the line boundary. Mark omitted line text
  with an ellipsis without splitting a surrogate pair. Do not show an excerpt for ambiguous matches.
  `edit_diff::missing_text_error_shows_the_only_lines_that_differ_in_whitespace_or_commas`,
  `edit_diff::missing_text_error_bounds_long_json_context_at_utf16_boundaries`, and
  `edit_diff::missing_text_error_keeps_the_full_multiline_match_with_bounded_context`.
- [x] Apply edits and return the diff, patch, and details. Preserve the BOM in the file and patch.
- [x] Preserve Node byte decoding and filesystem effects across the full default filesystem
  corpus.
- [x] Match each original line ending outside edited groups. Preserve the original ending immediately after an edited range when its final edit does not consume that ending.
- [x] Join restored line pieces in linear time so edits of large files do not rebuild the growing output once per line.
- [x] The display diff and patch show the changes from the original file content to the content
  that the edit tool writes (`edit_diff_and_patch_describe_the_original_to_written_change`).
  Supervisor answer to an ask_questions request, 2026-12-07.

## Preview and result
- [x] Show the pending header before the on-disk preview, and discard the old preview when
  arguments change.
- [x] Enforce renderable-input, argument-key, and invalidation rules.
- [x] Show the preview background and suppress duplicate output when the preview matches the result.
- [x] Reuse the result container, clear stale children, and render exact diff and error output
  across call and result changes.
- [x] Use zero vertical padding in the edit call header. A settled execution error takes priority over a successful preview.
- [x] An empty primary preview path prevents IO and invalidation even when `file_path` supplies
  a display alias.
- [x] Apply preview completion on the [owner loop](renderer-owner-completions.md).
- [x] Apply completion and invalidation only after the full synchronous render sequence yields.
- [x] Unhandled preview path-resolution rejection reaches the shared process boundary even without a rerender owner; original native error and default exit/stderr match.

## Proof
`edit_write_tools::prepare_arguments_accepts_json_strings_and_legacy_fields` checks valid JSON
array strings and legacy merging. The argument preparation tests above check malformed and
non-array strings, UTF-16 preservation and exact JSON key order.
`edit_write_tools::edit_reports_eacces_for_read_only_files` and
`edit_write_tools::edit_reports_the_original_message_for_unknown_access_errors` prove two access
error cases. `custom_operation_errors::filesystem_custom_operations_keep_their_error_text`
checks injected read and write failures. The execution-boundary test above checks Error/TypeError
branding, JSON codes, coercion failure, empty values and phase-specific abort precedence.

- `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_replaces_text_and_reports_diff_and_patch`
  checks the edited file and returned details.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_preserves_crlf_and_bom`,
  `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_preserves_untouched_mixed_endings_between_distant_edits`,
  and `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_preserves_the_line_ending_after_the_matched_range`
  check stored line endings and patch output.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_rejects_empty_and_overlapping_edits`
  checks rejection without changing the file.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_validates_every_replacement_before_resolving_the_path`
  checks that an invalid edit wins over an invalid path.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_keeps_path_and_content_units_until_the_io_boundary`
  checks injected access, read, and write inputs and local bytes for a path and replacement with unpaired UTF-16 units.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_default_filesystem_preserves_decoding_and_applies_exact_bytes`,
  `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_default_filesystem_keeps_bytes_on_unmatchable_or_identical_replacements`,
  `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_default_filesystem_rejects_bad_paths_without_artifacts`,
  and `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_default_filesystem_keeps_modes_and_writes_through_symlinks`
  check local bytes, matching and path errors, permissions, and symlink effects.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::edits_one_line_of_a_large_file_without_quadratic_line_joining`
  checks the large-file edit with a time bound.
- `crates/pi-coding-agent/tests/file_mutation_queue.rs::serializes_operations_for_the_same_file`,
  `crates/pi-coding-agent/tests/file_mutation_queue.rs::allows_different_files_to_proceed_in_parallel`,
  and `crates/pi-coding-agent/tests/file_mutation_queue.rs::a_waiter_dropped_before_its_turn_keeps_later_mutations_queued`
  check shared queue behavior.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::edit_queue_holds_abort_and_failure_until_each_io_phase_settles`
  gates access, read, and write and checks when the next same-file operation can run and which error wins.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::edit_call_renders_the_pending_header_then_the_on_disk_preview`,
  `crates/pi-coding-agent/tests/edit_tool_preview.rs::edit_args_change_discards_the_previous_preview`,
  and `crates/pi-coding-agent/tests/edit_tool_preview.rs::settled_error_overrides_a_successful_edit_preview_background`
  check preview rendering, stale preview removal, and error precedence.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::edit_preview_uses_complete_renderable_args_and_invalidates_only_current_requests`
  checks incomplete and malformed arguments, legacy arguments, display-only changes, key order, and stale completions.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::edit_result_reuses_the_component_and_clears_stale_diff_and_error_output`
  checks result reuse, clearing, and the transfer of the diff to the call preview.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::edit_empty_primary_path_shows_alias_without_requesting_preview`
  checks display without preview IO, with an alias-only preview as the control.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::edit_preview_completion_waits_for_owner_across_synchronous_call_and_result_renders`
  checks that completed IO cannot change the preview or invalidate until the owner applies it.
- `crates/pi-coding-agent/tests/tool_renderer.rs::owner_bound_html_renderer_shows_the_edit_preview_after_the_owner_applies_it`
  checks owner-bound preview completion.
- `crates/pi-coding-agent/tests/export_html.rs::ownerless_export_writes_html_before_a_rejected_edit_preview_is_fatal`
  checks the exit status and exact stderr after an ownerless preview rejection.

No new dependencies or write/edit semantic deviation. Native owner executor is the approved explicit binding for the existing UI-loop boundary.
- [x] Editing a named pipe (FIFO), including through a symlink, fails at once with `<path> is a named pipe (FIFO); file tools only read and write regular files` instead of waiting for a peer, locally and in the sandbox worker (QA r91; `edit_write_tools::file_tools_refuse_a_named_pipe_instead_of_blocking`, `bwrap::operation_tests::worker_file_operations_refuse_a_named_pipe`).
