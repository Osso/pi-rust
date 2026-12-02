# Orchestrator cli

Port of frozen `packages/orchestrator/src/cli.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] rpc-stream stdin uses ECMAScript String.trim before parsing complete lines.
- [x] printHelp; pinned package version `1.0.0`; no args/help/version/unknown/usage: actual frozen subprocess stdout/stderr/exit codes compared byte-for-byte: cli.
- [x] getFlagValue; list/spawn/status/stop/rpc; printResponse: first-flag semantics, default cwd and JSON request/pretty response bytes compared to frozen: cli.
- [x] `rpc-stream` treats LF and clean stdin EOF as record boundaries. It forwards each valid command once, in order, skips blank records, and reports malformed final input on stderr without forwarding it. Stdin EOF does not close the socket: replies still reach stdout until the peer ends the stream.
- [x] `rpc-stream` writes socket text to stdout without waiting for a newline. It preserves a leading BOM and UTF-8 characters split across reads. At clean socket EOF it replaces an incomplete character with one U+FFFD and exits `0`. A socket read error does not emit the pending bytes; it reports the error on stderr and exits `1`.
- [x] At pin 258073c32, validate one-shot RPC commands and reject `extension_ui_response`; in rpc-stream, report invalid JSONL frames to stderr and continue with later valid frames. Exact source/Rust output and exit behavior pass in `cli.rs`.
- [x] Serve startup errors return exit 1 with frozen error text; SIGINT/SIGTERM, live IPC, and socket cleanup match in owned subprocesses: `cli_serve_process.rs`.

## How it works
- [Module traceability](../porting/traceability/orchestrator-cli.md)

## Implementation inventory
- `crates/pi-orchestrator/src/cli.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/cli.rs`: `rpc_stream_socket` compares real Unix-socket stdout, stderr and exit codes with the `77953a261` TypeScript behavior at the locked successor.
- `crates/pi-orchestrator/tests/supervisor.rs`

## Known gaps (current cycle)
No current-cycle gap remains for the audited CLI surface.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
