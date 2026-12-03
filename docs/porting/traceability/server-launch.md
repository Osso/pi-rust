# server-launch.ts

Source: `packages/coding-agent/src/cli/server-launch.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `workerLaunchPrefix` compiled-binary branch | `cli::server_launch::worker_launch_prefix(true, ...)` returns an empty prefix. | `worker_launch_prefix_matches_the_pinned_typescript_helper` compares the compiled-binary case with the frozen source. The source-runtime branch is also compared for exec flags and entry point, plus the missing-entrypoint error. The Rust server always starts the compiled native binary. |
| `removeStaleSocket` missing path | `cli::server_launch::remove_stale_socket` treats `NotFound` as success. | `stale_socket_removal_matches_the_pinned_typescript_boundary` compares missing-path behavior with the frozen source. |
| `removeStaleSocket` regular file / live listener / stale socket | The Rust helper refuses regular files, probes Unix sockets before replacement, and removes a socket that no longer accepts connections. | The same test compares exact refusal messages for regular files and live listeners, then checks stale-socket removal in both runtimes. |
| Windows socket behavior | No native equivalent is implemented. | **GAP:** the port uses Unix sockets; Windows-specific Node socket/path behavior is not covered by the approved POSIX-only platform boundary. |

The helper is implemented and frozen-tested. **VERIFIED (Rust process boundary):** the daemon starts a real Unix socket, applies the expected modes, and removes the socket on shutdown; the worker process lifecycle is covered in [server-worker](server-worker.md). No new dependency was added; Tokio's existing dependency now enables its `net` feature.

## Re-pin `057ff305b` — mapped spawn

`spawnRpcWorker` has its native counterpart in `server_worker::start_worker` / `spawn_worker_command`: exact executable, no CLI prefix, `argv[0] = pi-rpc`, inherited environment, cwd and pipes; direct spawn avoids ENOEXEC shell fallback. The real daemon regression proves mapped process identity and restart; the no-fallback test proves rejection of headerless text without shell execution. **OPEN:** Node POSIX starts a wrapper then calls `process.execve`, so failures are child exit 1 with execve stderr, not direct spawn errors. Protected frozen runtime probes verify ENOENT, ENOEXEC and EACCES. Rust `f00c7672c` uses `node_spawn_error_record` on direct spawn failure, giving different startup RPC text; see [mapped launch audit](../repin-057ff305b-proof.md#mapped-launch-discrepancy). Bun direct and approved Windows platform gap are distinct branches.
