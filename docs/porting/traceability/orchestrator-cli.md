# Orchestrator cli

Source: `packages/orchestrator/src/cli.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/cli.rs`.
Status: **done** for the pinned CLI contract. Prior-pin proof: [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| printHelp; pinned package version `1.0.0`; no args/help/version/unknown/usage | actual frozen subprocess stdout/stderr/exit codes compared byte-for-byte: cli |
| getFlagValue; list/spawn/status/stop/rpc; printResponse | first-flag semantics, default cwd and JSON request/pretty response bytes compared to frozen: cli |
| rpcStream stdin | [Shared LF/EOF reader](orchestrator-rpc-lines.md); cross-language socket and pipe test checks both ordered commands, exactly one LF per command, replies after stdin EOF, output bytes and exit 0: `cli::rpc_stream_socket::forwards_final_command_once_and_accepts_the_late_reply_in_both_directions` |
| rpcStream socket UTF-8 (`77953a261`, `8ab6a4817`) | `tests/cli.rs::rpc_stream_socket` compares exact pinned TypeScript/Rust stdout, stderr, and exit code in separate clean EOF and Linux `ECONNRESET` fixtures. |
| main serve and native propagated errors | Approved library run entry returns code rather than exiting; owned native/frozen subprocesses prove normal SIGINT/SIGTERM, live IPC, socket removal, and exact startup-error message/exit1. |

## Re-pin audit — 258073c32

The pinned source uses `parseRpcClientMessage` for one-shot and streamed RPC input. One-shot `extension_ui_response` is rejected; invalid stream frames are written to stderr and skipped. Native parser and CLI paths are updated. **VERIFIED (Node v26.11.1):** `cargo test -p pi-orchestrator --test cli` passes 5/5, including one-shot validation and invalid-stream-frame continuation; `cli_serve_process` passes 2/2 with one ignored child helper. Exact package-version output is `1.0.0`.

## Parity fix at `0da55c1d3`

- `parity_unknown_command_prints_diagnostic_before_usage` checks exit 1 and exact merged output for `stats`. The native CLI flushes the stderr diagnostic before it writes usage to stdout.

## Socket UTF-8 — `77953a261`, `8ab6a4817`

The [`77953a261` delta lock](../delta-lock.json) records the unchanged CLI and upstream regression at `ca9ba92c48d03076d76e603d41c170fc814e9c91`. The pinned CLI uses `socket.setEncoding("utf8")`; Rust uses the shared Node decoder's prefix rule to keep partial sequences out of live stdout. Both current socket fixtures preserve a leading BOM and split a valid `é` across writes: the peer waits for stdout before it sends the continuation byte.

| Socket termination | Current fixture and expected output |
|---|---|
| Clean EOF | `preserves_split_utf8_and_replaces_eof_tail` ends with `F0 9F 92` (an incomplete four-byte sequence). Stdout ends with one U+FFFD, stderr contains only the connection notice, and the CLI exits `0`. |
| Linux reset | `reports_read_error_without_flushing_utf8_tail` ends with `ED A0` (an already-invalid prefix of the indicated three-byte sequence). The CLI drops those pending bytes without emitting U+FFFD, prints `read ECONNRESET` after the connection notice, and exits `1`. |

**Historical `77953a261` proof:** Both socket tests matched the TypeScript expectations, then failed against Rust (`caf��`; an extra U+FFFD on reset). After the fix, `cargo test -p pi-orchestrator --test cli` passed 8/8 with Node v26.13.0. The reset fixture now uses `ED A0` rather than the clean EOF fixture's tail.

## Explicit proof gaps
- Process-global CLI serve and error behavior is now proved in cli_serve_process.rs; the only ignored function is its parent-invoked child helper.

`rpc_stream_reports_malformed_final_stdin_record_and_receives_replies` additionally compares BOM-padded commands and whitespace-only frames (ECMAScript non-ASCII whitespace set) against the frozen CLI. Replacing JS trim with Rust trim is killed. Negative CLI Unicode frames are not separately proved.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).

New native CLI embedding/signal proof: `cli_serve_process::cli_serve_signals_match_frozen` runs the actual frozen CLI and native run_cli in owned subprocesses. It compares startup log bytes and live list IPC, then verifies SIGINT/SIGTERM exit0 and socket removal. Process-global signal work has a standalone target; its only ignored function is the parent-invoked child helper. GREEN at bb6b06de0 (`/tmp/runtime-services-green-cli-serve.log`).

Whole frozen module re-read in the runtime-services lane (2026-10-25). No platform-fault or event-scheduling equivalence is claimed.
