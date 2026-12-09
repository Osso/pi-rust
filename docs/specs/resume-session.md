# Resume session tool

The resume-session tool selects a persisted session and asks the main session runner to switch to it. Its pinned source is `packages/coding-agent/src/core/tools/resume-session.ts`; the native implementation is `crates/pi-coding-agent-tools/src/core/tools/resume_session.rs`.

## What it must do

### Validation and lookup
- [x] Reject child-agent calls before target validation. Accept exactly one of `path`, `id`, or `name`; validate and trim fields in source order, then validate an optional starter prompt.
- [x] Resolve direct paths relative to the context cwd. Select the archive-aware transcript read path, then check existence (`Session file does not exist: <path>`), file type (`Session path is not a file: <path>`, QA r112), and accepted suffix.
- [x] Accept the source archive predicate literally: any `.zst` suffix passes, even though the failure message names `.jsonl` and `.jsonl.zst`.
- [x] Resolve ID and name targets using scoped metadata, global metadata, scoped scans, and default-root scans in source order. Prefer an exact ID match before a prefix match and preserve ambiguity errors.

### Self-resume protection and switching
- [x] Reject the current session when selected by path, ID, or name. Compare canonical paths so a symlink alias of the current transcript is rejected too.
- [x] Pass a switch-options object for every successful target. `with_session` is optional; when present, send the trimmed starter prompt through its replacement context.
- [x] In print mode, run the starter prompt on the replacement session and print its reply, not an earlier reply from the target (QA r112). Test: `main_process::print_resume_session_runs_starter_prompt_and_prints_reply`.
- [x] Return the frozen cancelled/resumed state and terminating result. Preserve text-only renderer output and reuse compatible `Text` components; incompatible retained components return the native TypeError.
- [x] When the switch commits (the outgoing session is torn down and the target runtime is created), append the success result for this tool call to the outgoing transcript, so it holds exactly one result for the call. A cancelled switch, or one that fails before it commits, records only its ordinary result or error (Supervisor answer to an ask_questions request, 2026-12-07).
- [x] Pyrun's `pi.sessions.resume` uses the same mechanism: when its switch commits, the outgoing transcript records one `pyrun_eval` result, `Switched to session <path>. Later output of this evaluation is not recorded here.` It does not claim the evaluation finished (Supervisor answer to an ask_questions request, 2026-12-07). Test: `pyrun_extension::sessions_resume_passes_the_eval_result_for_the_outgoing_transcript` (the runtime append is covered by the `agent_session_runtime` tests above).

## How it works

- [Resume-session traceability](../porting/traceability/resume-session.md) maps lookup, archive, canonical-path, switching, and rendering behavior to tests.
- [Path utilities](path-utils.md) record the shared path-normalization contract.

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/resume_session.rs` — validation, target lookup, self-resume guard, switch callback, and renderers.
- `crates/pi-coding-agent-base/src/utils/paths.rs` — shared path resolution and canonicalization used by the self-resume guard.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/resume_session_tool.rs`
- `crates/pi-coding-agent/tests/session_tools.rs`
- `crates/pi-coding-agent/tests/agent_session_runtime.rs::resume_session_tool_records_its_result_in_the_outgoing_transcript` `::cancelled_resume_session_tool_records_only_the_cancelled_result` and `::resume_session_failing_in_teardown_records_only_the_error` — a real model-requested switch, then the outgoing transcript is read back.

## Known gaps (current cycle)

None for the intended typed-input and single-process filesystem behavior.

## Out of scope

- Arbitrary JavaScript getters, proxies, non-JSON runtime values, and V8 stack text are not represented by the typed native input model.
- Missing `switchSession` on a custom JavaScript context is excluded: the frozen runner always installs this method, and the native context requires an explicit callback.
- Concurrent external changes between ordered lookup/stat steps are schedule-dependent and are not simulated.
- Runtime session switching and shared storage/database internals remain their owners' responsibility.
