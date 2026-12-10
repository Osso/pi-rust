//! The process-global theme: registered themes, `init_theme`/`set_theme` with the `dark`
//! fallback, change callbacks, and the custom-theme file watcher that reloads the current theme.

use super::*;

#[derive(Default)]
pub(super) struct ThemeState {
    pub(super) builtin: Option<JsObject>,
    pub(super) registered: indexmap::IndexMap<JsString, Arc<Theme>>,
    pub(super) current_theme_name: Option<JsString>,
    pub(super) global_theme: Option<Arc<Theme>>,
    pub(super) on_theme_change: Option<Rc<dyn Fn()>>,
    pub(super) watcher: Option<notify::RecommendedWatcher>,
    pub(super) watcher_task: Option<tokio::task::JoinHandle<()>>,
    pub(super) reload_timer: Option<tokio::task::JoinHandle<()>>,
}

thread_local! {
    static STATE: RefCell<ThemeState> = RefCell::new(ThemeState::default());
}

pub(super) fn with_state<R>(f: impl FnOnce(&mut ThemeState) -> R) -> R {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

// ============================================================================
// Global Theme Instance
// ============================================================================

/// Theme lookup used by components. An uninitialized theme reaches the
/// process-level uncaught error handler.
pub fn current_theme() -> Arc<Theme> {
    try_current_theme()
        .unwrap_or_else(|error| crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message()))
}

/// Fallible [`current_theme`]: `Err` when `initTheme` has not installed a theme.
pub fn try_current_theme() -> Result<Arc<Theme>, ThemeError> {
    with_state(|state| state.global_theme.clone()).ok_or(ThemeError::NotInitialized)
}

/// Non-panicking [`current_theme`] for callers that surface the error.
pub fn current_theme_if_initialized() -> Option<Arc<Theme>> {
    with_state(|state| state.global_theme.clone())
}

/// Run `f` with the global theme.
pub fn with_theme<R>(f: impl FnOnce(&Theme) -> R) -> R {
    let theme = current_theme();
    f(&theme)
}

/// `--no-themes` for the whole process: startup prompts resolve themes on worker threads too.
static THEME_DISCOVERY_DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Enable or disable unregistered custom theme discovery for the process.
pub fn set_theme_discovery_enabled(enabled: bool) {
    THEME_DISCOVERY_DISABLED.store(!enabled, std::sync::atomic::Ordering::Relaxed);
}

pub fn theme_discovery_enabled() -> bool {
    !THEME_DISCOVERY_DISABLED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Replace the registered theme set.
pub fn set_registered_themes(themes: Vec<Arc<Theme>>) -> Result<(), ThemeError> {
    with_state(|state| state.registered.clear());
    for theme in themes {
        let Some(name) = theme.name.clone().filter(|name| !name.is_empty()) else {
            continue;
        };
        assert_theme_name_is_valid(&name)?;
        with_state(|state| state.registered.insert(name, theme));
    }
    Ok(())
}

fn set_global_theme(theme: Arc<Theme>) {
    with_state(|state| state.global_theme = Some(theme));
}

/// Initialize the global theme, falling back to `dark` on load failure.
///
/// If loading the fallback fails too (e.g. missing built-in themes),
/// return that error to the caller.
pub fn init_theme(theme_name: Option<&JsString>, enable_watcher: bool) -> Result<(), ThemeError> {
    let name = theme_name
        .cloned()
        .unwrap_or_else(|| get_default_theme().as_str().into());
    with_state(|state| state.current_theme_name = Some(name.clone()));
    let initialized = load_theme(&name, None).and_then(|theme| {
        set_global_theme(theme);
        if enable_watcher {
            start_theme_watcher()?;
        }
        Ok(())
    });
    if initialized.is_err() {
        with_state(|state| state.current_theme_name = Some("dark".into()));
        let dark = load_theme(&"dark".into(), None)?;
        set_global_theme(dark);
    }
    Ok(())
}

/// Result of [`set_theme`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetThemeResult {
    pub success: bool,
    pub error: Option<JsString>,
}

/// Switch the global theme, falling back to `dark` and reporting the failure.
///
/// If loading the dark fallback fails, return that error to the caller.
pub fn set_theme(name: &JsString, enable_watcher: bool) -> Result<SetThemeResult, ThemeError> {
    with_state(|state| state.current_theme_name = Some(name.to_owned()));
    let result = crate::utils::uncaught::catch_panics(|| {
        let theme = load_theme(name, None)?;
        set_global_theme(theme);
        if enable_watcher {
            start_theme_watcher()?;
        }
        let callback = with_state(|state| state.on_theme_change.clone());
        if let Some(callback) = callback {
            callback();
        }
        Ok::<_, ThemeError>(())
    });
    let error = match result {
        Ok(Ok(())) => {
            return Ok(SetThemeResult {
                success: true,
                error: None,
            });
        }
        Ok(Err(error)) => error.message(),
        Err(error) => caught_theme_error_message(error.as_ref()),
    };
    with_state(|state| state.current_theme_name = Some("dark".into()));
    let dark = load_theme(&"dark".into(), None)?;
    set_global_theme(dark);
    Ok(SetThemeResult {
        success: false,
        error: Some(error),
    })
}

fn caught_theme_error_message(error: &(dyn std::any::Any + Send)) -> JsString {
    if let Some(error) = error.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
        return error.message.clone();
    }
    if let Some(error) = error.downcast_ref::<crate::utils::uncaught::UncaughtError>() {
        return error.message.clone();
    }
    if let Some(message) = error.downcast_ref::<String>() {
        return message.into();
    }
    if let Some(message) = error.downcast_ref::<&str>() {
        return (*message).into();
    }
    crate::utils::uncaught::format_uncaught(error)
}

/// Use an in-memory theme instance; stops the file watcher.
pub fn set_theme_instance(theme: Arc<Theme>) {
    set_global_theme(theme);
    with_state(|state| state.current_theme_name = Some("<in-memory>".into()));
    stop_theme_watcher();
    let callback = with_state(|state| state.on_theme_change.clone());
    if let Some(callback) = callback {
        callback();
    }
}

pub fn on_theme_change(callback: Rc<dyn Fn()>) {
    with_state(|state| state.on_theme_change = Some(callback));
}

fn start_theme_watcher() -> Result<(), ThemeError> {
    stop_theme_watcher();

    let Some(watched_theme_name) = with_state(|state| state.current_theme_name.clone()) else {
        return Ok(());
    };
    if watched_theme_name == "dark" || watched_theme_name == "light" {
        return Ok(());
    }

    let Some((theme_file, theme_directory, watched_file_name)) = find_theme_watch_paths(&watched_theme_name)? else {
        return Ok(());
    };
    if !exists_sync(&theme_file) {
        return Ok(());
    }

    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    let errors = sender.clone();
    let watcher = watch_with_error_handler(
        &theme_directory,
        move |_event, filename| {
            let _ = sender.send(ThemeWatchEvent::File(filename));
        },
        move || {
            let _ = errors.send(ThemeWatchEvent::Error);
        },
    );
    let task = tokio::task::spawn_local(watch_theme_events(
        events,
        watched_theme_name,
        theme_file,
        watched_file_name,
    ));
    with_state(|state| {
        state.watcher = watcher;
        state.watcher_task = Some(task);
    });
    Ok(())
}

fn find_theme_watch_paths(watched_theme_name: &JsString) -> Result<Option<(JsString, PathBuf, JsString)>, ThemeError> {
    let registered_source_path = with_state(|state| {
        state
            .registered
            .get(watched_theme_name)
            .and_then(|theme| theme.source_path.clone())
    });
    let paths = if let Some(theme_file) = registered_source_path {
        let theme_path = PathBuf::from(encode_node_utf8(&theme_file));
        let Some(file_name) = theme_path.file_name() else {
            return Ok(None);
        };
        let theme_directory = theme_path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        (
            theme_file,
            theme_directory,
            pi_js_compat::node_fs::decode_node_path(file_name),
        )
    } else {
        let Some(custom_themes_dir) = loading::custom_theme_discovery_dir()? else {
            return Ok(None);
        };
        let watched_file_name = watched_theme_name.clone() + ".json";
        let theme_file = custom_themes_dir.clone() + "/" + &watched_file_name;
        let theme_directory = PathBuf::from(encode_node_utf8(&custom_themes_dir));
        (theme_file, theme_directory, watched_file_name)
    };
    Ok(Some(paths))
}

async fn watch_theme_events(
    mut events: tokio::sync::mpsc::UnboundedReceiver<ThemeWatchEvent>,
    watched_theme_name: JsString,
    theme_file: JsString,
    watched_file_name: JsString,
) {
    while let Some(event) = events.recv().await {
        match event {
            ThemeWatchEvent::Error => with_state(|state| close_watcher(state.watcher.take())),
            ThemeWatchEvent::File(filename) => {
                if is_current_theme(&watched_theme_name)
                    && matches_watched_file(filename.as_deref(), &watched_file_name)
                {
                    schedule_theme_reload(&watched_theme_name, &theme_file);
                }
            }
        }
    }
}

fn matches_watched_file(filename: Option<&Path>, watched_file_name: &JsString) -> bool {
    filename.is_none_or(|filename| {
        filename
            .file_name()
            .map(pi_js_compat::node_fs::decode_node_path)
            .as_ref()
            == Some(watched_file_name)
    })
}

enum ThemeWatchEvent {
    File(Option<PathBuf>),
    Error,
}

fn is_current_theme(name: &JsString) -> bool {
    with_state(|state| state.current_theme_name.as_ref() == Some(name))
}

fn schedule_theme_reload(watched_name: &JsString, theme_file: &JsString) {
    with_state(|state| {
        if let Some(timer) = state.reload_timer.take() {
            timer.abort();
        }
    });
    let watched_name = watched_name.clone();
    let theme_file = theme_file.clone();
    let timer = tokio::task::spawn_local(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        with_state(|state| state.reload_timer = None);
        if !is_current_theme(&watched_name) || !exists_sync(&theme_file) {
            return;
        }
        crate::utils::uncaught::swallow_panics(|| reload_watched_theme(watched_name, &theme_file));
    });
    with_state(|state| state.reload_timer = Some(timer));
}

fn reload_watched_theme(watched_name: JsString, theme_file: &JsString) {
    let Ok(reloaded_theme) = load_theme_from_path(theme_file, None) else {
        return;
    };
    let theme = Arc::new(reloaded_theme);
    let callback = with_state(|state| {
        state.registered.insert(watched_name, theme.clone());
        state.global_theme = Some(theme);
        state.on_theme_change.clone()
    });
    if let Some(callback) = callback {
        callback();
    }
}

pub fn stop_theme_watcher() {
    with_state(|state| {
        if let Some(timer) = state.reload_timer.take() {
            timer.abort();
        }
        if let Some(task) = state.watcher_task.take() {
            task.abort();
        }
        close_watcher(state.watcher.take());
    });
}
