# session-autoname traceability

Source: `packages/coding-agent/extensions/session-autoname/src/index.ts`; revision-write delta `91f3a0265` is included in the locked target `258073c32`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/session_autoname.rs`.

| Frozen symbol / branch | Rust | Proof |
|---|---|---|
| default factory, tool metadata/schema/guidelines/approval | `session_autoname_extension` | `suite_extensions::session_autoname::session_name_tool_matches_frozen_registration_refusals_and_updates` compares full registration with real frozen module |
| normalize whitespace, preserve formatting, cap at 80 Unicode code points | `normalize_name`, `code_point_boundaries` | same differential: multiline/tab, formatting, empty, long words, boundary words, astral and lone-surrogate inputs |
| empty-name refusal before other checks | `describe_ineligible_session` | whitespace-only case |
| truthy runtime child or header subagent; persisted-only | `describe_ineligible_session` | child, empty child id, subagent, ephemeral cases |
| explicit clear, existing user name, or stale revision refusal | `describe_write_refusal` | null initial name, existing initial name, external clear and distinct-name cases |
| latest successful naming revision is read from the persisted transcript and must belong to this session | `read_last_write_revision`, `execute_name_tool` | 17-case frozen differential plus extension-reload and copied-fork regressions |
| external rename, clear, or same-title write is not overwritten | conditional `pi.set_session_name` call | external name, clear and same-title steps between tool calls |
| write failures reject without updating retained revision | `execute_name_tool` | failed write followed by successful retry |
| exact success/error content, details and isError presence | `name_result` | every differential result |

The oracle `oracle/session-name-tool-oracle.ts` calls the unmodified frozen extension through its registered tool and models stored name revisions, external writes and SQLite UTF-8 conversion. Rust uses the actual extension runner and a private real SessionManager/control DB. The old provider-issued title-generation implementation, hooks, helpers, faux-provider tests and old-pin oracle calls are removed; they are absent from the common pin. The test is now a module of `suite_extensions` because it does not mutate process-global state.

## Proof ledger

- RED: `/tmp/bundled-name-red.log`: frozen tool registration is missing in the previous Rust module.
- No provider request, timer, or agent-end event is needed or registered.
- Gap: pathological input types and runtime/OS faults are outside the user-observable parity bar; valid UTF-16 tool inputs/results remain lossless.

## Revision-checked write delta (91f3a0265)

At this pin, the tool stores the last successful `{sessionId, revision}` pair. The first write passes explicit `null`; later writes pass that revision. A refused or non-persisted write returns the frozen refusal text and does not replace the token. The write result is `{name, hasStoredValue, written, revision}`; the runtime emits `session_info_changed` only when `written` is true. External same-title writes increment the revision and are refused just like distinct-name writes. The next re-pin replaces this in-memory token with persisted transcript lookup.

Persistence proof: `repin_control_sessions::session_name_revisions_preserve_external_writes_and_reject_stale_updates` compares actual frozen TypeScript and Rust storage, including metadata-snapshot preservation and bidirectional stale/accepted/clear writes. `agent_session::stale_session_name_write_adopts_external_name_without_emitting_an_event` proves the stale event boundary. The 17-case extension differential passes after commit at `/tmp/pi-rust-repin2/storage/test-session-autoname-postcommit.log`.

## Re-pin delta audit: 258073c32

The extension delta adds revision-checked session-name writes, refuses stale or same-title external writes, and bounds names by Unicode code points. The Rust extension already matched that behavior. The 17-case Rust differential covers registration, refusals, external writes and UTF-16 truncation through the registered tool. Proof run on 2026-11-23: `cargo test -p pi-coding-agent --test suite_extensions session_name_tool_matches_frozen_registration_refusals_and_updates` (1 test passed) and `cargo test -p pi-coding-agent --test suite_session_1 session_name_revisions_preserve_external_writes_and_reject_stale_updates` (1 test passed; bidirectional frozen DB behavior).

## Re-pin delta audit: e731bb033

Source commits `d98074251` and `58206b873` remove the extension-local `lastWrite` token. Each successful result now persists `{name, revision, sessionId}`. The next call scans transcript entries in reverse, skips non-matching/error results, and accepts a revision only from the latest successful `set_session_name` result for the current session. A copied parent result has no matching session ID and cannot authorize a write in the fork.

Rust now reads that persisted result with `read_last_write_revision`; it no longer keeps revision state in an `Arc<Mutex<...>>`. The 17-case frozen differential persists each returned tool result and creates a fresh extension instance per call. `session_name_correction_uses_persisted_revision_after_extension_reload` and `ignores_a_parent_session_revision_copied_into_a_fork` pass. Source tests: `session-autoname-reload.test.ts` / `lets the tool correct the name it set before an extension reload`, and `session-autoname-extension.test.ts` / `ignores a naming revision copied from a parent session into a fork`.

## Approved intermediate-string gap (2026-10-20)

Historical generated-title proof at the old c248 pin is superseded: that title generator does not exist at the common pin. Tool input, truncation and result strings now retain exact UTF-16, including split surrogate units. The existing SQLite binding name-storage approval remains owned by the [session manager](session-manager.md) and [control DB](session-control-db.md) modules, not by an alternate naming implementation.

- GREEN at `97bb81df3`: 16 exact frozen cases pass in `suite_extensions` (`/tmp/bundled-name-green.log`). After merging parent `77c92996b`, extension-local clippy reaches the crate but finds 120 errors; the one new redundant error conversion was removed. Remaining errors are existing other extension modules (`/tmp/bundled-ext-clippy-after-parent.log`). Rust/TS changed lines reviewed with the readability checklists.

## Re-pin 293fea626 (b0d8679e5, e24e11d7f)
`before_agent_start` injects one hidden `session-name-reminder` custom message only for persisted main sessions without a name and without stored name state. Existing `describe_ineligible_session` checks child and persistence. The 17-case naming tool differential now captures the reminder before each step and after completion; `repin5_rpc_name_reminder_persists_once_per_unnamed_prompt` checks counts 4, 8, 11 and provider history counts 1, 2, 2 (including a prompt with U+2028). `repin5_server_attach_retains_line_separators_and_hidden_name_reminder` checks real daemon attach and provider context with U+2028 and U+2029.
