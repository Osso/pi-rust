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
| Send a JSON handshake, copy stdin to the Unix socket, and copy socket data to stdout until close | `attach_debug_repl`; no live transport test in `tests/debug_command.rs` |
| Propagate control-database read errors | `handle_debug_command`; `control_db_read_failures_propagate_instead_of_reporting_not_running` |

## Test evidence

**VERIFIED (Node v26.11.1):** The pinned `test/debug-command.test.ts` suite passes 2/2 (`/tmp/pi-rust-repin2/cli/logs/debug-command-source-node-26.11.1.log`).

**VERIFIED (test inventory):** `tests/debug_command.rs` contains five native cases for help, attach selection, invalid/missing sessions, attach failure, and control-database failure. **UNVERIFIED (current execution):** `cargo test -p pi-coding-agent --test suite_core_1 debug_command:: -- --nocapture` timed out after 240 seconds and produced no result. Run the native cases at the integration gate; do not count the timed-out attempt as a pass.

## Gaps

- **VERIFIED (test inventory):** The command tests inject the attach callback; they do not exercise the live Unix-socket handshake or stdio copy path.
- `core/debug-repl.ts` remains the documented `node:vm` gap. Only its pure `getDebugSocketPath` helper is represented; the REPL server stays unported.
- `attach_debug_repl` uses blocking std I/O inside the async default; the CLI awaits it as its sole foreground operation.

## Discrepancies

No CLI-observable discrepancy was found at pin `258073c32`. The added JavaScript guard applies only to a direct call with an array that violates the declared `string[]` contract; Rust's `&[String]` API cannot express that input.
