# RPC information-command traceability

Frozen source: `packages/coding-agent/src/modes/rpc/rpc-info.ts` at `4d836f6c5` in [source-lock.json](../source-lock.json). The native handlers are in `crates/pi-coding-agent/src/modes/rpc/rpc_mode/info.rs`; command ingress remains in `rpc_mode/input.rs`, which uses `dispatch_info`'s match as the sole information-command classifier.

## Command map

| Frozen command | Native behavior | Proof |
|---|---|---|
| `call_tool` | Call the active tool with `rpc-tool:<id or call>`; return `{result}` on success and the existing RPC error response on lookup/gate failure. | `rpc_call_tool_matches_frozen_success_and_inactive_responses` checks complete frozen/native response lines. |
| `get_tools` | Return only active tools as `{name, description}` records. | `rpc_info_commands_match_frozen_wire_data` compares frozen/native output. |
| `get_extensions` | Return loaded extension paths and load errors; omit other extension fields. | Same process differential; includes empty extension and error lists. |
| `get_changelog` | Parse the package changelog, normalize links, and return the frozen empty-result message when there are no entries. | Same process differential using the pinned changelog in the native fixture. |
| `get_keybindings` | Read the effective keybindings and shortcuts; `serialize_keybindings` and `serialize_shortcuts` produce the same objects without further I/O. A resolved binding with one key is a string; zero or multiple keys are arrays. | Same process differential compares the full default object. The Rust map uses the effective key count, matching `KeybindingsManager.getResolvedBindings()`. |
| `get_scoped_models`, `set_scoped_models` | Return `{models:[{provider,id,thinkingLevel?}]}`; accept only string-ID arrays and return the frozen validation response otherwise. | Same process differential covers empty, set, and read-back cases. |
| `get_project_trust`, `set_project_trust` | Read or write the current-cwd decision and return `{cwd, decision, path}`. | Same process differential covers unset, trusted, and read-back states. |
| `continue` | Abort when already streaming with no queued messages; otherwise start the continuation/interrupt and respond at run start, or report a pre-start failure. | Empty-session case: `rpc_info_commands_match_frozen_wire_data`. Restored-session continuation: `rpc_mode_continues_an_interrupted_restored_session`. |
| `reload` | Return `Session is busy` while streaming/compacting; otherwise reload extensions and return success without data. | Idle reload is compared in `rpc_info_commands_match_frozen_wire_data`. |
| `import_session` | Reject blank paths; otherwise import and return the transition result. | Successful import is compared in `rpc_info_commands_match_frozen_wire_data` using a concrete JSONL transcript. |
| `set_cwd` | Reject blank paths; otherwise resolve from the current cwd, relocate, and return the new cwd. | Relative relocation is compared in `rpc_info_commands_match_frozen_wire_data`. |
| `share_session` | Use the shared `core/share_gist.rs::create_session_gist` to run `gh auth status`, export the session, create a private gist, and return only the configured viewer URL. See [share-gist](share-gist.md). | `rpc_share_session_uses_frozen_gh_flow_and_viewer_url` uses a temporary executable `gh` fixture and a faux provider turn. |

`clear_session_name` remains in the input settings-command dispatch. Its separate clear-and-state proof is in [RPC mode traceability](rpc-mode.md).

## Proof boundary

**VERIFIED (Node v26.11.1 + Rust):** `rpc_info_commands_match_frozen_wire_data` compares response lines for tools, extensions, keybindings, scoped models, changelog, cwd/all session listing, trust, continuation, reload, cwd relocation, and import. It normalizes only generated session path and modified-time values in the session-list response. **VERIFIED:** `rpc_share_session_uses_frozen_gh_flow_and_viewer_url` compares the successful gist response and checks the returned viewer URL.

OS-level failures from temporary-file creation and `gh` spawn retain native error records; Node/libuv fault-shape differences remain within the approved runtime-fault gap. The real external GitHub service is not contacted by tests.
