# RPC tool detachment

Source: `packages/coding-agent/src/modes/rpc/rpc-detach.ts` (58ecce8b0 at 293fea626).

| Source | Rust | Behavioral proof |
| --- | --- | --- |
| `detachRunningTool`: no running handle → false; otherwise return detach callback outcome | `rpc_detach::detach_running_tool`, `rpc_mode/input.rs` | `repin5_rpc_detachment_idle_matches_frozen`, `repin5_rpc_detaches_registered_running_handle_like_frozen` |
| Successful response `data.detached` | `RpcClient::detach_running_tool` | `repin5_rpc_client_decodes_detachment_from_frozen_server` |
