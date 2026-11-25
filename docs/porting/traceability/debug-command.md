# Coding-agent debug command traceability

Pinned source: `packages/coding-agent/src/cli/debug-command.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Rust: `crates/pi-coding-agent/src/cli/debug_command.rs`.

## Current-pin delta

**VERIFIED (pinned source diff):** The only change adds a throw when `args[2]` is `undefined` after the command has passed the three-element shape check.

**INFERRED (CLI path):** The production CLI passes arguments derived from `process.argv.slice(2)`, so this guard does not change normal command-line behavior. Rust takes `&[String]`; it cannot represent an `undefined` element, and its length check still rejects a missing session ID before indexing. The guard affects only a direct JavaScript call that violates the declared `string[]` shape. No Rust behavior change was needed.

## Observable behavior mapping

| TypeScript behavior | Rust proof location |
|---|---|
| Ignore non-`debug` argv; `--help`/`-h` writes usage to stdout and returns exit 0 | `handle_debug_command`; `prints_debug_command_help_successfully` |
| Invalid command shapes write usage to stderr and return exit 1 | `handle_debug_command`; `reports_missing_sessions_and_invalid_usage` |
| Require a health row with a PID and `checkStatus: "ok"`; otherwise write `Session <id> is not running.` and return exit 1 | `handle_debug_command`; `reports_missing_sessions_and_invalid_usage` |
| Build `<agentDir>/debug/<pid>.sock`; wrap attach failures and return exit 1 | `get_debug_socket_path`, `handle_debug_command`; `attaches_to_the_debug_socket_owned_by_the_exact_live_session`, `reports_attach_failures_with_the_source_message` |
| Send a JSON handshake, copy stdin to the Unix socket, and copy socket data to stdout until close | `attach_debug_repl_with_io`; `attach_returns_when_socket_closes_while_input_remains_open` |
| Propagate control-database read errors | `handle_debug_command`; `control_db_read_failures_propagate_instead_of_reporting_not_running` |

## Test evidence

**VERIFIED (Node v26.11.1):** The pinned `test/debug-command.test.ts` suite passes 2/2 (`/tmp/pi-rust-repin2/cli/logs/debug-command-source-node-26.11.1.log`).

**VERIFIED (Rust):** `cargo test -p pi-coding-agent --test suite_core_1 debug_command:: -- --nocapture` passes 5/5, and `cargo test -p pi-coding-agent --lib cli::debug_command::tests::attach_returns_when_socket_closes_while_input_remains_open -- --exact --nocapture` passes 1/1 (`/tmp/pi-rust-repin2/cli-console/debug-five-final.log`, `/tmp/pi-rust-repin2/cli-console/debug-live-final.log`). The live test asserts the exact `{pid,sessionId}` handshake line, stdin payload, socket reply, and return before stdin EOF.

**VERIFIED (Clippy):** `cargo clippy -p pi-coding-agent --all-targets --no-deps -- -D warnings` passes. The same command without `--no-deps` is blocked by the pre-existing `clippy::result_large_err` at `crates/pi-ai/src/api/openai_codex_responses.rs:1222`; this lane does not change that dependency.

**VERIFIED (environment):** This worktree had no `target` directory before the first native run; after the cold build, the five cases execute in 0.03 seconds and Cargo reports a warm build in 0.44 seconds. **INFERRED (prior timeout):** The recorded 240-second attempt timed out during cold compilation, not in a test or command; no runtime hang was reproduced.

## Gaps

- approved: `core/debug-repl.ts` remains the `node:vm` evaluation-server gap (AGENTS.md, user decision 2026-10-18). Only its pure `getDebugSocketPath` helper is represented.
- **VERIFIED (native socket test):** The client handshake and both stdio directions now have live Unix-socket coverage. The unported Node REPL server remains covered by the approved gap above.
- `attach_debug_repl` still blocks while reading socket output, matching the source foreground operation; its input-forwarder thread no longer delays socket close or error completion.

## Discrepancies

No current-pin CLI discrepancy remains. The added JavaScript guard applies only to a direct call with an array that violates the declared `string[]` contract; Rust's `&[String]` API cannot express that input.

**FIXED (pre-existing Rust parity bug):** `attach_debug_repl` joined its stdin-copy thread after socket close and socket error, while TypeScript cleans up and resolves/rejects without waiting for stdin EOF. The new process-lifetime test failed after 2.00 seconds before the fix and passes in 0.01 seconds after it (`/tmp/pi-rust-repin2/cli-console/debug-live-red2.log`, `/tmp/pi-rust-repin2/cli-console/debug-live-final.log`).
