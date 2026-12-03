# Native regex-replace

The package identity remains `<native:regex-replace-pi-tool>`. The TypeScript extension uses a JSON-file subprocess; Rust instead calls the same engine's `replace(ReplaceRequest)` directly, per user request. [Tool contract](../../specs/native-regex-replace.md) · [engine dependency](../../dependencies.md).

| Behavior | Implementation and evidence |
|---|---|
| Discovery, approval and UI | `native_user_extensions/regex_replace/mod.rs` and `presentation.rs` retain the tool schema, prompt guidance, summary, bounded diff and renderers. `schema_and_prompt_contract`, `renderers_keep_call_summary_diff_and_error_text`, and `bounds_output_and_render_details` exercise these surfaces. |
| Preview and apply without helper | `operation.rs` calls the pinned library with the context cwd. `native_regex_replace_real_engine` verifies the preview leaves files unchanged and an apply changes the expected bytes. `globs_ignores_and_capture_replacement` and `rejects_counts_limits_and_invalid_patterns_without_writes` exercise gitignore-aware selection, captures and limits. |
| Stale plans and serialization | Apply passes the original plan hash and sorted, unique target paths under the shared file mutation queues. `stale_plan_rejects_same_count_change_before_writing` changes a target without changing match count; `file_queue_and_operation_mutex_preserve_order` covers contention and late abort. |
| Cancellation | The tool rejects a pre-cancelled request. An abort while waiting to plan cannot cause writes. A blocking read-only scan that has already started may finish after cancellation; its result is discarded. An active apply retains its locks until it finishes. |

`cargo test -p pi-coding-agent --test suite_extensions native_user_extensions::regex_replace_without_helper -- --exact` runs the ten tool cases with no helper in the private home. Before the library change the registered tool failed with `ENOENT`; afterward the cases passed. Process exit codes, malformed helper stdout, helper location and temporary JSON file cleanup are no longer native runtime surfaces. The standalone upstream CLI and TypeScript extension are unchanged.
