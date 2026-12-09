# SQLite open errors

SQLite open errors preserve the error message and native error properties. [Traceability](../porting/traceability/sqlite.md) records the historical helper mapping and typed-core exclusion.

## What it must do

- [x] Writable and read-only opens report SQLite's error message without rusqlite's added path suffix.
- [x] The [main startup boundary](main-startup.md) adds `control DB <path>: ` before the native message for startup control DB failures; the SQLite layer is unchanged (user-approved 2026-12-09, QA r85). Test: `main_process::corrupt_control_db_startup_names_the_file`.
- [x] Preserve native Error branding and the exposed `code`, `errcode`, and `errstr` properties through `ControlDbError` and `CallbackError`.
- [x] Keep contention classification and non-open error mapping unchanged. Do not repair error text at tool callers.

## How it works

- [SQLite traceability](../porting/traceability/sqlite.md).

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/sqlite.rs`: open-boundary error projection.

## Tests asserting this spec

- `crates/pi-coding-agent-storage/src/core/sqlite.rs::tests::sqlite_open_errors_preserve_message_brand_and_properties`: six writable/read-only cases; exact Error branding, message, `code`, `errcode` and `errstr` for regular-file parent, directory and missing parent paths.
- `crates/pi-coding-agent-storage/src/core/sqlite.rs::tests::shared_sqlite_default_configuration_sets_busy_timeout_wal_and_normal_sync`: concrete default timeout, WAL and synchronous NORMAL PRAGMA values.
- `suite_session_1::session_control_db::schema_and_pragmas_match_the_shared_contract`: native schema version, tables, metadata column and WAL/NORMAL configuration. Exact SQL text comparison with retired TypeScript is obsolete (5885d8c56).

## Known gaps (current cycle)

- No known gap remains for the six open-error cases. Dynamic statement and binding APIs remain outside this error contract; see [SQLite traceability](../porting/traceability/sqlite.md).

## Out of scope

- Other SQLite error families, statement/binding API changes, unrelated control-store behavior, and Bun runtime changes.
