# Terminal OAuth login

Terminal OAuth login uses the public AuthStorage/OAuth registry. [Trace](../porting/traceability/login-command.md).

## What it must do

- [x] Preserve dispatch/flag validation and exit codes, including empty provider ids; requested help writes usage to stdout while invalid invocation usage writes to stderr.
- [x] Preserve provider ordering.
- [x] Forward auth/device/progress/prompt/manual/select callbacks with exact text and answers.
- [x] Save credentials with type and provider properties in their declared order.
- [x] Preserve buffered input CRLF splitting and a final bare carriage return.
- [x] Await optional browser opening without changing successful login on browser failure; open both OAuth auth URLs and device verification URLs. The default browser-cli argv/error text must match.
- [x] Use stdout color capability for both success and error text.

## How it works

- [Module/source proof](../porting/traceability/login-command.md).
- [Persistence contract](auth-storage.md).

## Implementation inventory

- `crates/pi-coding-agent/src/cli/login_command.rs`: dispatch, input, callback bridge and browser helper.
- `crates/pi-coding-agent-models/src/core/auth_storage.rs`: public login and credential publication.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/login_command.rs` — dispatch, help output streams, exact interaction text/answers, persistence, both browser URLs, default browser argv/error, and terminal/piped input including the final bare carriage return.

- `login_command_provider_order_and_select_credentials` — exact built-in and registered provider list order, numeric prefix, option ID, default, invalid and empty-options selection, and complete serialized credential bytes at the CLI command boundary.
- `login_error_color_follows_stdout_tty_not_stderr` — real `pi login` process with stdout on a PTY and stderr redirected, and the reverse; exact ANSI error text and exit code.

## Known gaps (current cycle)

- [x] Final Clippy and integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` passes (2026-12-04) and the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Node readline cursor editing/history and independent runtime scheduling, explicitly approved2026-10-25; OS/runtime fault shapes and pathological inputs under AGENTS.md. Prompts, answers, output and persistence are not excluded.
