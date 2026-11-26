# External session importer

Import Codex and Claude transcripts through `codex/<id>` and `claude/<id>` aliases. Frozen source: `packages/coding-agent/src/core/external-session-importer.ts`. See the [importer wiki](../wiki/systems/external-session-importer.md) for design details and [traceability](../porting/traceability/external-session-importer.md) for the Rust mapping.

## What it must do

- [ ] Skip Claude JSONL records whose `isSidechain` value is exactly `true`; keep main-conversation records.
- [ ] When Codex `session_meta` has no ID, prefer a trailing lowercase UUID in the rollout filename over the generic filename-stem fallback.
- [x] Reuse an existing plain or archived `.jsonl.zst` destination without replacing Pi-only transcript entries.

## How it works

- [External session importer traceability](../porting/traceability/external-session-importer.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/external_session_importer.rs` — source discovery, provider parsing, ID selection, message conversion, and destination reuse.
- `crates/pi-coding-agent/tests/external_session_importer.rs` — provider import, filename fallback, sidechain filtering, and archive reuse behavior.
- `crates/pi-coding-agent-tools/src/core/session_archive_storage.rs` — archived transcript resolution.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/external_session_importer.rs::claude_import_omits_sidechain_records`
- `crates/pi-coding-agent/tests/external_session_importer.rs::codex_rollout_filename_prefers_its_trailing_uuid_without_metadata_id`
- `crates/pi-coding-agent/tests/external_session_importer.rs::rust_reuses_a_source_archived_import_without_replacing_pi_entries`
- `crates/pi-coding-agent/tests/external_session_importer.rs::frozen_source_reuses_a_rust_archived_import_without_replacing_pi_entries`

## Known gaps (current cycle)

- [ ] Verify the two `e731bb033` re-pin behaviors in the focused importer test target.

## Out of scope

- Providers other than Codex and Claude.
- Promise-based filesystem APIs; Rust importer filesystem operations remain synchronous.
