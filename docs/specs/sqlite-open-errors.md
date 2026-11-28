# SQLite open errors

Frozen `packages/coding-agent/src/core/sqlite.ts` at pin `4d836f6c5` delegates to actual `node:sqlite`. [Traceability](../porting/traceability/sqlite.md) records the full helper mapping and typed-core exclusion.

## What it must do

- [x] Writable and read-only opens report SQLite's error message without rusqlite's added path suffix.
- [x] Preserve native Error branding and the exposed `code`, `errcode`, and `errstr` properties through `ControlDbError` and `CallbackError`.
- [x] Keep contention classification and non-open error mapping unchanged. Do not repair error text at tool callers.

## How it works

- [SQLite traceability](../porting/traceability/sqlite.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/sqlite.rs`: open-boundary error projection.

## Tests asserting this spec

- `suite_core_2::differential_sqlite_open_errors::node_sqlite_open_errors_match_for_unopenable_directory_and_missing_parent_paths`: real frozen/Node writable and read-only opens against a regular-file parent, directory, and missing parent; passes 1/1.
- `suite_session_1::cross_implementation_control_db::schema_text_and_pragmas_match_the_typescript_module`: schema and PRAGMA contract; passes 1/1.

## Known gaps (current cycle)

- No known gap remains for the six current-pin open-error cases. Dynamic statement and binding APIs remain outside this error contract; see [SQLite traceability](../porting/traceability/sqlite.md).

## Out of scope

- Other SQLite error families, statement/binding API changes, unrelated control-store behavior, and Bun runtime changes.
