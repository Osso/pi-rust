//! Remote session-name lookup for question rows from other hosts: lookup selection, background fetch, polling and cancellation.

use super::*;

impl QuestionsApp {
    pub(super) fn load_remote_names(&mut self, entries: &[QuestionEntry], refresh: bool) {
        if self.closed || self.remote_names_loading {
            return;
        }
        let local_host = pi_coding_agent_base::server_wire::local_hostname();
        let requested = self.remote_sessions_to_lookup(entries, refresh, &local_host);
        if requested.is_empty() {
            return;
        }
        self.mark_remote_name_lookup_attempts(&requested, &local_host);
        self.spawn_remote_name_lookup(requested, refresh);
    }

    fn remote_sessions_to_lookup(
        &self,
        entries: &[QuestionEntry],
        refresh: bool,
        local_host: &JsString,
    ) -> Vec<QuestionEntry> {
        if refresh {
            return entries.to_vec();
        }
        entries
            .iter()
            .filter(|entry| {
                let session = entry.session();
                let Some(host) = session.host.as_ref().filter(|host| !host.is_empty()) else {
                    return false;
                };
                host != local_host
                    && !self
                        .remote_names_attempted
                        .contains(&session_name_key(Some(host), &session.session_id))
            })
            .cloned()
            .collect()
    }

    fn mark_remote_name_lookup_attempts(&mut self, entries: &[QuestionEntry], local_host: &JsString) {
        for entry in entries {
            let session = entry.session();
            if let Some(host) = session.host.as_ref().filter(|host| !host.is_empty())
                && host != local_host
            {
                self.remote_names_attempted
                    .insert(session_name_key(Some(host), &session.session_id));
            }
        }
    }

    fn spawn_remote_name_lookup(&mut self, requested: Vec<QuestionEntry>, refresh: bool) {
        self.remote_names_loading = true;
        let controller = AbortController::new();
        let signal = controller.signal();
        self.remote_names_controller = Some(controller);
        let center = self.center.clone();
        let sender = self.event_sender.clone();
        tokio::spawn(async move {
            let result = lookup_question_session_names(&center, &requested, Some(signal))
                .await
                .map_err(|error| error.message().clone());
            let _ = sender.send(QuestionsEvent::RemoteNames { refresh, result });
        });
    }

    pub(super) fn poll_remote_names(&mut self, refresh: bool, result: Result<IndexMap<JsString, JsString>, JsString>) {
        self.remote_names_loading = false;
        self.remote_names_controller = None;
        if self.closed {
            return;
        }
        if let Ok(names) = result {
            if refresh {
                self.remote_names = names;
            } else {
                for (key, value) in names {
                    self.remote_names.insert(key, value);
                }
            }
            if matches!(self.view, ViewState::List) {
                self.reload_visible_list(false);
            }
        }
    }

    pub(super) fn session_names(&self) -> Result<IndexMap<JsString, JsString>, JsString> {
        let mut names = list_session_names(&self.center).map_err(|error| error.message().clone())?;
        merge_session_names(&mut names, &self.remote_names);
        Ok(names)
    }

    pub(super) fn abort_remote_name_lookup(&mut self) {
        if let Some(controller) = self.remote_names_controller.take() {
            controller.abort(None);
        }
    }
}
