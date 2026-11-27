# server-launch.ts

Source: `packages/coding-agent/src/cli/server-launch.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof or gap |
| --- | --- | --- |
| `workerLaunchPrefix` compiled-binary branch | `cli::server_launch::worker_launch_prefix(true, ...)` returns an empty prefix. | `worker_launch_prefix_matches_the_pinned_typescript_helper` compares the compiled-binary case with the frozen source. The source-runtime branch is also compared for exec flags and entry point, plus the missing-entrypoint error. The Rust server always starts the compiled native binary. |
| `removeStaleSocket` missing path | `cli::server_launch::remove_stale_socket` treats `NotFound` as success. | `stale_socket_removal_matches_the_pinned_typescript_boundary` compares missing-path behavior with the frozen source. |
| `removeStaleSocket` regular file / live listener / stale socket | The Rust helper refuses regular files, probes Unix sockets before replacement, and removes a socket that no longer accepts connections. | The same test compares exact refusal messages for regular files and live listeners, then checks stale-socket removal in both runtimes. |
| Windows socket behavior | No native equivalent is implemented. | **GAP:** the port uses Unix sockets; Windows-specific Node socket/path behavior is not covered by the approved POSIX-only platform boundary. |

The utility is implemented and frozen-tested. Daemon and worker integration remains open. No new dependency was added; Tokio's existing dependency now enables its `net` feature.
