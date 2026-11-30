# coding-agent shell traceability

Pinned source: `packages/coding-agent/src/utils/shell.ts` at `258073c32c31095f6c887f64585f3820893aa130`.
Rust: `crates/pi-coding-agent-base/src/utils/shell.rs`.
Tests: `crates/pi-coding-agent/tests/shell.rs` (6 cases) plus unit tests for Bash-path lookup, the WSL path predicate, and shutdown signal helpers.

Differential test skipped: behavior depends on the host filesystem (`/bin/bash`), `PATH` probes, and
process signals; proven behaviorally at the real boundary.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `shell.ts:14-17` | Legacy WSL bash shim detection (drive-letter `Windows\System32|Sysnative\bash.exe`) | `is_legacy_wsl_bash_path`; unit test `legacy_wsl_bash_predicate_matches_only_the_shim` |
| `shell.ts:19-21` | Shim transports commands over stdin (`-s`), others use `-c` | `get_bash_shell_config`, `CommandTransport`; unit + `legacy_wsl_bash_paths_transport_commands_over_stdin` |
| `shell.ts:23-56` | `which bash` (Unix) / `where bash.exe` (Windows) probe | `find_bash_on_path`; `shell_config_prefers_bin_bash_then_the_custom_path` |
| `shell.ts:58-118` | Explicit shell, Windows Git Bash locations, `/bin/bash`, PATH, `sh` fallback; error texts | `get_shell_config`; `shell_config_*` tests |
| `shell.ts:120-132` | `getShellEnv` prepends the managed bin dir to `PATH` (case-insensitive key) | `get_shell_env` |
| `shell.ts:134-170` | `sanitizeBinaryOutput` keeps `\t\n\r`, drops other C0 and U+FFF9..U+FFFB | `sanitize_binary_output`; `sanitize_binary_output_drops_control_and_format_characters` |
| `shell.ts:176-180` | Detached children use separate process groups and need tracking for parent shutdown | `track_detached_child_pid`; process-group lifecycle tests |
| `shell.ts:182-185` | Use SIGINT/SIGTERM on Windows; add SIGHUP elsewhere | `shutdown_signals`; tests both platform lists and the current target selection |
| `shell.ts:187-191` | Map SIGINT to 130, SIGHUP to 129, and other signals to 143 | `signal_exit_code`; tests SIGINT, SIGHUP, SIGTERM, and another signal |
| `shell.ts:193-205` | Track, untrack, and kill all detached children | `track_detached_child_pid`, `untrack_detached_child_pid`, `kill_tracked_detached_children`; `tracked_detached_children_are_killed_together` |
| `shell.ts:211-236` | Kill the process group, falling back to the process | `kill_process_tree` via `rustix::process::kill_process_group`; `kill_process_tree_terminates_the_process_group` |

## Gaps

- `getShellEnv` has no focused test because it reads the process environment; the PATH merge is a
  direct transcription and is exercised by the Windows stdin transport unit path.
- Windows branches (`where`, Git Bash locations, `taskkill`) are compiled but not exercised on this
  Linux host.

## Callers

- `print-mode.ts` and `rpc-mode.ts` are CLI-lane-owned. That lane will consume these helpers for SIGINT and repeated-signal handling; this utility slice does not edit those mode handlers.

## Discrepancies

- The Windows kill path uses `rustix` (Unix) or `taskkill`-free `TerminateProcess`-style semantics are not implemented; on Windows `kill_process_tree` sends SIGKILL through `rustix`, which rustix maps to `TerminateProcess` for the process only, not the tree. Documented gap for Windows.

## Proof inventory

- Focused cases: 6 integration + 4 unit.
- Bug-hunt fix: `getShellEnv` prepends the bin dir to PATH verbatim (empty entries kept; unchanged when present); `findBashOnPath` uses the 5000 ms spawnSync timeout. Test `shell_env_keeps_empty_path_entries`.
