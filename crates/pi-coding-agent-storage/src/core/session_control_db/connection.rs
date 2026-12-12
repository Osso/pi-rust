//! Control DB connections: immediate transactions, the shared retained connection per path and its retention timer and guard.

use super::*;

pub fn with_immediate_transaction<T>(
    db: &Connection,
    operation: impl FnOnce(&Connection) -> Result<T, ControlDbError>,
) -> Result<T, ControlDbError> {
    db.execute_batch("BEGIN IMMEDIATE")?;
    match operation(db) {
        Ok(value) => {
            db.execute_batch("COMMIT")?;
            Ok(value)
        }
        Err(error) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

struct RetainedControlDb {
    connection: ReentrantMutex<RefCell<Option<Connection>>>,
    active_calls: Mutex<usize>,
    retain_count: Mutex<usize>,
    retention_thread: OnceLock<std::thread::Thread>,
}

/// Keyed by the raw path string, as the source `Map` is.
fn retained_control_dbs() -> &'static Mutex<HashMap<JsString, Arc<RetainedControlDb>>> {
    static RETAINED: OnceLock<Mutex<HashMap<JsString, Arc<RetainedControlDb>>>> = OnceLock::new();
    RETAINED.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn with_control_db<T>(
    control_db_path: &JsString,
    callback: impl FnOnce(&Connection) -> Result<T, ControlDbError>,
) -> Result<T, ControlDbError> {
    let retained = retained_control_dbs()
        .lock()
        .expect("retained control db mutex")
        .get(control_db_path)
        .cloned();
    if let Some(retained) = retained {
        *retained.active_calls.lock().expect("retained call mutex") += 1;
        let result = {
            let guard = retained.connection.lock();
            let connection = guard.borrow();
            match connection.as_ref() {
                Some(connection) => callback(connection),
                None => Err(ControlDbError::new("SQLite database is closed")),
            }
        };
        let mut active_calls = retained.active_calls.lock().expect("retained call mutex");
        *active_calls -= 1;
        let close = *active_calls == 0 && *retained.retain_count.lock().expect("retained count mutex") == 0;
        drop(active_calls);
        if close {
            close_released_control_db(control_db_path, &retained);
        }
        return result;
    }

    let setup_lock = setup_lock(control_db_path);
    let db = {
        let _guard = setup_lock.lock().expect("control db setup mutex");
        let db = create_writable_control_db(control_db_path)?;
        configure_shared_sqlite_database(&db, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS)?;
        initialize_schema(&db, None)?;
        db
    };
    let result = callback(&db);
    drop(db);
    result
}

fn setup_lock(control_db_path: &JsString) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<JsString, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("control db setup lock map");
    locks
        .entry(control_db_path.clone())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn close_released_control_db(control_db_path: &JsString, retained: &Arc<RetainedControlDb>) {
    retained_control_dbs()
        .lock()
        .expect("retained control db mutex")
        .remove(control_db_path);
    retained.connection.lock().borrow_mut().take();
    if let Some(thread) = retained.retention_thread.get() {
        thread.unpark();
    }
}

fn create_writable_control_db(control_db_path: &JsString) -> Result<Connection, ControlDbError> {
    let directory = crate::utils::paths::node_dirname(control_db_path.clone());
    create_private_directory(&directory)?;
    create_sqlite_database(&encode_node_utf8(control_db_path))
}

fn create_private_directory(directory: &JsString) -> Result<(), ControlDbError> {
    use pi_js_compat::node_error::NativeNodeError;
    use pi_js_compat::node_fs::{node_fs_error_record, node_path_argument_error};

    if let Some(error) = node_path_argument_error(directory) {
        return Err(NativeNodeError::from(error).into());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    // Windows has no mode bits; new directories inherit the parent ACL, which is
    // private under the user profile that holds the state root.
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(encode_node_utf8(directory))
        .map_err(|error| NativeNodeError::from(node_fs_error_record(&error, "mkdir", directory)).into())
}

fn open_retained_control_db(control_db_path: &JsString) -> Result<Arc<RetainedControlDb>, ControlDbError> {
    let db = create_writable_control_db(control_db_path)?;
    let result = (|| {
        configure_shared_sqlite_database(&db, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS)?;
        initialize_schema(&db, None)
    })();
    result?;
    let retained = Arc::new(RetainedControlDb {
        connection: ReentrantMutex::new(RefCell::new(Some(db))),
        active_calls: Mutex::new(0),
        retain_count: Mutex::new(0),
        retention_thread: OnceLock::new(),
    });
    start_retention_timer(&retained, control_db_path)?;
    retained_control_dbs()
        .lock()
        .expect("retained control db mutex")
        .insert(control_db_path.clone(), retained.clone());
    Ok(retained)
}

fn start_retention_timer(retained: &Arc<RetainedControlDb>, control_db_path: &JsString) -> Result<(), ControlDbError> {
    let weak = Arc::downgrade(retained);
    let path = control_db_path.clone();
    let worker = std::thread::Builder::new()
        .name("control-db-retention".into())
        .spawn(move || {
            loop {
                std::thread::park_timeout(std::time::Duration::from_secs(60));
                let Some(retained) = weak.upgrade() else { break };
                let guard = retained.connection.lock();
                let connection = guard.borrow();
                let Some(db) = connection.as_ref() else { break };
                if let Err(error) = retention::cleanup_expired_messages(db) {
                    eprintln!(
                        "Message retention cleanup failed for {}: {error}",
                        encode_node_utf8(&path)
                    );
                }
            }
        })
        .map_err(|error| ControlDbError::new(format!("Cannot start message retention timer: {error}")))?;
    retained.retention_thread.get_or_init(|| worker.thread().clone());
    Ok(())
}

/// `retainControlDbConnection`; dropping the returned guard releases the connection.
pub fn retain_control_db_connection(
    control_db_path: impl Into<JsString>,
) -> Result<RetainedControlDbGuard, ControlDbError> {
    let control_db_path = control_db_path.into();
    let retained = {
        let existing = retained_control_dbs()
            .lock()
            .expect("retained control db mutex")
            .get(&control_db_path)
            .cloned();
        match existing {
            Some(retained) => retained,
            None => open_retained_control_db(&control_db_path)?,
        }
    };
    *retained.retain_count.lock().expect("retained count mutex") += 1;
    Ok(RetainedControlDbGuard {
        control_db_path,
        retained,
        released: false,
    })
}

/// Guard for a retained control-db connection.
pub struct RetainedControlDbGuard {
    control_db_path: JsString,
    retained: Arc<RetainedControlDb>,
    released: bool,
}

impl RetainedControlDbGuard {
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut retain_count = self.retained.retain_count.lock().expect("retained count mutex");
        *retain_count -= 1;
        let close = *retain_count == 0 && *self.retained.active_calls.lock().expect("retained call mutex") == 0;
        drop(retain_count);
        if close {
            close_released_control_db(&self.control_db_path, &self.retained);
        }
    }
}

impl Drop for RetainedControlDbGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}
