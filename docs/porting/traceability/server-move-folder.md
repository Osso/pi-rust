# `server-move-folder.ts`

Source: `packages/coding-agent/src/cli/server-move-folder.ts` at the locked source pin plus assigned move deltas.

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Classify missing, existing, clean repository, and worktree paths. | `plan_missing_folder`, `target_folder_path` | `server_move_folder::missing_folder_and_unpublished_git_work_follow_the_move_plan`, `server_move_folder::clean_repository_and_worktree_are_cloned_to_the_target_root`, and reciprocal remote moves. | The existing-folder case uses a shared filesystem; a separate target-root existing-folder case is not isolated. |
| Refuse dirty files and commits absent from `origin/<branch>` with `unpublished_changes`. | `unpublished_work`, `plan_missing_folder` | The folder test creates a dirty tree and a local-only commit, then verifies each refusal and the reported detail. | Error cases from unavailable Git remotes have no dedicated test. |
| Clone a clean repository or its main repository and add the requested worktree at the same path and branch. An existing main repository path, even a non-directory (`existsSync`), selects fetch. | `prepare_folder`, `run_git` | `server_move_folder::clean_repository_and_worktree_are_cloned_to_the_target_root` checks the cloned contents and branches; `server_command::move_worktree_fetches_when_main_repo_path_is_a_file` checks the exact Git refusal. | Platform-specific Windows Git behavior is not tested. |
| Recursive mkdir errors (create and clone/worktree parent directories) report `server_error` with Node mkdir text and path, not `folder_failed`. | `create_directory`, `prepare_folder` | `server_command::move_folder_mkdir_failure_reports_node_server_error` checks a file occupying the target cwd. | — |
| Encode/decode folder plans and return the frozen user-facing summary. | `folder_plan_to_frame`, `folder_plan_from_frame`, `prepare_folder` | Mixed native/frozen move tests compare the existing-folder and missing-folder actions and user-facing messages. | No standalone plan-frame oracle. |

## Tests

- `crates/pi-coding-agent/tests/server_move_folder.rs`
- `crates/pi-coding-agent/tests/server_command.rs`
- `crates/pi-coding-agent/tests/server_remote.rs`
