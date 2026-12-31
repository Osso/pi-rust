//! Control DB connections: immediate transactions, the shared retained connection per path and its retention timer and guard.

use std::cell::Cell;
use std::panic::Location;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::*;

const LOCK_WAIT: Duration = Duration::from_millis(DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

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

/// Runs `operation` without a wait for the write lock: while another connection holds the lock,
/// a write fails at once with a contention error.
fn without_lock_wait<T>(
    db: &Connection,
    operation: impl FnOnce(&Connection) -> Result<T, ControlDbError>,
) -> Result<T, ControlDbError> {
    db.busy_timeout(Duration::ZERO)?;
    let result = operation(db);
    db.busy_timeout(LOCK_WAIT)?;
    result
}

/// Runs a write that a later run repeats. Skips it while another connection holds the write lock.
pub(super) fn skip_while_locked(
    db: &Connection,
    write: impl FnOnce(&Connection) -> Result<(), ControlDbError>,
) -> Result<(), ControlDbError> {
    match without_lock_wait(db, write) {
        Err(error) if error.is_contention() => Ok(()),
        result => result,
    }
}

/// Runs a write on an async thread. While another connection holds the write lock, other tasks
/// of the thread continue. `write` must use the retained connection of `control_db_path`.
pub async fn write_when_unlocked<T>(
    control_db_path: &JsString,
    mut write: impl FnMut() -> Result<T, ControlDbError>,
) -> Result<T, ControlDbError> {
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match with_control_db(control_db_path, |db| without_lock_wait(db, |_| write())) {
            Err(error) if error.is_contention() && Instant::now() < deadline => {
                tokio::time::sleep(LOCK_RETRY_INTERVAL).await;
            }
            result => return result,
        }
    }
}

/// The longest wait of a thread for the retained connection, and the code that held it when the wait began.
#[derive(Clone, Copy)]
pub struct ConnectionWait {
    pub waited: Duration,
    pub holder: Option<&'static Location<'static>>,
}

thread_local! {
    static LONGEST_WAIT: Cell<Option<ConnectionWait>> = const { Cell::new(None) };
}

/// Returns the longest wait of this thread since the last call.
pub fn take_longest_connection_wait() -> Option<ConnectionWait> {
    LONGEST_WAIT.take()
}

struct RetainedControlDb {
    connection: ReentrantMutex<RefCell<Option<Connection>>>,
    holder: Mutex<Option<&'static Location<'static>>>,
    /// Retains and running calls. Changes only under the lock of `retained_control_dbs`.
    users: AtomicUsize,
    retention_thread: OnceLock<std::thread::Thread>,
}

impl RetainedControlDb {
    fn lock_connection(&self) -> ReentrantMutexGuard<'_, RefCell<Option<Connection>>> {
        if let Some(guard) = self.connection.try_lock() {
            return guard;
        }
        let holder = *self.holder.lock().expect("connection holder mutex");
        let started = Instant::now();
        let guard = self.connection.lock();
        let wait = ConnectionWait {
            waited: started.elapsed(),
            holder,
        };
        if LONGEST_WAIT.get().is_none_or(|longest| longest.waited < wait.waited) {
            LONGEST_WAIT.set(Some(wait));
        }
        guard
    }

    fn replace_holder(&self, holder: Option<&'static Location<'static>>) -> Option<&'static Location<'static>> {
        std::mem::replace(&mut *self.holder.lock().expect("connection holder mutex"), holder)
    }
}

/// Keyed by the raw path string, as the source `Map` is.
fn retained_control_dbs() -> &'static Mutex<HashMap<JsString, Arc<RetainedControlDb>>> {
    static RETAINED: OnceLock<Mutex<HashMap<JsString, Arc<RetainedControlDb>>>> = OnceLock::new();
    RETAINED.get_or_init(|| Mutex::new(HashMap::new()))
}

#[track_caller]
pub fn with_control_db<T>(
    control_db_path: &JsString,
    callback: impl FnOnce(&Connection) -> Result<T, ControlDbError>,
) -> Result<T, ControlDbError> {
    if let Some(retained) = use_retained_control_db(control_db_path) {
        let result = {
            let guard = retained.lock_connection();
            let outer_holder = retained.replace_holder(Some(Location::caller()));
            let connection = guard.borrow();
            let result = match connection.as_ref() {
                Some(connection) => callback(connection),
                None => Err(ControlDbError::new("SQLite database is closed")),
            };
            retained.replace_holder(outer_holder);
            result
        };
        remove_control_db_user(control_db_path, &retained);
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

/// Adds a user to the retained connection, if one is open.
fn use_retained_control_db(control_db_path: &JsString) -> Option<Arc<RetainedControlDb>> {
    let databases = retained_control_dbs().lock().expect("retained control db mutex");
    let retained = databases.get(control_db_path)?;
    retained.users.fetch_add(1, Ordering::Relaxed);
    Some(Arc::clone(retained))
}

/// Closes the connection when its last user leaves.
fn remove_control_db_user(control_db_path: &JsString, retained: &RetainedControlDb) {
    {
        let mut databases = retained_control_dbs().lock().expect("retained control db mutex");
        if retained.users.fetch_sub(1, Ordering::Relaxed) > 1 {
            return;
        }
        databases.remove(control_db_path);
    }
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
    let result: Result<(), ControlDbError> = (|| {
        configure_shared_sqlite_database(&db, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS)?;
        initialize_schema(&db, None)?;
        // The commit that fills the WAL would otherwise write about 4 MB on the caller's thread.
        // `maintain_control_db` does it instead.
        Ok(db.execute_batch("PRAGMA wal_autocheckpoint = 0")?)
    })();
    result?;
    let retained = Arc::new(RetainedControlDb {
        connection: ReentrantMutex::new(RefCell::new(Some(db))),
        holder: Mutex::new(None),
        users: AtomicUsize::new(1),
        retention_thread: OnceLock::new(),
    });
    start_retention_timer(&retained, control_db_path)?;
    retained_control_dbs()
        .lock()
        .expect("retained control db mutex")
        .insert(control_db_path.clone(), Arc::clone(&retained));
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
                if retained.connection.lock().borrow().is_none() {
                    break;
                }
                if let Err(error) = maintain_control_db(&path) {
                    eprintln!(
                        "Control database maintenance failed for {}: {error}",
                        encode_node_utf8(&path)
                    );
                }
            }
        })
        .map_err(|error| ControlDbError::new(format!("Cannot start control database maintenance: {error}")))?;
    retained.retention_thread.get_or_init(|| worker.thread().clone());
    Ok(())
}

/// Removes expired messages and copies the WAL into the database file. Uses its own connection, so
/// callers of the retained connection do not wait for the disk.
fn maintain_control_db(control_db_path: &JsString) -> Result<(), ControlDbError> {
    let db = create_writable_control_db(control_db_path)?;
    configure_shared_sqlite_database(&db, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS)?;
    skip_while_locked(&db, retention::cleanup_expired_messages)?;
    db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))?;
    Ok(())
}

/// `retainControlDbConnection`; dropping the returned guard releases the connection.
pub fn retain_control_db_connection(
    control_db_path: impl Into<JsString>,
) -> Result<RetainedControlDbGuard, ControlDbError> {
    let control_db_path = control_db_path.into();
    let retained = match use_retained_control_db(&control_db_path) {
        Some(retained) => retained,
        None => {
            // Setup can wait for another process: it must not stop the calls to other databases.
            let setup_lock = setup_lock(&control_db_path);
            let _guard = setup_lock.lock().expect("control db setup mutex");
            match use_retained_control_db(&control_db_path) {
                Some(retained) => retained,
                None => open_retained_control_db(&control_db_path)?,
            }
        }
    };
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
        remove_control_db_user(&self.control_db_path, &self.retained);
    }
}

impl Drop for RetainedControlDbGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_of_a_busy_database_does_not_stop_calls_to_another() {
        let directory = tempfile::tempdir().unwrap();
        let path = |name: &str| JsString::from(directory.path().join(name).to_str().unwrap());
        let (busy, other) = (path("busy.sqlite"), path("other.sqlite"));
        let _other = retain_control_db_connection(other.clone()).unwrap();
        let writer = Connection::open(directory.path().join("busy.sqlite")).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::scope(|scope| {
            let setup = scope.spawn(|| retain_control_db_connection(busy.clone()).map(drop));
            std::thread::sleep(Duration::from_millis(300));
            assert!(!setup.is_finished(), "the setup waits for the writer");
            let started = Instant::now();
            with_control_db(&other, |_| Ok(())).unwrap();
            let waited = started.elapsed();
            writer.execute_batch("ROLLBACK").unwrap();
            assert!(waited < Duration::from_secs(1), "{waited:?}");
            setup.join().unwrap().unwrap();
        });
    }

    #[test]
    fn a_release_at_the_end_of_a_call_does_not_hang() {
        let directory = tempfile::tempdir().unwrap();
        let path = JsString::from(directory.path().join("control.sqlite").to_str().unwrap());
        for _ in 0..500 {
            let guard = retain_control_db_connection(path.clone()).unwrap();
            let both_ready = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    with_control_db(&path, |_| {
                        both_ready.wait();
                        Ok(())
                    })
                    .unwrap();
                });
                both_ready.wait();
                drop(guard);
            });
        }
    }

    #[tokio::test]
    async fn a_write_waits_for_the_lock_without_holding_the_thread() {
        let directory = tempfile::tempdir().unwrap();
        let path = JsString::from(directory.path().join("control.sqlite").to_str().unwrap());
        let _retained = retain_control_db_connection(path.clone()).unwrap();
        let other = create_sqlite_database(&encode_node_utf8(&path)).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();

        let write = write_when_unlocked(&path, || {
            with_control_db(&path, |db| Ok(db.execute_batch("CREATE TABLE written (id INTEGER)")?))
        });
        let other_task = async {
            let started = Instant::now();
            tokio::time::sleep(Duration::from_millis(100)).await;
            let waited = started.elapsed();
            other.execute_batch("ROLLBACK").unwrap();
            waited
        };
        let (written, waited) = tokio::join!(write, other_task);

        written.unwrap();
        assert!(waited < Duration::from_secs(1), "the thread was held for {waited:?}");
        with_control_db(&path, |db| Ok(db.execute_batch("SELECT id FROM written")?)).unwrap();
    }

    #[test]
    fn a_wait_for_the_connection_names_the_code_that_held_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = JsString::from(directory.path().join("control.sqlite").to_str().unwrap());
        let _retained = retain_control_db_connection(path.clone()).unwrap();
        let (holding, held) = std::sync::mpsc::channel();
        let holder_path = path.clone();
        let holder_line = line!() + 2;
        let holder = std::thread::spawn(move || {
            with_control_db(&holder_path, |_| {
                holding.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                Ok(())
            })
            .unwrap();
        });
        held.recv().unwrap();
        with_control_db(&path, |_| Ok(())).unwrap();
        let wait = take_longest_connection_wait().expect("the wait is recorded");
        assert!(wait.waited > Duration::from_millis(50), "{:?}", wait.waited);
        let position = wait.holder.expect("the holder is recorded");
        assert_eq!((position.file(), position.line()), (file!(), holder_line));
        assert!(take_longest_connection_wait().is_none());
        holder.join().unwrap();
    }

    #[test]
    fn a_small_write_leaves_the_wal_checkpoint_to_the_maintenance_thread() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("control.sqlite");
        let path = JsString::from(file.to_str().unwrap());
        let _retained = retain_control_db_connection(path.clone()).unwrap();
        let other = create_sqlite_database(&encode_node_utf8(&path)).unwrap();
        other
            .execute_batch(
                "PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE written (value BLOB);
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1100)
                 INSERT INTO written SELECT randomblob(3900) FROM n;",
            )
            .unwrap();
        let database_size = || std::fs::metadata(&file).unwrap().len();
        let before = database_size();

        with_control_db(&path, |db| Ok(db.execute_batch("INSERT INTO written VALUES (NULL)")?)).unwrap();
        assert_eq!(database_size(), before, "the small write ran the checkpoint");

        maintain_control_db(&path).unwrap();
        assert!(database_size() > before + 4_000_000);
    }
}
