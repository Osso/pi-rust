# server-wire.ts

Source: `packages/coding-agent/src/cli/server-wire.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `MAX_FRAME_BYTES` | `cli::server_wire::MAX_FRAME_BYTES` and `FrameWriteQueue` | **VERIFIED (pinned source and Rust tests):** `server_decoder_rejects_frames_above_the_frozen_limit` checks receive size; `server_encoder_rejects_frames_above_the_frozen_output_limit` checks the exact per-frame error; `aggregate_queue_limit_rejects_two_valid_frames_before_the_writer_drains` checks aggregate 64 MiB accounting. |
| `serverHostId` | `cli::server_wire::server_host_id` | `server_host_and_socket_paths_match_the_pinned_typescript_helpers` checks the configured host ID against the pinned source. |
| `socketPath` | `cli::server_wire::socket_path` | `server_host_and_socket_paths_match_the_pinned_typescript_helpers` checks `$XDG_RUNTIME_DIR/pi/server.sock`; `server_socket_path_rejects_missing_and_empty_runtime_directories` checks both error cases and the exact frozen message. |
| `errorMessage` | `cli::server_wire::error_message` | Uses the native error message; JS-only coercion of arbitrary non-Error values has no native carrier. |
| `writeFrame` | `cli::server_wire::encode_frame`, `FrameWriteQueue::enqueue`, and `write_frame_bytes` | **VERIFIED (pinned source and Rust tests):** `server_frames_match_the_pinned_typescript_encoder_and_decoder` compares exact JSONL output and feeds Rust output to the pinned decoder; the oversized-frame and aggregate queue tests cover per-frame and cumulative output limits. |
| `readFrames` | `cli::server_wire::FrameDecoder::push` | `server_protocol.rs` compares source-to-Rust frame decoding, including UTF-8 split across chunks, and checks CRLF, blank lines, invalid JSON, arrays, and the receive limit. Stream error handling is covered at the daemon boundary. |

Re-pin `eee8af1b5` moves `defaultHubCommand` from the daemon to the wire module. Native framing and the default SSH helper live in `pi_coding_agent_base::server_wire`, shared by the daemon, spoke link and remote tool/child client. `default_hub_command_matches_frozen_server_wire` compares the argv against the newly exported source helper.

No new dependency was added. The TS source remains read-only.

- 42e8ca4cd: `FrameDecoder` uses the shared linear LF splitter and emits valid records before an oversized tail fails. Completed frames are trimmed for blank detection, measured after CR stripping; incomplete frames use the pending decoded byte count. `server_protocol` retains source/native reciprocal framing, adds U+2028/U+2029 and the native 40 MB/64 KiB chunk case, and checks a valid frame preceding the oversized tail.

Bug hunt 2026-11-29: `socket_path` uses `node_join` like frozen `path.join` (normalizes `..`, `//`, `.`). Proof: `server_socket_path_normalizes_the_runtime_directory_like_path_join`.
