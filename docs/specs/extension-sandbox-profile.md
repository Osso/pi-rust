# Extension sandbox profile

- [x] Runner and command-context setters use the runner's session/settings, independent of command-action binding or reset.
- [x] Reject missing settings, a session override on a non-persisted session, and an inherited profile outside session scope with frozen messages.
- [x] Persist a session override before applying it to live settings; configured global/project writes use the matching settings scope.
- [x] Update the current UI's bwrap status with its own theme; restricted profiles on unsupported platforms use the frozen error status.
- [x] Reject stale contexts before mutation; propagate persistence, settings and UI errors through existing carriers.
- [x] Sandboxed bash under `read-only` cannot write the workspace; under `workspace-write` it writes the workspace but not paths outside it. The sandbox root is read-only, so writes outside the mounts fail instead of landing in a discarded tmpfs; the fake HOME and `/tmp` stay writable. Proof: `crates/pi-coding-agent/tests/bwrap_profiles.rs`.
- [x] File operations run by the sandbox worker (write, mkdir, read) reject paths that leave the workspace: absolute or `..` paths, a symlink to an outside file, a new file under a symlinked outside directory, and a dangling symlink whose missing target lies outside. Each fails with a `sandbox path … escapes workspace` error and leaves the outside tree unchanged. Symlinks that resolve inside the workspace still work. Proof: `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/operation_tests.rs::worker_file_operations_never_leave_the_workspace_through_paths_or_symlinks`.
- [x] When the cwd is the work-tree root of a git worktree or submodule, the sandbox also binds its git common dir with the workspace's mode, so git reads work under `read-only` and commits work under `workspace-write`. From a subdirectory git sees no repository, because the rest of the work tree is not mounted and `git add -A` would otherwise record it as deleted. `workspace-write` also binds an existing `~/.worktrees` writable, so worktrees can be created there. Proof: `crates/pi-coding-agent/tests/bwrap_profiles.rs`.

Source: frozen `4f9e6f8a4` runner.ts:949–973. Proof: [traceability](../porting/traceability/extensions-runner.md#sandbox-setter-audit-2026-10-25).
