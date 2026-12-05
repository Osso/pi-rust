# Terminal OAuth login

Port pinned `e731bb033` `cli/login-command.ts` through the public AuthStorage/OAuth registry. [Trace](../porting/traceability/login-command.md).

## What it must do

- [x] Preserve dispatch/flag validation, provider ordering and exit codes, including empty provider ids; requested help writes usage to stdout while invalid invocation usage writes to stderr.
- [x] Forward auth/device/progress/prompt/manual/select callbacks with exact text and answers; save credentials with the frozen AuthStorage spread/key order.
- [x] Preserve buffered input CRLF splitting and a final bare carriage return.
- [x] Await optional browser opening without changing successful login on browser failure; open both OAuth auth URLs and device verification URLs. The default browser-cli argv/error text must match.
- [x] Use frozen default-Chalk stdout color capability for both success and error text.

## How it works

- [Module/source proof](../porting/traceability/login-command.md).
- [Persistence contract](auth-storage.md).

## Implementation inventory

- `crates/pi-coding-agent/src/cli/login_command.rs`: dispatch, input, callback bridge and browser helper.
- `crates/pi-coding-agent-models/src/core/auth_storage.rs`: public login and credential publication.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/login_command.rs` and `tests/support/login_command_oracle.rs`; the native tests assert both browser URLs and help output streams.
- `oracle/login-command-oracle.ts`: unchanged source command/storage/registry with private fixtures.

## Known gaps (current cycle)

- [x] Final Clippy and integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` passes (2026-12-04) and the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Node readline cursor editing/history and independent runtime scheduling, explicitly approved2026-10-25; OS/runtime fault shapes and pathological inputs under AGENTS.md. Prompts, answers, output and persistence are not excluded.
