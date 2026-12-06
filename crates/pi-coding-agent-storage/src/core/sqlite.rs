//! SQLite connection configuration for shared, multi-process control databases.
//!
//! Port of `core/sqlite.ts`. The TypeScript module wraps two drivers (`bun:sqlite` and
//! `node:sqlite`); the Rust port has one driver (`rusqlite`), so the `SqliteDatabase`
//! capability interface collapses into [`rusqlite::Connection`]. Observable behavior is
//! unchanged: WAL journal mode, `synchronous=NORMAL`, and a 10000 ms busy timeout.

use std::fmt;
use std::thread;
use std::time::{Duration, Instant};

use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use rusqlite::{Connection, ErrorCode, OpenFlags};

/// Default multi-consumer open settings for shared process-local SQLite DBs.
pub const DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS: u64 = 10000;

/// A typed control-database error condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlDbErrorKind {
    General,
    SessionOpenElsewhere,
}

/// Error raised by a control-database operation.
///
/// The message is the value the TypeScript runtime puts in `Error#message`. `kind` identifies
/// errors callers handle by type. `contention` records whether the underlying driver reported
/// `SQLITE_BUSY`/`SQLITE_LOCKED`, which `isSqliteContentionError` uses to retry.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlDbError {
    kind: ControlDbErrorKind,
    message: JsString,
    contention: bool,
    config: Option<Box<crate::config::ConfigError>>,
    original: Option<NativeNodeError>,
    callback: Option<Box<pi_ai::request::CallbackError>>,
}

impl ControlDbError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            kind: ControlDbErrorKind::General,
            message: message.into(),
            contention: false,
            config: None,
            original: None,
            callback: None,
        }
    }

    pub fn session_open_elsewhere(message: impl Into<JsString>) -> Self {
        let mut error = Self::new(message);
        error.kind = ControlDbErrorKind::SessionOpenElsewhere;
        error
    }

    pub fn kind(&self) -> ControlDbErrorKind {
        self.kind
    }

    pub fn message(&self) -> &JsString {
        &self.message
    }

    pub fn is_contention(&self) -> bool {
        self.contention
    }

    pub(crate) fn native_error(&self) -> Option<&NativeNodeError> {
        self.original.as_ref().or_else(|| {
            self.config
                .as_deref()
                .and_then(crate::config::ConfigError::native_error)
        })
    }

    fn from_sqlite_open(error: rusqlite::Error) -> Self {
        let rusqlite::Error::SqliteFailure(failure, Some(message)) = error else {
            return Self::from_sqlite(error);
        };
        // node:sqlite exposes SQLite's message, not rusqlite's added open-path suffix.
        let message = if failure.code == ErrorCode::CannotOpen {
            JsString::from("unable to open database file")
        } else {
            JsString::from(message)
        };
        let original = NativeNodeError::new("Error", message.clone())
            .with_property(
                "code",
                pi_js_compat::js_json::JsValue::String("ERR_SQLITE_ERROR".into()),
            )
            .with_property(
                "errcode",
                pi_js_compat::js_json::JsValue::Number(f64::from(failure.extended_code)),
            )
            .with_property("errstr", pi_js_compat::js_json::JsValue::String(message.clone()));
        Self {
            kind: ControlDbErrorKind::General,
            message,
            contention: matches!(failure.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked),
            config: None,
            original: Some(original),
            callback: None,
        }
    }

    fn from_sqlite(error: rusqlite::Error) -> Self {
        let contention = matches!(
            error.sqlite_error_code(),
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        );
        Self {
            kind: ControlDbErrorKind::General,
            message: error.to_string().into(),
            contention,
            config: None,
            original: None,
            callback: None,
        }
    }
}

impl fmt::Display for ControlDbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}

impl std::error::Error for ControlDbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.original
            .as_ref()
            .map(|error| error as &dyn std::error::Error)
            .or_else(|| self.config.as_deref().map(|error| error as &dyn std::error::Error))
            .or_else(|| self.callback.as_deref().map(|error| error as &dyn std::error::Error))
    }
}
impl From<pi_ai::request::CallbackError> for ControlDbError {
    fn from(error: pi_ai::request::CallbackError) -> Self {
        Self {
            kind: ControlDbErrorKind::General,
            message: error.message.clone(),
            contention: false,
            config: None,
            original: None,
            callback: Some(Box::new(error)),
        }
    }
}

impl From<ControlDbError> for pi_ai::request::CallbackError {
    fn from(error: ControlDbError) -> Self {
        Self::from_error(error.message().clone(), error)
    }
}
impl From<crate::config::ConfigError> for ControlDbError {
    fn from(error: crate::config::ConfigError) -> Self {
        Self {
            kind: ControlDbErrorKind::General,
            message: error.message().clone(),
            contention: false,
            config: Some(Box::new(error)),
            original: None,
            callback: None,
        }
    }
}

impl From<NativeNodeError> for ControlDbError {
    fn from(error: NativeNodeError) -> Self {
        Self {
            kind: ControlDbErrorKind::General,
            message: error.message.clone(),
            contention: false,
            config: None,
            original: Some(error),
            callback: None,
        }
    }
}

impl From<rusqlite::Error> for ControlDbError {
    fn from(error: rusqlite::Error) -> Self {
        Self::from_sqlite(error)
    }
}

/// `createSqliteDatabase(path)`.
pub fn create_sqlite_database(path: &str) -> Result<Connection, ControlDbError> {
    Connection::open(path).map_err(ControlDbError::from_sqlite_open)
}

/// `createReadOnlySqliteDatabase(path)`.
pub fn create_read_only_sqlite_database(path: &str) -> Result<Connection, ControlDbError> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(ControlDbError::from_sqlite_open)
}

/// `configureReadOnlySqliteDatabase`.
pub fn configure_read_only_sqlite_database(db: &Connection, busy_timeout_ms: u64) -> Result<(), ControlDbError> {
    db.execute_batch(&format!("PRAGMA busy_timeout = {busy_timeout_ms}"))?;
    Ok(())
}

/// `configureSharedSqliteDatabase`.
pub fn configure_shared_sqlite_database(db: &Connection, busy_timeout_ms: u64) -> Result<(), ControlDbError> {
    db.execute_batch(&format!("PRAGMA busy_timeout = {busy_timeout_ms}"))?;
    let journal_mode = read_pragma_value(db, "PRAGMA journal_mode")?;
    if journal_mode != "wal" {
        enable_wal_journal_mode(db, busy_timeout_ms)?;
    }
    let synchronous = read_pragma_value(db, "PRAGMA synchronous")?;
    // 1 == NORMAL. WAL + NORMAL is the standard multi-consumer throughput tradeoff.
    if synchronous != "1" && synchronous != "normal" {
        db.execute_batch("PRAGMA synchronous = NORMAL")?;
    }
    Ok(())
}

fn enable_wal_journal_mode(db: &Connection, busy_timeout_ms: u64) -> Result<(), ControlDbError> {
    let started = Instant::now();
    let timeout = Duration::from_millis(busy_timeout_ms);
    let mut delay_ms = 5;
    loop {
        match db.execute_batch("PRAGMA journal_mode = WAL") {
            Ok(()) => return Ok(()),
            Err(error) => {
                let is_contention = matches!(
                    error.sqlite_error_code(),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                );
                let remaining = timeout.saturating_sub(started.elapsed());
                if !is_contention || remaining.is_zero() {
                    return Err(error.into());
                }
                let delay = sqlite_retry_delay_ms(delay_ms)?;
                thread::sleep(remaining.min(Duration::from_millis(delay)));
                delay_ms = (delay_ms * 2).min(200);
            }
        }
    }
}

fn sqlite_retry_delay_ms(delay_ms: u64) -> Result<u64, ControlDbError> {
    let mut random_bytes = [0; 8];
    getrandom::fill(&mut random_bytes)
        .map_err(|error| ControlDbError::new(format!("Could not generate SQLite retry delay: {error}")))?;
    let random = u64::from_ne_bytes(random_bytes);
    Ok(delay_ms * (500 + random % 501) / 1000)
}

/// `isSqliteContentionError`.
pub fn is_sqlite_contention_error(error: &ControlDbError) -> bool {
    error.is_contention()
}

/// Report a failed periodic SQLite task, but keep contention retries out of the interactive stderr stream.
pub fn report_background_sqlite_error(message: &str, error: &(dyn std::error::Error + 'static)) {
    if !contains_sqlite_contention(error) {
        eprintln!("{message} {error}");
    }
}

fn contains_sqlite_contention(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if error
            .downcast_ref::<ControlDbError>()
            .is_some_and(ControlDbError::is_contention)
        {
            return true;
        }
        let Some(source) = error.source() else {
            return false;
        };
        error = source;
    }
}

fn read_pragma_value(db: &Connection, sql: &str) -> Result<String, ControlDbError> {
    let value: rusqlite::types::Value = db.query_row(sql, [], |row| row.get(0))?;
    Ok(match value {
        rusqlite::types::Value::Text(value) => value.to_lowercase(),
        rusqlite::types::Value::Integer(value) => value.to_string(),
        rusqlite::types::Value::Real(value) => value.to_string(),
        _ => String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError, js_json, node_error::NativeErrorClass};

    #[test]
    fn sqlite_open_errors_preserve_message_brand_and_properties() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("not-a-directory");
        std::fs::write(&file, b"fixture").unwrap();
        let directory = root.path().join("directory");
        std::fs::create_dir(&directory).unwrap();
        let paths = [
            file.join("database.sqlite"),
            directory,
            root.path().join("missing-parent/database.sqlite"),
        ];
        let cannot_open = ("unable to open database file", 14);
        let read_only_directory = ("disk I/O error", 266);
        for (open, expected) in [
            (create_sqlite_database as fn(&str) -> _, [cannot_open; 3]),
            (
                create_read_only_sqlite_database,
                [cannot_open, read_only_directory, cannot_open],
            ),
        ] {
            for (path, (message, code)) in paths.iter().zip(expected) {
                let error = open(path.to_str().unwrap()).unwrap_err();
                assert_eq!(error.kind(), ControlDbErrorKind::General);
                assert!(!error.is_contention());
                assert_eq!(error.message(), message, "{path:?}");
                let AbortReason::Error(native) = CallbackError::from(error).thrown_value() else {
                    panic!("expected native Error for {path:?}");
                };
                assert_eq!(native.constructor_class(), NativeErrorClass::Error);
                assert_eq!(
                    native.value(),
                    js_json!({
                        "name": "Error", "message": message,
                        "code": "ERR_SQLITE_ERROR", "errcode": code, "errstr": message
                    }),
                    "{path:?}"
                );
            }
        }
    }

    #[test]
    fn shared_sqlite_default_configuration_sets_busy_timeout_wal_and_normal_sync() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("database.sqlite");
        let db = create_sqlite_database(path.to_str().unwrap()).unwrap();
        configure_shared_sqlite_database(&db, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS).unwrap();
        let timeout: i64 = db.query_row("PRAGMA busy_timeout", [], |row| row.get(0)).unwrap();
        let journal: String = db.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
        let sync: i64 = db.query_row("PRAGMA synchronous", [], |row| row.get(0)).unwrap();
        assert_eq!(timeout, 10_000);
        assert_eq!(journal, "wal");
        assert_eq!(sync, 1);
    }
}
