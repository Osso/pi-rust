# session-autoname traceability

Source: `packages/coding-agent/extensions/session-autoname/src/index.ts`; revision-write delta `91f3a0265` is included in the locked target `258073c32`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/session_autoname.rs`.

| Frozen symbol / branch | Rust | Proof |
|---|---|---|
| default factory, tool metadata/schema/guidelines/approval | `session_autoname_extension` | `suite_extensions::session_autoname::session_name_tool_matches_frozen_registration_refusals_and_updates` compares full registration with real frozen module |
| normalize whitespace, preserve formatting, cap at 80 Unicode code points | `normalize_name`, `code_point_boundaries` | same differential: multiline/tab, formatting, empty, long words, boundary words, astral and lone-surrogate inputs |
| empty-name refusal before other checks | `describe_ineligible_session` | whitespace-only case |
| truthy runtime child or header subagent; persisted-only | `describe_ineligible_session` | child, empty child id, subagent, ephemeral cases |
| explicit clear, existing user name, or stale revision refusal | `describe_write_refusal` | null initial name, existing initial name, external clear and distinct-name cases |
| same-session successful writes advance the retained revision; session changes discard it | `execute_name_tool`, `last_write` | successive names, including a session-scoped revision token |
| external rename, clear, or same-title write is not overwritten | conditional `pi.set_session_name` call | external name, clear and same-title steps between tool calls |
| write failures reject without updating retained revision | `execute_name_tool` | failed write followed by successful retry |
| exact success/error content, details and isError presence | `name_result` | every differential result |

The oracle `oracle/session-name-tool-oracle.ts` calls the unmodified frozen extension through its registered tool and models stored name revisions, external writes and SQLite UTF-8 conversion. Rust uses the actual extension runner and a private real SessionManager/control DB. The old provider-issued title-generation implementation, hooks, helpers, faux-provider tests and old-pin oracle calls are removed; they are absent from the common pin. The test is now a module of `suite_extensions` because it does not mutate process-global state.

## Proof ledger

- RED: `/tmp/bundled-name-red.log`: frozen tool registration is missing in the previous Rust module.
- No provider request, timer, or agent-end event is needed or registered.
- Gap: pathological input types and runtime/OS faults are outside the user-observable parity bar; valid UTF-16 tool inputs/results remain lossless.

## Revision-checked write delta (91f3a0265)

The tool stores the last successful `{sessionId, revision}` pair. The first write passes explicit `null`; later writes pass that revision. A refused or non-persisted write returns the frozen refusal text and does not replace the token. The write result is `{name, hasStoredValue, written, revision}`; the runtime emits `session_info_changed` only when `written` is true. External same-title writes increment the revision and are refused just like distinct-name writes.

Persistence proof: `repin_control_sessions::session_name_revisions_preserve_external_writes_and_reject_stale_updates` compares actual frozen TypeScript and Rust storage, including metadata-snapshot preservation and bidirectional stale/accepted/clear writes. `agent_session::stale_session_name_write_adopts_external_name_without_emitting_an_event` proves the stale event boundary. The 17-case extension differential passes after commit at `/tmp/pi-rust-repin2/storage/test-session-autoname-postcommit.log`.

## Re-pin delta audit: 258073c32

The extension delta adds revision-checked session-name writes, refuses stale or same-title external writes, and bounds names by Unicode code points. The Rust extension already matches this behavior. The new/current-pin source tests cover external distinct-name, clear and same-title writes, plus whole-character truncation; the 17-case Rust differential covers these through the registered tool. Proof run on 2026-11-23: `cargo test -p pi-coding-agent --test suite_extensions session_name_tool_matches_frozen_registration_refusals_and_updates` (1 test passed) and `cargo test -p pi-coding-agent --test suite_session_1 session_name_revisions_preserve_external_writes_and_reject_stale_updates` (1 test passed; bidirectional frozen DB behavior).

## Approved intermediate-string gap (2026-10-20)

Historical generated-title proof at the old c248 pin is superseded: that title generator does not exist at the common pin. Tool input, truncation and result strings now retain exact UTF-16, including split surrogate units. The existing SQLite binding name-storage approval remains owned by the [session manager](session-manager.md) and [control DB](session-control-db.md) modules, not by an alternate naming implementation.

- GREEN at `97bb81df3`: 16 exact frozen cases pass in `suite_extensions` (`/tmp/bundled-name-green.log`). After merging parent `77c92996b`, extension-local clippy reaches the crate but finds 120 errors; the one new redundant error conversion was removed. Remaining errors are existing other extension modules (`/tmp/bundled-ext-clippy-after-parent.log`). Rust/TS changed lines reviewed with the readability checklists.
