//! Ported from `coding-agent/src/modes/interactive/components/session-selector.ts`.

use pi_js_compat::{js_format, js_json::JsString};
use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use pi_ai::request::BoxFuture;
use pi_tui::components::dynamic_border::DynamicBorder;
use pi_tui::components::input::{Input, InputOptions};
use pi_tui::keybindings::get_keybindings;
use pi_tui::tui::{Component, ComponentRef, Container, Focusable, component};
use pi_tui::utils::{truncate_to_width_with, visible_width};
use pi_tui::{Spacer, Text};

use super::keybinding_hints::{key_hint, key_text};
use super::session_selector_search::{
    NameFilter, SortMode, filter_and_sort_sessions, has_session_messages, has_session_name, parse_search_query,
};
use crate::core::keybindings::KeybindingsManager;
use crate::core::session_archive_storage::{archive_persisted_session, read_live_session_paths};
use crate::core::session_delete::{SessionDeleteResult, delete_session_tree};
use crate::core::session_manager::SessionInfo;
use crate::modes::interactive::theme::{ThemeBg, ThemeColor, with_theme};
use crate::utils::paths::{canonicalize_path, node_resolve, shorten_home_path};
use crate::utils::uncaught::{ERROR, throw_uncaught};

/// Refusal text when another live Pi process (or an unfinished agent) owns `path`; deleting or
/// archiving it would pull the transcript out from under its writer (QA r71, Supervisor-approved
/// 2026-12-08). A failed liveness read also refuses.
fn live_session_error(db: Option<&JsString>, path: &JsString) -> Option<JsString> {
    let db = db.filter(|db| !db.is_empty() && pi_js_compat::node_fs::exists_sync(db))?;
    match read_live_session_paths(db) {
        Ok(live) => node_resolve("", path)
            .ok()
            .filter(|resolved| live.contains(resolved))
            .map(|_| JsString::from("Session is open in another pi process; close it first")),
        Err(error) => Some(error.message),
    }
}

mod header;
mod list;

pub use header::{SessionSelectorHeader, StatusKind, StatusMessage};
pub use list::{SessionList, SessionListCallbacks};

/// `(loaded, total)` progress callback.
pub type ProgressCallback = Rc<dyn Fn(f64, f64)>;

/// Async session-list loader (`SessionListProgress => Promise<SessionInfo[]>`).
///
/// The interactive TUI runs on a single-threaded local set, so the loader
/// future carries no `Send` bound.
pub type SessionListLoader =
    Rc<dyn Fn(Option<ProgressCallback>) -> Pin<Box<dyn Future<Output = Result<Vec<SessionInfo>, JsString>> + 'static>>>;

/// Async rename callback (`(sessionPath, currentName) => Promise<void>`).
pub type RenameSessionFn = Rc<dyn Fn(JsString, Option<JsString>) -> BoxFuture<'static, Result<(), JsString>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionScope {
    Current,
    All,
    Archived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadReason {
    Initial,
    Refresh,
    Toggle,
}

fn selector_border() -> ComponentRef {
    component(DynamicBorder::new(Rc::new(|text| {
        with_theme(|theme| theme.fg(ThemeColor::Accent, text))
    })))
}

pub(super) fn truncate(text: &JsString, width: usize, ellipsis: &str) -> JsString {
    truncate_to_width_with(text, width, ellipsis, false)
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

pub(super) fn shorten_path(path: &JsString) -> Result<JsString, pi_js_compat::node_error::NativeNodeError> {
    let home = pi_js_compat::node_os::homedir()?;
    shorten_home_path(path, &home)
}

fn format_session_date(modified_ms: f64, now_ms: i64) -> JsString {
    let diff_ms = now_ms as f64 - modified_ms;
    let diff_mins = (diff_ms / 60_000.0).floor();
    let diff_hours = (diff_ms / 3_600_000.0).floor();
    let diff_days = (diff_ms / 86_400_000.0).floor();
    if diff_mins < 1.0 {
        return JsString::from("now");
    }
    if diff_mins < 60.0 {
        return js_format!("{}m", pi_js_compat::number::js_number_to_string(diff_mins));
    }
    if diff_hours < 24.0 {
        return js_format!("{}h", pi_js_compat::number::js_number_to_string(diff_hours));
    }
    if diff_days < 7.0 {
        return js_format!("{}d", pi_js_compat::number::js_number_to_string(diff_days));
    }
    if diff_days < 30.0 {
        return js_format!(
            "{}w",
            pi_js_compat::number::js_number_to_string((diff_days / 7.0).floor())
        );
    }
    if diff_days < 365.0 {
        return js_format!(
            "{}mo",
            pi_js_compat::number::js_number_to_string((diff_days / 30.0).floor())
        );
    }
    js_format!(
        "{}y",
        pi_js_compat::number::js_number_to_string((diff_days / 365.0).floor())
    )
}

fn canonicalize(path: Option<&JsString>) -> Option<JsString> {
    path.filter(|path| !path.is_empty()).map(canonicalize_path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectorMode {
    List,
    Rename,
}

#[derive(Default)]
struct SelectorEvents {
    select: Option<JsString>,
    cancel: bool,
    exit: bool,
    toggle_scope: bool,
    toggle_sort: bool,
    toggle_name_filter: bool,
    toggle_path: Option<bool>,
    delete_confirmation: Option<Option<JsString>>,
    error: Option<JsString>,
    delete_session: Option<JsString>,
    archive_session: Option<JsString>,
    rename_session: Option<JsString>,
}

#[derive(Clone, Copy)]
enum LoadContinuation {
    None,
    Render,
    ExitRename,
}
struct LoadContext {
    scope: SessionScope,
    reason: LoadReason,
    seq: Option<u64>,
    continuation: LoadContinuation,
}
enum SelectorCompletion {
    Load(LoadContext, Result<Vec<SessionInfo>, JsString>),
    Rename(Result<(), JsString>),
    Delete(JsString, SessionDeleteResult),
    Archive(Result<(), JsString>),
}
type SelectorTask = Pin<Box<dyn Future<Output = SelectorCompletion>>>;

/// Selector with independent driver-polled futures and inherited children.
pub struct SessionSelectorComponent {
    container: Container,
    session_list: Rc<RefCell<SessionList>>,
    header: Rc<RefCell<SessionSelectorHeader>>,
    on_select_callback: Rc<dyn Fn(JsString)>,
    on_cancel_callback: Rc<dyn Fn()>,
    on_exit_callback: Rc<dyn Fn()>,
    scope: Rc<Cell<SessionScope>>,
    sort_mode: SortMode,
    name_filter: NameFilter,
    current_sessions: Option<Vec<SessionInfo>>,
    all_sessions: Option<Vec<SessionInfo>>,
    archived_sessions: Option<Vec<SessionInfo>>,
    current_sessions_loader: SessionListLoader,
    all_sessions_loader: SessionListLoader,
    archived_sessions_loader: Option<SessionListLoader>,
    request_render: Rc<dyn Fn()>,
    rename_session: Option<RenameSessionFn>,
    control_db_path: Option<JsString>,
    current_loading: bool,
    all_loading: bool,
    archived_loading: bool,
    all_load_seq: Rc<Cell<u64>>,
    archived_load_seq: Rc<Cell<u64>>,
    mode: SelectorMode,
    rename_input: Rc<RefCell<Input>>,
    rename_submitted: Rc<RefCell<Option<JsString>>>,
    rename_target_path: Option<JsString>,
    focused: bool,
    events: Rc<RefCell<SelectorEvents>>,
    tasks: Vec<SelectorTask>,
}

/// Optional session management and display configuration.
pub struct SessionSelectorOptions<'a> {
    pub rename_session: Option<RenameSessionFn>,
    pub show_rename_hint: Option<bool>,
    pub keybindings: Option<KeybindingsManager>,
    pub control_db_path: Option<JsString>,
    pub archived_sessions_loader: Option<SessionListLoader>,
    pub current_session_file_path: Option<&'a JsString>,
}

impl SessionSelectorComponent {
    pub fn new(
        current_sessions_loader: SessionListLoader,
        all_sessions_loader: SessionListLoader,
        on_select: Rc<dyn Fn(JsString)>,
        on_cancel: Rc<dyn Fn()>,
        on_exit: Rc<dyn Fn()>,
        request_render: Rc<dyn Fn()>,
        options: SessionSelectorOptions<'_>,
    ) -> Self {
        let SessionSelectorOptions {
            rename_session,
            show_rename_hint,
            keybindings,
            control_db_path,
            archived_sessions_loader,
            current_session_file_path,
        } = options;
        let keybindings = keybindings.unwrap_or_else(|| KeybindingsManager::new(Default::default(), None));
        let session_list = SessionList::new(
            Vec::new(),
            false,
            SortMode::Recent,
            NameFilter::All,
            keybindings,
            current_session_file_path,
        );
        let mut header = SessionSelectorHeader::new(
            SessionScope::Current,
            SortMode::Recent,
            NameFilter::All,
            request_render.clone(),
        );
        header.set_show_rename_hint(show_rename_hint.unwrap_or(rename_session.is_some()));
        let events = Rc::new(RefCell::new(SelectorEvents::default()));
        let rename_submitted = Rc::new(RefCell::new(None));
        let mut rename_input = Input::new(InputOptions::default());
        rename_input.on_submit = Some(Rc::new({
            let rename_submitted = Rc::clone(&rename_submitted);
            move |value: &JsString| *rename_submitted.borrow_mut() = Some(value.clone())
        }));
        let mut selector = Self {
            container: Container::new(),
            session_list: Rc::new(RefCell::new(session_list)),
            header: Rc::new(RefCell::new(header)),
            on_select_callback: on_select,
            on_cancel_callback: on_cancel,
            on_exit_callback: on_exit,
            scope: Rc::new(Cell::new(SessionScope::Current)),
            sort_mode: SortMode::Recent,
            name_filter: NameFilter::All,
            current_sessions: None,
            all_sessions: None,
            archived_sessions: None,
            current_sessions_loader,
            all_sessions_loader,
            archived_sessions_loader,
            request_render,
            rename_session,
            control_db_path,
            current_loading: false,
            all_loading: false,
            archived_loading: false,
            all_load_seq: Rc::new(Cell::new(0)),
            archived_load_seq: Rc::new(Cell::new(0)),
            mode: SelectorMode::List,
            rename_input: Rc::new(RefCell::new(rename_input)),
            rename_submitted,
            rename_target_path: None,
            focused: false,
            events,
            tasks: Vec::new(),
        };
        selector.install_list_callbacks();
        selector.build_base_layout();
        selector.begin_load_scope(SessionScope::Current, LoadReason::Initial, LoadContinuation::None);
        selector
    }

    fn install_list_callbacks(&self) {
        let mut list = self.session_list.borrow_mut();
        let events = self.events.clone();
        list.callbacks.on_select = Some(Rc::new(move |path| events.borrow_mut().select = Some(path)));
        let events = self.events.clone();
        list.callbacks.on_cancel = Some(Rc::new(move || events.borrow_mut().cancel = true));
        let events = self.events.clone();
        list.callbacks.on_exit = Some(Rc::new(move || events.borrow_mut().exit = true));
        let events = self.events.clone();
        list.callbacks.on_toggle_scope = Some(Rc::new(move || events.borrow_mut().toggle_scope = true));
        let events = self.events.clone();
        list.callbacks.on_toggle_sort = Some(Rc::new(move || events.borrow_mut().toggle_sort = true));
        let events = self.events.clone();
        list.callbacks.on_toggle_name_filter = Some(Rc::new(move || events.borrow_mut().toggle_name_filter = true));
        let events = self.events.clone();
        list.callbacks.on_toggle_path = Some(Rc::new(move |show| events.borrow_mut().toggle_path = Some(show)));
        let events = self.events.clone();
        list.callbacks.on_delete_confirmation_change = Some(Rc::new(move |path| {
            events.borrow_mut().delete_confirmation = Some(path)
        }));
        let events = self.events.clone();
        list.callbacks.on_error = Some(Rc::new(move |message| events.borrow_mut().error = Some(message)));
        let events = self.events.clone();
        list.callbacks.on_delete_session = Some(Rc::new(move |path| events.borrow_mut().delete_session = Some(path)));
        let events = self.events.clone();
        list.callbacks.on_archive_session = Some(Rc::new(move |path| events.borrow_mut().archive_session = Some(path)));
        let events = self.events.clone();
        list.callbacks.on_rename_session = Some(Rc::new(move |path| events.borrow_mut().rename_session = Some(path)));
    }

    fn build_base_layout(&mut self) {
        self.container.clear();
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(selector_border());
        self.container.add_child(component(Spacer::new(1)));
        if self.mode == SelectorMode::List {
            self.container.add_child(self.header.clone());
            self.container.add_child(component(Spacer::new(1)));
            self.container.add_child(self.session_list.clone());
        } else {
            self.container.add_child(component(self.rename_panel()));
        }
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(selector_border());
    }

    fn rename_panel(&self) -> Container {
        let mut panel = Container::new();
        panel.add_child(component(Text::new(
            with_theme(|theme| theme.bold("Rename Session")),
            1,
            0,
        )));
        panel.add_child(component(Spacer::new(1)));
        panel.add_child(self.rename_input.clone());
        panel.add_child(component(Spacer::new(1)));
        let hint = js_format!(
            "{} to save · empty to unname · {} to cancel",
            key_text("tui.select.confirm"),
            key_text("tui.select.cancel")
        );
        panel.add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Muted, &hint)),
            1,
            0,
        )));
        panel
    }

    pub fn session_list(&self) -> Rc<RefCell<SessionList>> {
        self.session_list.clone()
    }
    pub fn header(&self) -> Ref<'_, SessionSelectorHeader> {
        self.header.borrow()
    }
    pub fn scope(&self) -> SessionScope {
        self.scope.get()
    }
    pub fn sort_mode(&self) -> SortMode {
        self.sort_mode
    }
    pub fn name_filter(&self) -> NameFilter {
        self.name_filter
    }
    pub fn show_error(&mut self, message: &JsString) {
        self.show_status(StatusKind::Error, message.clone(), 4000);
    }

    fn show_status(&self, kind: StatusKind, message: JsString, delay: u64) {
        self.header
            .borrow_mut()
            .set_status_message(Some(StatusMessage { kind, message }), Some(delay));
        (self.request_render)();
    }

    /// Await the constructor's already-started load; never issue a second initial load.
    pub async fn load_current_sessions(&mut self) {
        self.run_pending_action().await;
    }

    fn begin_load_scope(&mut self, scope: SessionScope, reason: LoadReason, continuation: LoadContinuation) {
        let loader = match scope {
            SessionScope::Current => self.current_sessions_loader.clone(),
            SessionScope::All => self.all_sessions_loader.clone(),
            SessionScope::Archived => {
                let Some(loader) = self.archived_sessions_loader.clone() else {
                    self.finish_load_continuation(continuation);
                    return;
                };
                loader
            }
        };
        self.set_loading(scope, true);
        let seq_cell = match scope {
            SessionScope::All => Some(self.all_load_seq.clone()),
            SessionScope::Archived => Some(self.archived_load_seq.clone()),
            SessionScope::Current => None,
        };
        let seq = seq_cell.as_ref().map(|seq| {
            let next = seq.get() + 1;
            seq.set(next);
            next
        });
        self.header.borrow_mut().set_scope(scope);
        self.header.borrow_mut().set_loading(true);
        (self.request_render)();
        let active_scope = self.scope.clone();
        let header = self.header.clone();
        let request_render = self.request_render.clone();
        let progress = Rc::new(move |loaded, total| {
            if scope != active_scope.get() || seq_cell.as_ref().is_some_and(|cell| Some(cell.get()) != seq) {
                return;
            }
            header.borrow_mut().set_progress(loaded, total);
            request_render();
        });
        let future = loader(Some(progress));
        let context = LoadContext {
            scope,
            reason,
            seq,
            continuation,
        };
        self.queue_task(Box::pin(async move { SelectorCompletion::Load(context, future.await) }));
    }

    fn set_loading(&mut self, scope: SessionScope, loading: bool) {
        match scope {
            SessionScope::Current => self.current_loading = loading,
            SessionScope::All => self.all_loading = loading,
            SessionScope::Archived => self.archived_loading = loading,
        }
    }

    fn apply_load_result(&mut self, context: &LoadContext, result: Result<Vec<SessionInfo>, JsString>) {
        self.set_loading(context.scope, false);
        if let Ok(sessions) = &result {
            match context.scope {
                SessionScope::Current => self.current_sessions = Some(sessions.clone()),
                SessionScope::All => self.all_sessions = Some(sessions.clone()),
                SessionScope::Archived => self.archived_sessions = Some(sessions.clone()),
            }
        }
        let current_seq = match context.scope {
            SessionScope::Current => None,
            SessionScope::All => Some(self.all_load_seq.get()),
            SessionScope::Archived => Some(self.archived_load_seq.get()),
        };
        if context.scope != self.scope.get() || context.seq != current_seq {
            return;
        }
        self.header.borrow_mut().set_loading(false);
        match result {
            Ok(sessions) => self
                .session_list
                .borrow_mut()
                .set_sessions(sessions, context.scope != SessionScope::Current),
            Err(message) => {
                self.header.borrow_mut().set_status_message(
                    Some(StatusMessage {
                        kind: StatusKind::Error,
                        message: js_format!("Failed to load sessions: {}", message),
                    }),
                    Some(4000),
                );
                if context.reason == LoadReason::Initial {
                    self.session_list
                        .borrow_mut()
                        .set_sessions(Vec::new(), context.scope != SessionScope::Current);
                }
            }
        }
        (self.request_render)();
    }

    fn finish_load_continuation(&mut self, continuation: LoadContinuation) {
        match continuation {
            LoadContinuation::None => {}
            LoadContinuation::Render => (self.request_render)(),
            LoadContinuation::ExitRename => self.exit_rename_mode(),
        }
    }

    fn toggle_sort_mode(&mut self) {
        self.sort_mode = match self.sort_mode {
            SortMode::Recent => SortMode::Relevance,
            SortMode::Relevance => SortMode::Threaded,
            SortMode::Threaded => SortMode::Recent,
        };
        self.header.borrow_mut().set_sort_mode(self.sort_mode);
        self.session_list.borrow_mut().set_sort_mode(self.sort_mode);
        (self.request_render)();
    }
    fn toggle_name_filter(&mut self) {
        self.name_filter = match self.name_filter {
            NameFilter::All => NameFilter::Named,
            NameFilter::Named => NameFilter::All,
        };
        self.header.borrow_mut().set_name_filter(self.name_filter);
        self.session_list.borrow_mut().set_name_filter(self.name_filter);
        (self.request_render)();
    }
    fn toggle_scope(&mut self) {
        let next = match self.scope.get() {
            SessionScope::Current => SessionScope::All,
            SessionScope::All => SessionScope::Archived,
            SessionScope::Archived => SessionScope::Current,
        };
        self.scope.set(next);
        self.header.borrow_mut().set_scope(next);
        let (cached, loading) = match next {
            SessionScope::Current => (&self.current_sessions, self.current_loading),
            SessionScope::All => (&self.all_sessions, self.all_loading),
            SessionScope::Archived => (&self.archived_sessions, self.archived_loading),
        };
        let has_cached_sessions = cached.is_some();
        self.session_list.borrow_mut().set_sessions(
            cached.as_ref().cloned().unwrap_or_default(),
            next != SessionScope::Current,
        );
        if has_cached_sessions {
            self.header.borrow_mut().set_loading(false);
            (self.request_render)();
            return;
        }
        self.header.borrow_mut().set_loading(loading);
        if !loading {
            self.begin_load_scope(next, LoadReason::Toggle, LoadContinuation::None);
        }
    }

    fn enter_rename_mode(&mut self, path: &JsString, current_name: Option<&JsString>) {
        self.mode = SelectorMode::Rename;
        self.rename_target_path = Some(path.clone());
        self.rename_input
            .borrow_mut()
            .set_value(current_name.cloned().unwrap_or_default());
        self.rename_input.borrow_mut().set_focused(true);
        self.build_base_layout();
        (self.request_render)();
    }
    fn exit_rename_mode(&mut self) {
        self.mode = SelectorMode::List;
        self.rename_target_path = None;
        self.build_base_layout();
        (self.request_render)();
    }
    fn begin_rename(&mut self, value: &JsString) {
        let Some((path, rename)) = self.rename_target_path.clone().zip(self.rename_session.clone()) else {
            self.exit_rename_mode();
            return;
        };
        let next = value.trim();
        let future = rename(path, (!next.is_empty()).then_some(next));
        self.queue_task(Box::pin(async move { SelectorCompletion::Rename(future.await) }));
    }

    fn begin_delete(&mut self, path: JsString) {
        if let Some(error) = live_session_error(self.control_db_path.as_ref(), &path) {
            let result = SessionDeleteResult::Failure { ok: false, error };
            self.queue_task(Box::pin(std::future::ready(SelectorCompletion::Delete(path, result))));
            return;
        }
        let db = self.control_db_path.clone();
        self.queue_task(Box::pin(async move {
            let result = delete_session_tree(&path, db.as_ref()).await;
            SelectorCompletion::Delete(path, result)
        }));
    }
    pub async fn delete_session(&mut self, path: &JsString) {
        self.begin_delete(path.clone());
        self.run_pending_action().await;
    }
    fn apply_delete_result(&mut self, path: &JsString, result: SessionDeleteResult) {
        let method = match result {
            SessionDeleteResult::Failure { error, .. } => {
                self.show_status(StatusKind::Error, js_format!("Failed to delete: {}", error), 3000);
                return;
            }
            SessionDeleteResult::Success { method, .. } => method,
        };
        if let Some(sessions) = &mut self.current_sessions {
            sessions.retain(|session| &session.path != path);
        }
        if let Some(sessions) = &mut self.all_sessions {
            sessions.retain(|session| &session.path != path);
        }
        let sessions = self.cached_sessions().to_vec();
        self.session_list
            .borrow_mut()
            .set_sessions(sessions, self.scope.get() != SessionScope::Current);
        let message = if method == "trash" {
            "Session moved to trash"
        } else {
            "Session deleted"
        };
        self.header.borrow_mut().set_status_message(
            Some(StatusMessage {
                kind: StatusKind::Info,
                message: message.into(),
            }),
            Some(2000),
        );
        self.clear_scope_caches();
        self.begin_load_scope(self.scope.get(), LoadReason::Refresh, LoadContinuation::Render);
    }

    fn clear_scope_caches(&mut self) {
        self.current_sessions = None;
        self.all_sessions = None;
        self.archived_sessions = None;
    }

    fn begin_archive(&mut self, path: &JsString) {
        let Some(db) = self.control_db_path.clone().filter(|db| !db.is_empty()) else {
            self.show_status(
                StatusKind::Error,
                "Session archive requires a control database.".into(),
                3000,
            );
            return;
        };
        let selected = self
            .current_sessions
            .iter()
            .chain(self.all_sessions.iter())
            .chain(self.archived_sessions.iter())
            .flatten()
            .find(|session| &session.path == path);
        if selected.is_some_and(|session| session.is_archived.unwrap_or(false)) {
            self.show_status(StatusKind::Info, "Session is already archived.".into(), 2000);
            return;
        }
        let result = match live_session_error(Some(&db), path) {
            Some(error) => Err(error),
            None => archive_persisted_session(&db, path)
                .map(|_| ())
                .map_err(|error| error.message().clone()),
        };
        self.queue_task(Box::pin(std::future::ready(SelectorCompletion::Archive(result))));
    }
    pub async fn archive_selected_session(&mut self, path: &JsString) {
        self.begin_archive(path);
        self.run_pending_action().await;
    }

    fn cached_sessions(&self) -> &[SessionInfo] {
        match self.scope.get() {
            SessionScope::Current => self.current_sessions.as_deref(),
            SessionScope::All => self.all_sessions.as_deref(),
            SessionScope::Archived => self.archived_sessions.as_deref(),
        }
        .unwrap_or(&[])
    }

    fn queue_task(&mut self, mut future: SelectorTask) {
        // Start the synchronous prefix immediately, but await continuations on the
        // next driver turn, like JS promise microtasks after the current stack.
        if let Poll::Ready(completion) = future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            future = Box::pin(std::future::ready(completion));
        }
        self.tasks.push(future);
    }
    fn complete_task(&mut self, completion: SelectorCompletion) -> Result<(), JsString> {
        match completion {
            SelectorCompletion::Load(context, result) => {
                self.apply_load_result(&context, result);
                self.finish_load_continuation(context.continuation);
            }
            SelectorCompletion::Rename(Ok(())) => {
                self.clear_scope_caches();
                self.begin_load_scope(self.scope.get(), LoadReason::Refresh, LoadContinuation::ExitRename)
            }
            SelectorCompletion::Rename(Err(error)) => {
                self.exit_rename_mode();
                return Err(error);
            }
            SelectorCompletion::Delete(path, result) => self.apply_delete_result(&path, result),
            SelectorCompletion::Archive(Ok(())) => {
                self.header.borrow_mut().set_status_message(
                    Some(StatusMessage {
                        kind: StatusKind::Info,
                        message: "Session archived".into(),
                    }),
                    Some(2000),
                );
                self.clear_scope_caches();
                self.begin_load_scope(self.scope.get(), LoadReason::Refresh, LoadContinuation::Render);
            }
            SelectorCompletion::Archive(Err(error)) => {
                self.show_status(StatusKind::Error, js_format!("Archive failed: {}", error), 3000);
            }
        }
        Ok(())
    }
    fn poll_task_batch(&mut self, cx: &mut Context<'_>) -> (bool, Option<JsString>) {
        let mut completed = false;
        let mut error = None;
        for mut task in std::mem::take(&mut self.tasks) {
            match task.as_mut().poll(cx) {
                Poll::Pending => self.tasks.push(task),
                Poll::Ready(completion) => {
                    completed = true;
                    if let Err(cause) = self.complete_task(completion) {
                        error = Some(cause);
                    }
                }
            }
        }
        (completed, error)
    }

    fn poll_tasks(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), JsString>> {
        loop {
            let (completed, error) = self.poll_task_batch(cx);
            if let Some(error) = error {
                return Poll::Ready(Err(error));
            }
            if self.tasks.is_empty() {
                return Poll::Ready(Ok(()));
            }
            if !completed {
                return Poll::Pending;
            }
        }
    }
    pub async fn run_pending_action(&mut self) {
        if let Err(error) = std::future::poll_fn(|cx| self.poll_tasks(cx)).await {
            throw_uncaught(ERROR, error);
        }
    }
    pub fn has_pending_action(&self) -> bool {
        !self.tasks.is_empty()
    }
    pub fn poll(&mut self, now: Instant) -> bool {
        self.drain_events();
        if let Poll::Ready(Err(error)) = self.poll_tasks(&mut Context::from_waker(Waker::noop())) {
            throw_uncaught(ERROR, error);
        }
        self.header.borrow_mut().poll(now)
    }

    fn drain_events(&mut self) {
        let events = std::mem::take(&mut *self.events.borrow_mut());
        if let Some(path) = events.select {
            self.header.borrow_mut().set_status_message(None, None);
            (self.on_select_callback)(path);
        }
        if events.cancel {
            self.header.borrow_mut().set_status_message(None, None);
            (self.on_cancel_callback)();
        }
        if events.exit {
            self.header.borrow_mut().set_status_message(None, None);
            (self.on_exit_callback)();
        }
        if events.toggle_scope {
            self.toggle_scope();
        }
        if events.toggle_sort {
            self.toggle_sort_mode();
        }
        if events.toggle_name_filter {
            self.toggle_name_filter();
        }
        if let Some(show) = events.toggle_path {
            self.header.borrow_mut().set_show_path(show);
            (self.request_render)();
        }
        if let Some(path) = events.delete_confirmation {
            self.header.borrow_mut().set_confirming_delete_path(path);
            (self.request_render)();
        }
        if let Some(message) = events.error {
            self.show_status(StatusKind::Error, message, 3000);
        }
        if let Some(path) = events.rename_session {
            self.handle_rename_request(&path);
        }
        if let Some(path) = events.delete_session {
            self.begin_delete(path);
        }
        if let Some(path) = events.archive_session {
            self.begin_archive(&path);
        }
    }
    fn handle_rename_request(&mut self, path: &JsString) {
        let loading = match self.scope.get() {
            SessionScope::Current => self.current_loading,
            SessionScope::All => self.all_loading,
            SessionScope::Archived => self.archived_loading,
        };
        if self.rename_session.is_none() || loading {
            return;
        }
        let name = self
            .cached_sessions()
            .iter()
            .find(|session| &session.path == path)
            .and_then(|session| session.name.clone());
        self.enter_rename_mode(path, name.as_ref());
    }
}

impl Deref for SessionSelectorComponent {
    type Target = Container;
    fn deref(&self) -> &Container {
        &self.container
    }
}
impl DerefMut for SessionSelectorComponent {
    fn deref_mut(&mut self) -> &mut Container {
        &mut self.container
    }
}
impl Component for SessionSelectorComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }
    fn handle_input(&mut self, data: &JsString) {
        if self.mode == SelectorMode::Rename {
            let keybindings = get_keybindings();
            if keybindings.matches(data, "tui.select.cancel") {
                self.exit_rename_mode();
                return;
            }
            self.rename_input.borrow_mut().handle_input(data);
            let submitted = self.rename_submitted.borrow_mut().take();
            if let Some(value) = submitted {
                self.begin_rename(&value);
            }
            return;
        }
        self.session_list.borrow_mut().handle_input(data);
        self.drain_events();
    }
    fn invalidate(&mut self) {
        self.container.invalidate();
    }
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
impl Focusable for SessionSelectorComponent {
    fn focused(&self) -> bool {
        self.focused
    }
    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.session_list.borrow_mut().set_focused(focused);
        self.rename_input.borrow_mut().set_focused(focused);
    }
}
