# Find tool

Match the 258073c32 re-pin of `coding-agent/src/core/tools/find.ts` from 4f9e6f8a4. [Traceability](../porting/traceability/find.md).

## What it must do

- [x] Skip tool approval like `read` and `grep` (user-approved 2026-12-09). `agent_session::never_ask_deny_runs_read_only_builtins_but_blocks_write`.
- [x] 2026-12-11 (QA r147 EEG F2/F3/F5): sandboxed find (bwrap profiles) runs the local fd search once inside the sandbox worker, after the workspace check. It applies ignore files, lists dotfiles, directories and unignored `node_modules`, and skips an unreadable directory like local find. A root outside the workspace, directly or through a symlink, fails with `sandbox path escapes workspace: <path>` or `sandbox path symlink escapes workspace: <path>`, as read, write and grep do. `bwrap_file_tools::sandboxed_find_matches_local_find`, `bwrap_file_tools::sandboxed_ls_and_find_report_outside_paths_as_escapes`.

### Numeric custom operations

- [x] Publish `limit.minimum: 1` in the tool schema.
- [x] Normalize `limit` as `Math.max(1, Math.floor(limit ?? 1000))`.
- [x] Pass the normalized limit plus one to custom glob operations; retain at most the normalized limit of results.
- [x] Preserve JavaScript slice/comparison and nonfinite JSON projection behavior.
- [x] Report a limit notice only when an extra result exists; report the limit in details and notices.

### Paths and processes

- [x] Sandboxed `find`, `ls` and `grep` expand a leading `@`, Unicode spaces and `~` as local tools do before checking the search root. An expanded path outside the workspace is still refused (`bwrap_file_tools::sandboxed_searches_expand_tool_paths_before_checking_the_root`, QA r147, 2026-12-11).
- [x] Exclude `.git` from fd results. Report the missing search path when custom exists returns false.
- [x] Keep custom relative result paths unchanged; convert absolute results with `path.relative(searchPath, result)`.
- [x] Pass `effectiveLimit + 1` to fd. Anchor path-containing patterns at the escaped search root, remove repeated leading `./`, and add `--ignore-case` for lowercase relative patterns.
- [x] Convert fd output paths with `path.relative`; remove only one trailing CR and preserve filename spaces. Keep native argument validation, CR/LF/CRLF and malformed UTF-8 handling at the [shared readline buffer](node-readline.md), with the EOF-driven capture lifetime.
- [x] Preserve throwing and empty custom-operation boundaries, exact raw messages, actual exec disappearance, missing PATH, deleted ambient cwd rejection when the supplied cwd is relative, and combined byte/entry caps.

### Cancellation

- [x] Abort settles through the shared first-winner observer without dropping a running custom exists/glob operation. Preserve the explicit checks that prevent later calls after cancellation.
- [x] Send POSIX SIGTERM while the child remains alive, including after both stdio streams close; continue draining/reaping instead of dropping or force-killing the producer.
- [x] If abort occurs during asynchronous git discovery, reject the call and do not start fd after discovery settles.

### Rendering

- [x] Reuse the prior Text in call/result slots and preserve collapsed hint spacing, expanded output, images and lossless text.
- [x] Show a result-limit warning only when an extra result exists; render the normalized limit and its doubled refinement hint, then append byte-limit warnings in source order.
- [x] Incompatible prior components fail with TypeError name/message and retained native error source; subsequent ordinary rendering reuses uncorrupted prior state.

## How it works

- [Module map and proof](../porting/traceability/find.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/find.rs`: native find API, custom/fd execution and rendering.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/worker.rs`: workspace check of the search root and sandboxed find dispatch to `find_at_path`.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/find_tool.rs`: schema minimum, exact/over-limit results, `.git` exclusion, ordinary custom glob and real fd controls.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_normalizes_limit_and_probes_one_extra_result`: default, fractional, minimum and exact limits, glob probe count and retained results.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_binary64_limits_have_explicit_slice_and_notice_semantics`: nonfinite and large finite limit behavior and JSON projection.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_relative_paths_are_not_cleaned`: retain relative path spelling and spaces.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_anchors_lowercase_patterns_at_glob_escaped_search_root`: actual fd matches uppercase files under a root containing glob metacharacters.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_probes_extra_result_and_passes_anchored_pattern`: subprocess argv, escaped root, repeated dot segments, lowercase matching and limit probe.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_decodes_line_endings_and_invalid_bytes_without_trimming_names`: relative output, line endings, trailing separators, spaces and invalid UTF-8.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_rejects_nul_in_pattern_before_spawning`: native validation message and no subprocess search.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_drains_stdout_until_eof_after_parent_exits`: inherited stdout remains readable after the fd parent exits.
- `crates/pi-coding-agent/tests/find_tool.rs::find_abort_settles_before_pending_exists_or_glob_finishes`: cancellation rejects promptly while an already-started operation finishes and no later glob starts.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_abort_sends_sigterm_with_open_or_closed_streams`: live producer receives SIGTERM and is reaped in both stream states.
- `crates/pi-coding-agent/tests/find_tool.rs::find_abort_during_git_discovery_does_not_start_fd`: cancellation while git discovery is blocked prevents a subsequent child.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_empty_results`: empty custom result text and absent details.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_operation_errors_preserve_raw_messages`: errors from both custom phases preserve raw UTF-16 messages.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_reports_missing_command_and_exec_disappearance`: empty PATH directory and removal of a discovered executable.
- `crates/pi-coding-agent/tests/find_tool.rs::find_rejects_deleted_ambient_cwd`: relative supplied cwd fails with the contextual native error.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_combined_caps_keep_warning_order_and_metadata`: both caps and exact truncation metadata.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_combined_caps_keep_warning_order_and_metadata`: custom glob operations emit the same refinement hint before the byte warning.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_combined_caps_emit_refinement_then_byte_warning`: normalized limit, doubled refinement hint and byte warning order.
- `crates/pi-coding-agent/tests/tool_renderers.rs::find_renderer_reuses_call_component_and_recovers_from_incompatible_prior`: call slot identity, displayed text, error source and recovery.
- `crates/pi-coding-agent/tests/tool_renderers.rs::find_renderer_reuses_result_for_collapsed_and_expanded_output`: result slot identity, exact hint spacing, expanded lines, error source and recovery.
- `crates/pi-coding-agent/tests/tool_renderers.rs::find_renderer_preserves_image_fallback_and_lossless_text_and_warning_order`: image fallback, raw UTF-16 text and combined renderer warnings.
- `crates/pi-coding-agent/tests/render_utils.rs::capability_dependent_output_matches_the_source`: shared text projection hides image fallbacks only when image support and show-images are enabled.

## Known gaps (current cycle)

None.

## Out of scope

Unrelated tool modules, network/deployment, Node/V8/libuv oddity emulation and invalid JavaScript runtime input types, under the approved project policy.
