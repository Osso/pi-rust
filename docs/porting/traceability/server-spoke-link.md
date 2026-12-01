# server-spoke-link.ts

Source: `packages/coding-agent/src/cli/server-spoke-link.ts` at pin `0da55c1d3`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `reconnectDelay` | `cli::server_spoke_link::reconnect_delay` | **VERIFIED (pinned TypeScript + Rust):** `spoke_reconnect_delay_matches_frozen_full_jitter_and_cap` checks the lower/upper jitter bounds and the 30-second cap through the source oracle. |
| `startSpokeLink` command validation and spawn | `start_spoke_link`, `run_link_child`, `spawn_link_child` | **VERIFIED (Rust process boundary):** `spoke_link_retries_after_exit_and_routes_tagged_client_frames` starts a child that exits once, then acknowledges the retry and routes a tagged hello command. Empty commands fail before spawn. |
| Client creation and frame routing | `client_for`, `read_hub_output`, `dispatch_hub_frame`, and `server_command_handlers::dispatch_command` | **VERIFIED (Rust process boundary):** the spoke test checks that the returned hello response keeps the hub client ID and matches the pinned command handler. `spoke_dispatches_a_final_prompt_before_client_closed_in_the_same_read` sends both frames in one socket write and observes the worker's successful prompt response. The spoke captures the attachment inline, then handles `client_closed` without waiting for the worker reply. `server_hub` tests cover hub-side cleanup and pending request removal. Reciprocal native/frozen move tests exercise `link_request` calls and correlated responses over this link. |
| Ack, rejection, malformed frames, and close | `dispatch_hub_frame`, `dispatch_hub_object`, `finish_link_child`, `wait_for_child_close`, and `drop_client` | **VERIFIED (whole-module audit):** acknowledgements reset retry attempts; refusal and invalid frames terminate the child; close drops each local client; stop sends SIGTERM and blocks reconnection. The process fixture checks exit, retry, routing, and stop. `invalid_frame_preview_uses_javascript_utf16_slice` checks frozen 200-unit diagnostic clipping. |
| Spoke `link_hello.home` and load reports | `server_daemon::launch_configured_spoke`, `acknowledge_hub_link`, `start_load_reports`, `sample_load`, and `send_load_report` | **VERIFIED:** `link_hello.home` comes from the daemon; after `link_hello_ack`, the spoke reports load and starts a five-second timer. The real native/frozen hub-spoke test in [server-load](server-load.md) checks load reaches either hub implementation. The task stops when the child link closes. Linux load source only; see the non-Linux gap in [server-load](server-load.md). |
| Output queue and stream failures | `server_wire::FrameWriteQueue` | **VERIFIED (Rust):** the queue test checks the aggregate cap across two valid frames; server wire tests compare per-frame encoding limits with the frozen writer. |

**GAP:** Windows child-process and socket behavior is not implemented or tested. No new dependency was added.

## Re-pin 293fea626 — 20f811c34

The pinned `opened`, `linkFrame`, and `closed` handlers map to `SpokeLinkState.relay`: accepted hello starts (or replaces) the spoke relay using the hub host ID; client-free relay frames go to it; child close drops it before reconnect. Existing retry, tagged client and stop tests are retained. `real_hub_and_spoke_daemons_transfer_mail_and_channel_messages_over_one_link` exercises a real connector and both endpoints.
