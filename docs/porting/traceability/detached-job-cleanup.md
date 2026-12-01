# Detached job cleanup

Whole module audit: `packages/coding-agent/src/core/detached-job-cleanup.ts`, baseline `258073c32`, re-pin `e731bb033`. Rust: `crates/pi-coding-agent-storage/src/core/detached_job_cleanup.rs`.

| Frozen symbol / branch | Native mapping / proof |
| --- | --- |
| `cleanupDetachedJobArtifacts`, `emptyCleanupResult` | `cleanup_detached_job_artifacts`: Linux inspection, 24-hour/two-GiB selection, terminal and foreground artifact totals, unique directory accounting, and `deletedAgentRows`. |
| `runDetachedJobArtifactCleanup` | Existing wrapper uses the same whole selection path and stderr prefixes; frozen wrapper over-cap differential. |
| `collectTerminalArtifactCandidates` | Lists all terminal owners, keeps insertion-ordered path deduplication, protects duplicate paths, and collects expired rows whose output directory is already absent. Successfully deleted directories release their owner rows through `delete_released_terminal_multi_agent_agents`. |
| `terminalArtifactCandidate`, `detachedOutputPath` | Terminal-only, first matching Bash/Pyrun output reference, finite date, measured bytes, live references. |
| `collectForegroundArtifactCandidates`, `foregroundArtifactCandidate`, `listChildDirectories` | Finds foreground-completed Bash and Pyrun directories under the agent root and session roots; marker mtime supplies age; recent and unmarked directories remain candidates only when eligible. |
| `detachedArtifactDirectory`, `isPathSegment` | Absolute output.log, valid job/session segments, agent-root OR session-root, non-symlink directory, canonical-root containment. Archived `.jsonl.zst` paths lose the archive suffix before deriving the original session directory. Frozen two-root differential plus traversal/outside-root tests. |
| `readDirectoryByteSize`, `totalCandidateBytes` | Iterative directory traversal; lstat leaf size; sparse-file byte-cap selection. `unreadable_nested_artifact_directory_reports_node_fs_error` checks the Node `scandir` error for the unreadable child and that cleanup skips the artifact. |
| `deleteSelectedArtifactDirectories`, `quarantineArtifactDirectory`, `deleteQuarantinedDirectory` | Preserves source candidate order and byte totals; quarantines the whole batch, scans `/proc` once after quarantine, restores referenced directories, then deletes unreferenced paths. |
| `restoreQuarantinedDirectory` | Restores the original name when process references or deletion errors prevent cleanup; reports restore failure. The old per-directory process-reference helper was removed in favor of one batch scan. |
| Export `readLinuxProcessReferences` | Reads numeric `/proc` names directly and does not stat each process directory, matching the 258073c32 fix for an exiting-process scan failure. Existing frozen/native live/deleted descriptor proof covers the exported reference set. |
| `addLinkReference`, `addDescriptorReferences`, `addAbsoluteReference` | cwd/exe/fd enumeration; strip ` (deleted)`, absolute paths only, canonicalize or lexical resolve for expected resolution errors; real descriptor differential. |
| `directoryHasLiveReference` | Exact directory OR slash-delimited descendant, not string-prefix lookalikes. |
| `isTerminalLifecycle`, `isMissingPathError`, expected-error predicates, `isErrorCode`, `errorMessage` | Native enum/errno matching and human-error text boundaries. |

## e731bb033 re-pin proof (2026-11-26)

- `terminal_and_foreground_entries_count_one_directory_once_toward_the_byte_cap` keeps the 1.1-GiB directory when its terminal row and foreground marker identify the same path.
- `archived_session_jobs_are_pruned_under_agent_and_session_roots` removes the expired artifact and agent row for an archived session path under both roots.
- `cargo test -p pi-coding-agent --test suite_core_1 detached_job_cleanup::` passes 19/19. Log: `/tmp/pi-rust-repin3/core-modes/detached-job-cleanup-fc9a930c1.log`.

Re-pin behavioral tests added: 24-hour terminal row+artifact cleanup, stale-row cleanup, foreground Bash/Pyrun roots, live file references, two-GiB age ordering, and a 3,000-directory backlog; `repin_cleanup_matches_source_and_cross_reads_agent_row_deletions` checks TypeScript deletion → Rust read and Rust deletion → TypeScript read. Existing open/deleted descriptor differential remains in place. The transient `/proc` process-exit shape is handled by name-only scanning; no deterministic native fault injector was added.

Gaps: non-Linux `/proc` inspection and adversarial OS/runtime fault shapes remain outside the user-observable realistic-input parity bar. Numeric extremes remain excluded. Config/default-root errors propagate explicitly; native textual callback/returned-reference identity is excluded by the standing owned-value approval.

## Re-pin 293fea626 (RPC/misc lane)
7b9d004cf: query all owned job IDs before scanning foreground artifact directories. Completion marker mtime takes precedence. An unowned missing-marker job is a candidate only if its newest direct entry/directory mtime is at most now minus 24h. Live reference protection and bytes/row clearing remain unchanged. `repin5_prunes_only_expired_unowned_orphan_job_directories` compares both results against the same DB.
