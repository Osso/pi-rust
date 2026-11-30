# coding-agent git-worktree traceability

Pinned source: `packages/coding-agent/src/utils/git-worktree.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Differential proof: request `26011` executes the real pinned module with an injected executor across 10 cases (reuse, creation, master fallback, missing base, non-repository, stderr/stdout/message error formatting, CRLF output, spaces). Behavioral tests: `crates/pi-coding-agent/tests/git_worktree.rs` includes mock cases plus real git worktree creation/reuse.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `git-worktree.ts:7-12` | `WorktreeStartupError` | `utils::git_worktree::WorktreeStartupError`; focused equality test |
| `git-worktree.ts:14-26` | Default executor runs `git` in cwd and wraps failures | `ProcessGitExec`; focused non-zero exit test |
| `git-worktree.ts:32-49` | Error text prefers trimmed stderr, then stdout, then message | `format_git_error`; differential cases 6-8 |
| `git-worktree.ts:51-61` | Remove only the final line ending from successful output; executor failures become startup errors | `git_output_args`, `strip_terminal_line_ending`; trailing-space real-git tests |
| `git-worktree.ts:63-69` | Parse worktree records, preserve path whitespace, and ignore records marked prunable | `parse_worktree_paths`; mock prunable case and real trailing-space root test |
| `git-worktree.ts:71-83` | Prefer full `refs/remotes/origin/main`, then `refs/remotes/origin/master`, else a fixed error | `resolve_base_ref`; exact argv and local `origin/main` shadowing tests |
| `git-worktree.ts:85-113` | Target is `dirname(repo)/basename(repo)-name`; reuse an existing worktree; otherwise add from the base ref | `resolve_worktree_with_exec`; differential cases and real git test |

## Re-pin delta: ref names and whitespace

The 258073c32 source queries full remote-tracking ref names, strips only one final line ending, keeps whitespace in worktree paths, and skips prunable records. Added behavioral cases cover a local `origin/main` shadowing the remote ref, a repository root ending in a space, and a prunable registered path. `suite_core_3 git_worktree::` passes 12 tests and common-pin differential `26011` passes. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Re-pin delta: validate worktree names

VERIFIED (e731bb033 diff, commit `6e2343581`): `resolveWorktree` rejects an empty name or a name containing `/` before it resolves the repository or invokes Git. The error includes `JSON.stringify(name)` and the fixed “use a non-empty name without \"/\"” guidance. Rust performs the same early validation and preserves the exact message.

VERIFIED (behavioral proof): `suite_core_3 git_worktree::` passes 13 tests, including empty and slash-containing names with zero Git calls; the existing 10-case current-pin differential remains part of the same target.

## Discrepancies

- The source API is async and accepts an optional executor. Rust exposes sync `resolve_worktree` (process executor) and `resolve_worktree_with_exec` (injected trait).
- `execFile` maps to `std::process::Command`; Windows `cross-spawn` behavior is not ported.

## Proof inventory

- Focused cases: 12.
- Differential request: `26011`, 10 cases.
- Bug-hunt fix (w29): git spawn failures use the Node text `spawn git ENOENT`; test `spawn_failures_use_the_node_spawn_error_text`.
