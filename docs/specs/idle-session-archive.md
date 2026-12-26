# Idle session archive

Port frozen `idle-session-archive.ts` in the existing [archive storage](../porting/traceability/session-archive-storage.md) namespace. [Traceability](../porting/traceability/idle-session-archive.md).

## Requirements

- [x] Scan only regular `.jsonl` files one project directory below `<agentDir>/sessions`; protect live Linux process references, mailbox listeners, active stores/children/runtime owners, live health PIDs and the current session.
- [x] Archive files older than30 days, excluding resident metadata, with streaming compression and bounded-memory exact comparison including original EOF; index valid previously unindexed transcripts.
- [x] Recheck references and dev/ino/size/mtime/ctime before publication; preserve mode and source Date timestamp semantics. Publish by hard link, relocate/archive metadata, then unlink original; remove publication and unarchive metadata on the frozen failure paths.
- [x] Recover interrupted publication: matching pair completes DB relocation/source removal; surviving changed plain data supersedes archive and unarchives its metadata. Recovery applies before the age cutoff.
- [x] Public pass returns archived paths/errors. The background wrapper logs per-file messages and logs top-level errors with their enumerable fields, omitting V8 stack frames. A started session runs it in the background after the [job cleanup](detached-job-cleanup.md); a standalone worker, a session without a control DB, `--help` and the listing commands do not.
- [x] Acquire the shared proper-lockfile claim on `<agentDir>/sessions` for the whole pass. A competing pass returns empty without touching files; a vanished root returns empty. Release after success or failure.
- [x] Check claim ownership before each transcript and after compression, comparison and indexing. A compromised claim reports `ECOMPROMISED`, aborts publication and never releases a successor's claim.
- [x] Remove `*.jsonl.archive-temp-*` files left by a killed archive or restore: under the claim, a pass deletes such a file when its mtime is over one hour old and no process holds it open; removal failures are per-file errors (round 95 EAZ-1, 2026-12-08). `idle::tests::archive_pass_removes_temp_files_abandoned_by_a_killed_archive_or_restore`.
- [x] A transcript younger than the cutoff with no `.zst` beside it is skipped before any control DB read, so a pass over many young transcripts stays cheap and does not delay runtime disposal (a tool-session worker on agent-server spun for minutes after stdin EOF, which blocked `stop_session` and the caller's exit; 2026-12-10). `idle::tests::archive_pass_skips_young_transcripts_without_reading_their_metadata`.
- [x] Runtime disposal awaits the background storage maintenance (5 s at most for the job cleanup, then the archive) after teardown, including when teardown fails. `dispose_waits_for_storage_maintenance_after_teardown_fails` asserts that disposal remains pending until the maintenance finishes, then returns the teardown error.

## Proof status

Real pinned runtime-creation RED→GREEN: factory rejection does not block background publication.40 pass/layout/live-DB/comparison differential cases plus4 native publication-boundary tests cover current capability; exact commands/revisions/artifacts in [traceability](../porting/traceability/idle-session-archive.md). Bidirectional frozen/native lock exclusion passes in both directions, failed-pass release and vanished-root cases pass, and the compromised post-compression boundary leaves source/metadata unchanged without publication. Late decoded-stream truncation preserves frozen's uncaught Z_BUF_ERROR process failure; early schedule-dependent truncation is caught per file under approved runtime-oddity policy. Shared Linux-reference error carrier remains deferred; no whole-runtime acceptance inferred.

## Boundaries

No parallel archive storage implementation or new dependencies. Existing exact zstd/Tokio/SQLite/Node error helpers are reused. Shared Linux reference-scan flattened error-carrier discrepancy is explicitly deferred under parent instruction; no behavior change to that helper. Runtime oddities follow [project rules](../../AGENTS.md). Broader manual archive restore/trust/restart remains4d.
