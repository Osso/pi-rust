# `coding-agent/src/core/sqlite.ts`

Source: `packages/coding-agent/src/core/sqlite.ts` at pin `4d836f6c5`, pinned in `docs/porting/source-lock.json`.
Rust: `crates/pi-coding-agent-storage/src/core/sqlite.rs`.

## Exported symbols

| TypeScript | Rust | Proof |
|---|---|---|
| `DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS` (10000) | `DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS: u64` | `cross_implementation_control_db::schema_text_and_pragmas_match_the_typescript_module` |
| `createSqliteDatabase(path)` | `create_sqlite_database(&str) -> Result<Connection, ControlDbError>` | `session_control_db::schema_and_pragmas_match_the_shared_contract`, all DB tests |
| `createReadOnlySqliteDatabase(path)` | `create_read_only_sqlite_database(&str)` | `session_control_db::schema_and_pragmas_match_the_shared_contract` |
| `configureReadOnlySqliteDatabase(db, busyTimeoutMs)` | `configure_read_only_sqlite_database(&Connection, u64)` | same PRAGMA assertion |
| `configureSharedSqliteDatabase(db, options)` | `configure_shared_sqlite_database(&Connection, u64)` | same PRAGMA assertion |
| `isSqliteContentionError(error)` | `is_sqlite_contention_error(&ControlDbError)` + `ControlDbError::is_contention` | contention retry paths in `session_control_db` and `lifecycle_coordinator` tests |
| `reportBackgroundSqliteError(message, error)` | `report_background_sqlite_error` | `background_sqlite_contention_reporting_is_silent_but_reports_other_errors` checks silent contention and stderr reporting for other failures in a child process. |
| `SqliteValue`, `SqliteStatement`, `SqliteDatabase` | — | Explicit typed-core exclusion: these describe the dual-driver (`bun:sqlite`/`node:sqlite`) runtime statement API. Rust exposes `rusqlite::Connection` directly; invalid JavaScript value types cannot be constructed. |
| `ConfigureSharedSqliteDatabaseOptions` | — | Explicit typed-core exclusion: the only option is `busyTimeoutMs`; the Rust function takes the value directly. |

## Branches

- Writable open: `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=<ms>`; read-only open:
  `journal_mode=WAL`, `busy_timeout` only. Both asserted through `PRAGMA` reads in
  `session_control_db::schema_and_pragmas_match_the_shared_contract` and cross-language
  `schema_text_and_pragmas_match_the_typescript_module`.
- Contention detection: SQLite primary code `SQLITE_BUSY` (5) and `SQLITE_LOCKED` (6), including
  extended codes; `ControlDbError::contention` is set from `rusqlite::Error::sqlite_error_code`.
- Periodic background tasks suppress contention errors so stderr does not draw over the interactive TUI; they report non-contention failures. The child-process test checks both observable outcomes.
- A failed WAL-mode switch retries only contention errors. Delay starts at 5 ms, doubles to 200 ms,
  applies 0.5–1.0 jitter, and stops at the configured timeout. The six-process/20-database open test
  and exact schema/PRAGMA differential pass against the pinned source.

## Re-pin delta — 2026-11-22

The pinned source raises the default busy timeout from 5000 to 10000 ms and retries the WAL switch
because SQLite does not invoke the busy handler for concurrent journal-mode changes. Rust uses
`getrandom` for delay jitter and `Instant` for elapsed time; exact Node `Math.random()`/`Date.now()`
waits differ. Random-source failure and runtime timing remain recorded gaps.

## Re-pin e731bb033 — Bun missing-row result

VERIFIED (2026-11-26): source commit `a88b78d98` wraps Bun `statement.get` and converts its no-row `null` result to `undefined`, matching `node:sqlite` and callers. Rust uses `rusqlite::Connection` directly; missing rows are represented by `Option::None`, so no Bun-driver branch is required. `repin_control_exports::session_root_index_markers_cross_read_between_frozen_and_native` exercises the same behavior: both runtimes report an unmarked root as false, then each writes a marker that the other reads as true. It passes 1/1 (`/tmp/pi-rust-repin3/core-b/sqlite-missing-row-behavior.log`). This is a behavioral proof of the read contract; it does not claim to execute Bun.

## Common-pin open-error prerequisite (2026-10-24)

Main approved the root open-boundary correction after the question-delivery differential exposed rusqlite's path suffix. `differential_sqlite_open_errors` calls the unmodified frozen module's actual `node:sqlite` driver and both native open functions: regular-file parent, directory, missing parent; writable/read-only6cases. Actual RED: `sqlite-open-errors-red.log`. Node exposes Error/message plus `code="ERR_SQLITE_ERROR"`, numeric extended `errcode` (14; read-only directory266), and `errstr`. Native carries them in its existing NativeNodeError/ControlDbError channel; only CannotOpen's library-added path text is normalized. Other open-driver messages retain their actual SQLite text; non-open mappings are unchanged. No tool-layer string rewrite. [Contract](../../specs/sqlite-open-errors.md).

Six cases GREEN (`sqlite-open-errors-green.log`); retained session-control46 + cross-implementation4 GREEN without changing old assertions. Original question-delivery failure is GREEN (`question-delivery-failure-green.log`). Current workspace compile and scoped lint checkpoint: [UI prerequisite proof](../ui-notify-proof.md). Artifacts/commands are recorded in `/tmp/pi-rust-repin-core-tools/ledger.md`; this does not revalidate unrelated old-pin module claims.

## Discrepancies / gaps

- TypeScript can pass arbitrary runtime values to `run`/`get`/`all`; Rust cannot express those
  calls (typed-core exclusion, decision 2026-08-12). Observable SQL behavior for valid inputs is
  unchanged.

## Re-pin 4d836f6c5 whole-module audit

**VERIFIED (Rust, 2026-11-27):** all exported SQLite helpers map to typed `rusqlite` operations for valid inputs. `schema_text_and_pragmas_match_the_typescript_module`, `session_root_index_markers_cross_read_between_frozen_and_native`, and `node_sqlite_open_errors_match_for_unopenable_directory_and_missing_parent_paths` each pass 1/1. `background_sqlite_contention_reporting_is_silent_but_reports_other_errors` passes 1/1 in a child process. The `agent_session_runtime_mailbox` target passes 22/22. The dynamic `SqliteStatement`/`SqliteDatabase` driver interfaces remain the explicit typed-core exclusion above; no user-observable valid-input mismatch remains.
