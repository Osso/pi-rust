//! Serializes file mutations that target the same canonical path.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use crate::core::extensions::types::HandlerError;
use crate::utils::paths::node_resolve;
use pi_js_compat::js_json::{JsString, JsValue};
use tokio::sync::oneshot;

struct Tail {
    generation: u64,
    released: oneshot::Receiver<()>,
}

fn queues() -> MutexGuard<'static, HashMap<JsString, Tail>> {
    static QUEUES: LazyLock<Mutex<HashMap<JsString, Tail>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    QUEUES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Resolves `file_path` to an absolute path and, when it exists, its canonical form.
async fn mutation_queue_key(file_path: &JsString) -> io::Result<JsString> {
    let resolved = node_resolve("", file_path).map_err(|error| io::Error::other(HandlerError::from(error)))?;
    match pi_js_compat::node_fs::realpath(&resolved).await {
        Ok(canonical) => Ok(canonical),
        Err(error)
            if error
                .value()
                .get("code")
                .and_then(JsValue::as_string)
                .is_some_and(|code| code == "ENOENT" || code == "ENOTDIR") =>
        {
            Ok(resolved)
        }
        Err(error) => Err(io::Error::other(HandlerError::from(error))),
    }
}

/// Runs `operation` after every earlier mutation of the same file has finished.
///
/// Operations for different files still run in parallel. The queue is released
/// even when the operation fails or panics. Fails only when the path cannot be
/// resolved; the operation's own result is returned unchanged.
pub async fn with_file_mutation_queue<T, F, Fut>(file_path: &JsString, operation: F) -> io::Result<T>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = T>,
{
    let generation = next_generation();
    let (release, released) = oneshot::channel();
    let (key, previous) = {
        let _registration = registration().await;
        let key = mutation_queue_key(file_path).await?;
        let previous = queues().insert(key.clone(), Tail { generation, released });
        (key, previous)
    };
    let mut slot = QueueSlot {
        key,
        generation,
        previous,
        release: Some(release),
    };
    if let Some(previous) = slot.previous.as_mut() {
        let _ = (&mut previous.released).await;
    }
    slot.previous = None;
    let result = operation().await;
    drop(slot);
    Ok(result)
}

/// Serializes async key resolution and queue registration in source call order.
async fn registration() -> tokio::sync::MutexGuard<'static, ()> {
    static REGISTRATION: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));
    REGISTRATION.lock().await
}

fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One registered mutation. Dropping it releases the next mutation; a mutation dropped while it
/// still waits keeps the chain, like a frozen promise whose caller stopped awaiting it.
struct QueueSlot {
    key: JsString,
    generation: u64,
    previous: Option<Tail>,
    release: Option<oneshot::Sender<()>>,
}

impl QueueSlot {
    fn release(key: &JsString, generation: u64, release: oneshot::Sender<()>) {
        let _ = release.send(());
        let mut queues = queues();
        let is_current = queues.get(key).is_some_and(|tail| tail.generation == generation);
        if is_current {
            queues.remove(key);
        }
    }
}

impl Drop for QueueSlot {
    fn drop(&mut self) {
        let Some(release) = self.release.take() else {
            return;
        };
        let key = self.key.clone();
        let generation = self.generation;
        match (self.previous.take(), tokio::runtime::Handle::try_current()) {
            (Some(previous), Ok(runtime)) => {
                runtime.spawn(async move {
                    let _ = previous.released.await;
                    Self::release(&key, generation, release);
                });
            }
            _ => Self::release(&key, generation, release),
        }
    }
}
