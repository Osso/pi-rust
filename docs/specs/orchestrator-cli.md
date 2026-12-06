# Orchestrator cli

Port of frozen `packages/orchestrator/src/cli.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] rpc-stream stdin uses ECMAScript String.trim before parsing complete lines.
- [x] Print help, package version `1.0.0`, unknown-command diagnostics and usage with the appropriate exit codes.
- [x] Parse list/spawn/status/stop/rpc with first-flag semantics and default cwd; send the expected JSON request and print the pretty response.
- [x] `rpc-stream` treats LF and clean stdin EOF as record boundaries. It forwards each valid command once, in order, skips blank records, and reports malformed final input on stderr without forwarding it. Stdin EOF does not close the socket: replies still reach stdout until the peer ends the stream.
- [x] `rpc-stream` writes socket text to stdout without waiting for a newline. It preserves a leading BOM and UTF-8 characters split across reads. At clean socket EOF it replaces an incomplete character with one U+FFFD and exits `0`. A socket read error does not emit the pending bytes; it reports the error on stderr and exits `1`.
- [x] Validate one-shot RPC commands and reject `extension_ui_response`; in rpc-stream, report invalid JSONL frames to stderr and continue with later valid frames.
- [x] Serve startup errors return exit 1 with an error diagnostic; SIGINT/SIGTERM stop live IPC and clean up the socket.

## How it works
- [Module traceability](../porting/traceability/orchestrator-cli.md)

## Implementation inventory
- `crates/pi-orchestrator/src/cli.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/cli.rs::rpc_stream_socket::forwards_final_command_once_and_accepts_late_reply_after_stdin_eof`: exact command and response bytes over a Unix socket.
- `crates/pi-orchestrator/tests/cli.rs::rpc_stream_socket::skips_invalid_records_and_reports_malformed_final_input`: blank/invalid record handling, final JSON diagnostic and valid command delivery.
- `crates/pi-orchestrator/tests/cli.rs::rpc_stream_socket::{preserves_split_utf8_and_replaces_eof_tail,reports_read_error_without_flushing_utf8_tail}`: exact stdout, stderr and exit codes for clean EOF and reset.
- `crates/pi-orchestrator/tests/cli.rs::{cli_actions_preserve_first_flags_usage_and_json,parity_unknown_command_prints_diagnostic_before_usage}`: native argument and unknown-command behavior.
- `crates/pi-orchestrator/tests/cli_serve_process.rs::cli_help_version_unknown_and_usage_exit_codes`: exact help/version/usage, stdout, stderr and process exit codes, including no arguments and both help and version aliases.
- `crates/pi-orchestrator/tests/cli_serve_process.rs::cli_one_shot_requests_and_pretty_responses`: exact JSONL requests for list/spawn/status/stop/rpc, default cwd, repeated and missing flags, and pretty-printed response bytes.
- `crates/pi-orchestrator/tests/cli_serve_process.rs::cli_one_shot_rpc_rejects_invalid_commands`: exact validation diagnostics and exit 1 for non-object, empty type, malformed JSON and `extension_ui_response`.
- `crates/pi-orchestrator/tests/cli_serve_process.rs::{cli_serve_startup_error_exits_one,cli_serve_sigint_stops_ipc_and_removes_socket,cli_serve_sigterm_stops_ipc_and_removes_socket}`: exact startup error, live list IPC, signal exit 0, stopped IPC and removed socket. The owned child invokes the native library CLI entry, since there is no standalone orchestrator binary.
- `crates/pi-orchestrator/tests/supervisor.rs::{parity_serve_creates_normalized_socket_parent,serve_startup_cleanup_and_idempotent_shutdown}`: native serve startup, IPC, failed-start cleanup and idempotent shutdown.

## Known gaps (current cycle)
- None for the requirements above. Native tests cover the cases removed by 5885d8c56 at the approved library CLI boundary.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
