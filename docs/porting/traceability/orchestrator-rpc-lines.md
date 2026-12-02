# Orchestrator RPC lines — `440651182`

`packages/orchestrator/src/rpc-lines.ts::readRpcLines` → `crates/pi-orchestrator/src/rpc_lines.rs::RpcLines::next`. Applies only to [CLI stdin](../../specs/orchestrator-cli.md) and [child stdout](../../specs/orchestrator-rpc-process.md), not the IPC server's socket framing.

| Source behavior | Behavioral proof |
|---|---|
| Decode UTF-8 across reads; split only at LF | `cli::rpc_stream_socket::forwards_final_command_once_and_accepts_the_late_reply_in_both_directions` splits `中` and retains U+2028 inside the JSON string. `verifier_regressions::inherited_pipes_deliver_final_reply_before_close` splits the child reply across pipe writes. |
| Trim each record with ECMAScript `trim`; skip empty records | `cli::rpc_stream_reports_malformed_final_stdin_record_and_receives_replies` exercises blank Unicode whitespace and BOM-padded input; `frame_whitespace` covers child stdout. |
| Emit the last nonblank record once at clean EOF, without requiring LF | CLI fixture checks exact command bytes in both directions, including the encoder's final LF. `rpc_process::child_jsonl_eof_and_utf8_decoding_match_frozen_node_streams` compares a valid final reply, malformed final JSON, invalid UTF-8, and stderr against the actual TypeScript process wrapper. |

Rust retains bytes between reads, so it can decode a complete record at LF or clean EOF. It does not synthesize a record on a read error. OS pipe fault shapes and independent producer scheduling races are outside this proof.
