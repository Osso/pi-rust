# server-wire.ts

Source: `packages/coding-agent/src/cli/server-wire.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `MAX_FRAME_BYTES` | `cli::server_wire::MAX_FRAME_BYTES` | `server_decoder_rejects_frames_above_the_frozen_limit` checks the 64 MiB receive limit and exact error message. Output-limit testing remains open. |
| `serverHostId` | `cli::server_wire::server_host_id` | `server_host_and_socket_paths_match_the_pinned_typescript_helpers` checks the configured host ID against the pinned source. |
| `socketPath` | `cli::server_wire::socket_path` | The same source differential checks `$XDG_RUNTIME_DIR/pi/server.sock`; missing/empty-variable failure is not yet tested. |
| `errorMessage` | `cli::server_wire::error_message` | Uses the native error message; JS-only coercion of arbitrary non-Error values has no native carrier. |
| `writeFrame` | `cli::server_wire::encode_frame` | `server_frames_match_the_pinned_typescript_encoder_and_decoder` compares exact JSONL output and feeds Rust output to the pinned decoder. Output-limit test remains open. |
| `readFrames` | `cli::server_wire::FrameDecoder::push` | `server_protocol.rs` compares source-to-Rust frame decoding, including UTF-8 split across chunks, and checks CRLF, blank lines, invalid JSON, arrays, and the receive limit. Stream error handling is covered at the daemon boundary. |

No new dependency was added. The TS source remains read-only.
