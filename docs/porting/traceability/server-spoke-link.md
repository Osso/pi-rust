# server-spoke-link.ts

Source: `packages/coding-agent/src/cli/server-spoke-link.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `reconnectDelay` | `cli::server_spoke_link::reconnect_delay` | **VERIFIED (pinned TypeScript + Rust):** `spoke_reconnect_delay_matches_frozen_full_jitter_and_cap` checks the lower/upper jitter bounds and the 30-second cap through the source oracle. |
| `startSpokeLink` command validation and spawn | `start_spoke_link`, `run_link_child`, `spawn_link_child` | **VERIFIED (Rust process boundary):** `spoke_link_retries_after_exit_and_routes_tagged_client_frames` starts a child that exits once, then acknowledges the retry and routes a tagged hello command. Empty commands fail before spawn. |
| Client creation and frame routing | `client_for`, `read_hub_output`, `dispatch_hub_frame`, and `server_command_handlers::handle_command` | **VERIFIED (Rust process boundary):** the spoke test checks that the returned hello response keeps the hub client ID and matches the pinned command handler. `server_hub` tests cover hub-side `client_closed` cleanup and pending request removal. |
| Ack, rejection, malformed frames, and close | `dispatch_hub_frame`, `finish_link_child`, `wait_for_child_close`, and `drop_client` | **VERIFIED (whole-module audit):** acknowledgements reset retry attempts; refusal and invalid frames terminate the child; close drops each local client; stop sends SIGTERM and blocks reconnection. The process fixture checks exit, retry, routing, and stop. `invalid_frame_preview_uses_javascript_utf16_slice` checks frozen 200-unit diagnostic clipping. |
| Output queue and stream failures | `server_wire::FrameWriteQueue` | **VERIFIED (Rust):** the queue test checks the aggregate cap across two valid frames; server wire tests compare per-frame encoding limits with the frozen writer. |

**GAP:** Windows child-process and socket behavior is not implemented or tested. No new dependency was added.
