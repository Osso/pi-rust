# claude-memory-session-end traceability

Source: `packages/coding-agent/extensions/claude-memory-session-end/src/index.ts` (61 lines).
Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/claude_memory_session_end.rs`.
Tests: unit tests in that module (`launches_index_file_detached_and_logs_the_start`,
`logs_spawn_failures_without_failing`) and
`crates/pi-coding-agent/tests/bundled_extensions_context.rs`
(`claude_memory_session_end_skips_ephemeral_sessions`).

| Source symbol / branch | Rust item | Proof |
| --- | --- | --- |
| `formatLogLine` (`new Date().toISOString()`) | `format_log_line`, `utils::iso_time::now_iso_string` | log assertion |
| `appendLogLine` (mkdir recursive, append) | `append_log_line` | log assertion |
| `reportLaunchFailure` (message + fallback console.error) | `report_launch_failure` | spawn-failure test |
| `launchIndex` cache path (`XDG_CACHE_HOME` or `~/.cache`) | `launch_index` via `pi_js_compat::process_env` | implementation |
| open log, write start line, detached spawn, ignore spawn error | `launch_index_with` | unit tests with injected executable |
| `session_shutdown` skips absent paths and transcript files that do not exist | handler, `launch_index_if_transcript_exists` | `claude_memory_session_end_skips_ephemeral_sessions`, `skips_missing_transcripts_and_launches_for_existing_files` |
| `PI_CLAUDE_MEMORY_SESSION_END_HOOK` legacy env | unused in source | source ignores it (test sets it) |

Gaps / discrepancies:
- The executable is `/usr/local/bin/claude-memory` on every host (moved from `~/.cargo/bin` 2026-12-30).
  Tests call `launch_index_with` with a fake script; the extension itself never runs
  the real binary in tests.
- Detach uses `process_group(0)`; Node `detached: true` also calls `setsid`.
- When `HOME` is unset the fallback cache path is `/.cache`; Node's `os.homedir()`
  resolves the passwd entry instead. Documented edge case.

## Re-pin 258073c32 audit

The TS now checks `child.pid` immediately after `spawn()` and logs a failure if no process started. Rust `Command::spawn()` returns `Err` synchronously on launch failure, which `launch_index_with` logs before returning; successful spawn returns a child process. Existing success and missing-executable tests cover those native outcomes. No separate no-PID state exists in this Rust API.

## Re-pin `e731bb033` audit (2026-11-26)

**VERIFIED (frozen source diff + Rust tests):** session shutdown returns when `getSessionFile()` is absent or `existsSync(sessionFile)` is false. Rust checks the transcript path before it calls the indexer. `skips_missing_transcripts_and_launches_for_existing_files` passes and records zero launches for a missing file and one for an existing file; `claude_memory_session_end_skips_ephemeral_sessions` passes 1/1.

Bug hunt 2026-11-29: (1) the index helper is reaped off-thread after it exits (Node child watcher), so no zombie stays. Proof: `reaps_the_index_helper_after_it_exits`. (2) With XDG_CACHE_HOME unset, the log directory comes from `os.homedir()` (HOME, else passwd). Covered by node_os homedir tests. Gap: the frozen synchronous "spawn ... started no process" log line is a Node pid quirk. The Rust log keeps only the ENOENT spawn error.
