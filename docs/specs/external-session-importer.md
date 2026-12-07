# External session importer

Import Codex and Claude transcripts through `codex/<id>` and `claude/<id>` aliases. Frozen source: `packages/coding-agent/src/core/external-session-importer.ts`. See the [importer wiki](../wiki/systems/external-session-importer.md) for design details and [traceability](../porting/traceability/external-session-importer.md) for the Rust mapping.

## What it must do

- [x] Skip Claude JSONL records whose `isSidechain` value is exactly `true`; keep main-conversation records.
- [x] When Codex `session_meta` has no usable ID, prefer a trailing lowercase UUID in the rollout filename over the generic filename-stem fallback.
- [x] Reuse an existing plain or archived `.jsonl.zst` destination without replacing Pi-only transcript entries.
- [x] Skip unparsable source lines. When a new import yields no messages at all, fail with `No importable messages in <provider> session <source path>` and create no destination (Supervisor answer to an ask_questions request, 2026-12-07).

## How it works

- [External session importer traceability](../porting/traceability/external-session-importer.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/external_session_importer.rs` — source discovery, provider parsing, ID selection, message conversion, and destination reuse.
- `crates/pi-coding-agent/tests/external_session_importer.rs` — provider import, filename fallback, sidechain filtering, and archive reuse behavior.
- `crates/pi-coding-agent-storage/src/core/session_archive_storage.rs` — archived transcript resolution.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/external_session_importer.rs::claude_import_omits_sidechain_records`
- `crates/pi-coding-agent/tests/external_session_importer.rs::codex_rollout_filename_prefers_its_trailing_uuid_without_metadata_id`
- `crates/pi-coding-agent/tests/external_session_importer.rs::a_transcript_without_importable_messages_is_an_error_and_creates_no_session`
- `crates/pi-coding-agent/tests/external_session_importer.rs::a_transcript_with_some_bad_lines_imports_the_readable_messages`
- `crates/pi-coding-agent/tests/external_session_importer.rs::reimport_preserves_archived_and_plain_pi_entries` — repeated import returns the existing path and preserves the exact transcript and archive bytes.

## Known gaps (current cycle)

None for the `e731bb033` importer delta.

## Out of scope

- Providers other than Codex and Claude.
- Promise-based filesystem APIs; Rust importer filesystem operations remain synchronous.
