//! Session picker helpers (`cli/session-picker.ts`).
//!
//! Session loading/filtering/ordering and the startup selector event loop.

use pi_ai::request::CallbackError;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use pi_js_compat::js_json::JsString;
use pi_tui::TUI;
use pi_tui::terminal::Terminal;
use pi_tui::tui::{Component, ComponentRef, Focusable, TuiExt};

use crate::cli::startup_ui::{create_startup_tui, start_startup_tui};
use crate::core::keybindings::KeybindingsManager;
use crate::core::resident_session::is_resident_session;
use crate::core::session_manager::SessionInfo;
use crate::core::settings_manager::SettingsManager;
use crate::modes::interactive::components::session_selector::{SessionListLoader, SessionSelectorComponent};

pub use crate::core::session_manager::SessionListProgress;

/// Future returned by [`SessionLoader::load`]; the TUI runs on a local set, so
/// it carries no `Send` bound.
pub type SessionListFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// `SessionsLoader`.
pub trait SessionLoader {
    fn load<'a>(
        &'a self,
        on_progress: Option<SessionListProgress<'a>>,
    ) -> SessionListFuture<'a, Result<Vec<SessionInfo>, JsString>>;
}

/// `loadSessions`: filter by archive flag and order named sessions first (for
/// the non-archived list) then by modification time descending.
pub async fn load_sessions<'a>(
    loader: &'a dyn SessionLoader,
    on_progress: Option<SessionListProgress<'a>>,
    archived: bool,
) -> Result<Vec<SessionInfo>, JsString> {
    let sessions = loader.load(on_progress).await?;
    let mut filtered_sessions: Vec<SessionInfo> = sessions
        .into_iter()
        .filter(|session| !is_resident_session(session))
        .filter(|session| session.is_archived.unwrap_or(false) == archived)
        .collect();
    pi_js_compat::array_sort::js_array_sort(&mut filtered_sessions, |left, right| {
        let left_named = crate::modes::interactive::components::session_selector_search::has_session_name(left);
        let right_named = crate::modes::interactive::components::session_selector_search::has_session_name(right);
        if !archived && left_named != right_named {
            return if left_named { -1.0 } else { 1.0 };
        }
        right.modified - left.modified
    });
    Ok(filtered_sessions)
}

/// Outcome of [`select_session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectSessionOutcome<T = JsString> {
    /// The validated selection, or the path for an identity validator.
    Selected(T),
    /// The user cancelled (`No session selected`).
    Cancelled,
    /// `onExit`: the selector asked to exit the process with status 0.
    Exited,
}

/// Options for [`select_session`].
pub struct SelectSessionOptions<'a, T = JsString> {
    pub settings_manager: &'a SettingsManager,
    pub terminal: Rc<RefCell<dyn Terminal>>,
    pub env: &'a BTreeMap<String, String>,
    pub control_db_path: Option<&'a JsString>,
    pub archived_sessions_loader: Option<Arc<dyn SessionLoader>>,
    pub validate_selection: ValidateSelection<T>,
}

/// `validateSelection`: returns the selection or an error to display without closing the picker.
/// Path-only callers pass an identity validator.
pub type ValidateSelection<T = JsString> = Arc<dyn Fn(&JsString) -> Result<T, JsString>>;

/// Selector events consumed by the picker loop.
enum SelectEvent<T> {
    Selected(T),
    Cancelled,
    Exited,
    ValidationError(JsString),
}

/// TUI child that lends the selector to the picker loop.
///
/// Async selector work is polled once per UI turn without blocking input.
struct SelectorHost {
    component: SessionSelectorComponent,
}

impl Component for SelectorHost {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.component.render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        self.component.handle_input(data);
    }

    fn invalidate(&mut self) {
        self.component.invalidate();
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        self.component.as_focusable_mut()
    }

    fn as_container(&self) -> Option<&pi_tui::tui::Container> {
        self.component.as_container()
    }
}

/// `selectSession`: show the TUI session selector and return the validated selection.
pub async fn select_session<T: 'static>(
    current_sessions_loader: Arc<dyn SessionLoader>,
    all_sessions_loader: Arc<dyn SessionLoader>,
    options: SelectSessionOptions<'_, T>,
) -> Result<SelectSessionOutcome<T>, CallbackError> {
    let ui = create_startup_tui(options.settings_manager, Rc::clone(&options.terminal), options.env).await?;
    let keybindings = KeybindingsManager::create(None).map_err(CallbackError::from)?;
    keybindings.clone().install();

    let (sender, receiver) = channel::<SelectEvent<T>>();
    let callbacks = picker_callbacks(sender, options.validate_selection);
    let request_render = {
        let ui = Rc::clone(&ui);
        Rc::new(move || ui.request_render(false)) as Rc<dyn Fn()>
    };
    let control_db_path = options.control_db_path.cloned();
    let selector = SessionSelectorComponent::new(
        session_list_loader(current_sessions_loader, false),
        session_list_loader(all_sessions_loader, false),
        callbacks.on_select,
        callbacks.on_cancel,
        callbacks.on_exit,
        request_render,
        crate::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: Some(false),
            keybindings: Some(keybindings),
            control_db_path,
            archived_sessions_loader: options
                .archived_sessions_loader
                .map(|loader| session_list_loader(loader, true)),
            current_session_file_path: None,
        },
    );
    let host = mount_selector_host(&ui, selector);
    start_startup_tui(&ui, options.settings_manager, options.env)?;

    let outcome = wait_for_picker_outcome(&ui, &host, &receiver);
    ui.stop()?;
    Ok(outcome)
}

fn mount_selector_host(ui: &TUI, selector: SessionSelectorComponent) -> Rc<RefCell<SelectorHost>> {
    let host = Rc::new(RefCell::new(SelectorHost { component: selector }));
    let host_ref: ComponentRef = Rc::clone(&host) as ComponentRef;
    ui.add_child(Rc::clone(&host_ref));
    // The host forwards focus to the list and applies each key's callbacks before the next key.
    ui.set_focus(Some(host_ref));
    host
}

/// Selector callbacks that report the first selection or cancellation, and every exit, to the picker loop.
struct PickerCallbacks {
    on_select: Rc<dyn Fn(JsString)>,
    on_cancel: Rc<dyn Fn()>,
    on_exit: Rc<dyn Fn()>,
}

fn picker_callbacks<T: 'static>(
    sender: std::sync::mpsc::Sender<SelectEvent<T>>,
    validate_selection: ValidateSelection<T>,
) -> PickerCallbacks {
    let resolved = Rc::new(RefCell::new(false));
    let on_select = {
        let sender = sender.clone();
        let resolved = Rc::clone(&resolved);
        Rc::new(move |path: JsString| {
            if *resolved.borrow() {
                return;
            }
            match validate_selection(&path) {
                Ok(selection) => {
                    *resolved.borrow_mut() = true;
                    let _ = sender.send(SelectEvent::Selected(selection));
                }
                Err(message) => {
                    let _ = sender.send(SelectEvent::ValidationError(message));
                }
            }
        })
    };
    let on_cancel = {
        let sender = sender.clone();
        Rc::new(move || {
            if resolved.replace(true) {
                return;
            }
            let _ = sender.send(SelectEvent::Cancelled);
        })
    };
    let on_exit = Rc::new(move || {
        let _ = sender.send(SelectEvent::Exited);
    });
    PickerCallbacks {
        on_select,
        on_cancel,
        on_exit,
    }
}

fn wait_for_picker_outcome<T>(
    ui: &TUI,
    host: &RefCell<SelectorHost>,
    receiver: &Receiver<SelectEvent<T>>,
) -> SelectSessionOutcome<T> {
    let poll_outcome = || match receiver.try_recv() {
        Ok(SelectEvent::Selected(selection)) => Some(SelectSessionOutcome::Selected(selection)),
        Ok(SelectEvent::Cancelled) | Err(TryRecvError::Disconnected) => Some(SelectSessionOutcome::Cancelled),
        Ok(SelectEvent::Exited) => Some(SelectSessionOutcome::Exited),
        Ok(SelectEvent::ValidationError(message)) => {
            host.borrow_mut().component.show_error(&message);
            None
        }
        Err(TryRecvError::Empty) => None,
    };
    loop {
        let mut outcome = None;
        ui.base().process_events_with(|| {
            outcome = poll_outcome();
            outcome.is_none()
        });
        if let Some(outcome) = outcome {
            return outcome;
        }
        host.borrow_mut().component.poll(Instant::now());
        if let Some(outcome) = poll_outcome() {
            return outcome;
        }
        ui.base()
            .flush_pending_renders()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn session_list_loader(loader: Arc<dyn SessionLoader>, archived: bool) -> SessionListLoader {
    Rc::new(move |on_progress| {
        let loader = Arc::clone(&loader);
        Box::pin(async move {
            let mut progress =
                on_progress.map(|callback| move |loaded: usize, total: usize| callback(loaded as f64, total as f64));
            let progress = progress.as_mut().map(|callback| callback as SessionListProgress<'_>);
            load_sessions(loader.as_ref(), progress, archived).await
        })
    })
}

const POLL_INTERVAL: Duration = Duration::from_millis(5);
