use super::*;
use crate::core::session_archive_storage::archive_persisted_session;
use crate::core::session_delete::delete_session_tree;

impl SessionSelectorComponent {
    pub(super) fn enter_rename_mode(&mut self, path: &JsString, current_name: Option<&JsString>) {
        self.mode = SelectorMode::Rename;
        self.rename_target_path = Some(path.clone());
        self.rename_input
            .borrow_mut()
            .set_value(current_name.cloned().unwrap_or_default());
        self.rename_input.borrow_mut().set_focused(true);
        self.build_base_layout();
        (self.request_render)();
    }
    pub(super) fn exit_rename_mode(&mut self) {
        self.mode = SelectorMode::List;
        self.rename_target_path = None;
        self.build_base_layout();
        (self.request_render)();
    }
    pub(super) fn begin_rename(&mut self, value: &JsString) {
        let Some((path, rename)) = self.rename_target_path.clone().zip(self.rename_session.clone()) else {
            self.exit_rename_mode();
            return;
        };
        let next = value.trim();
        let future = rename(path, (!next.is_empty()).then_some(next));
        self.queue_task(Box::pin(async move { SelectorCompletion::Rename(future.await) }));
    }

    pub(super) fn begin_delete(&mut self, path: JsString) {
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

    pub(super) fn begin_archive(&mut self, path: &JsString) {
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

    pub(super) fn cached_sessions(&self) -> &[SessionInfo] {
        match self.scope.get() {
            SessionScope::Current => self.current_sessions.as_deref(),
            SessionScope::All => self.all_sessions.as_deref(),
            SessionScope::Archived => self.archived_sessions.as_deref(),
        }
        .unwrap_or(&[])
    }

    pub(super) fn queue_task(&mut self, mut future: SelectorTask) {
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

    pub(super) fn poll_tasks(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), JsString>> {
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
}
