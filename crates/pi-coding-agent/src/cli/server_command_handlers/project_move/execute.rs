use super::*;
use crate::core::session_archive_storage::archive_persisted_session;

pub(super) async fn confirm(context: &CommandContext<'_>, plan: Plan) {
    let preview = plan.preview(&context.state.server_instance_id);
    if preview.get("planId") != context.frame.get("planId") {
        context.fail("stale_plan", "The move changed. Preview it again.");
        return;
    }
    match plan.execute(context.state).await {
        Ok(rows) => context.respond(JsValue::object([("sessions", JsValue::Array(rows))])),
        Err(error) => context.fail("move_failed", error),
    }
    context.publish_updates();
}

impl Plan {
    async fn execute(&self, state: &ServerState) -> Result<Vec<JsValue>, JsString> {
        let db = control_db_path().map_err(|e| e.message().clone())?;
        let root = self.destination.parent().expect("project root");
        let (stage, history) = history::stage(&self.source, root, &self.sessions, &db)?;
        if let Some(args) = &self.create {
            helper(args.clone()).await?;
        }
        if let Err(reason) = self.stop_and_move(state).await {
            let mut problems = vec![reason];
            for session in self
                .sessions
                .iter()
                .filter(|s| s.running && find_worker(state, &s.id).is_none())
            {
                if let Err(e) = reopen_owned_session(state, &session.id, field(&session.summary, "cwd")?, None).await {
                    problems.push(e);
                }
            }
            return Err(JsString::join(&problems, "; "));
        }
        if let Err(error) = self.adopt(stage.path(), &history).await {
            let path = stage.keep();
            return Err(format!(
                "Checkout moved. History transfer failed: {}. Check {} and {} before recovery.",
                encode_node_utf8(&error),
                path.display(),
                history.display()
            )
            .into());
        }
        self.restore(state, &history, &db).await
    }

    async fn stop_and_move(&self, state: &ServerState) -> Result<(), JsString> {
        for session in self.sessions.iter().filter(|s| s.running) {
            let worker = find_worker(state, &session.id).ok_or_else(|| JsString::from("Worker disappeared"))?;
            {
                let current = worker.lock().expect("worker state lock");
                if current.turn.busy || &current.runtime_instance_id != field(&session.summary, "runtimeInstanceId")? {
                    return Err("Worker changed during move".into());
                }
            }
            end_worker(&worker, state).await?;
        }
        self.adopt(&self.source, &self.destination).await
    }

    async fn adopt(&self, source: &Path, destination: &Path) -> Result<(), JsString> {
        let name = destination.file_name().expect("move subfolder");
        helper(vec![
            "adopt".into(),
            self.project.clone(),
            source.to_string_lossy().into_owned(),
            name.to_string_lossy().into_owned(),
        ])
        .await
    }

    async fn restore(&self, state: &ServerState, history: &Path, db: &JsString) -> Result<Vec<JsValue>, JsString> {
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        for session in &self.sessions {
            if let Err(e) = archive_persisted_session(db, &session.path) {
                errors.push(e.message().clone());
            }
            if session.running {
                match session.reopen(state, history).await {
                    Ok(row) => rows.push(row),
                    Err(e) => errors.push(e),
                }
            }
        }
        if errors.is_empty() {
            Ok(rows)
        } else {
            Err(js_format!(
                "Checkout and history moved, but session recovery was incomplete: {}",
                JsString::join(&errors, "; ")
            ))
        }
    }
}

impl Session {
    async fn reopen(&self, state: &ServerState, history: &Path) -> Result<JsValue, JsString> {
        let path = history.join(format!("{}.jsonl", encode_node_utf8(&self.id)));
        let cwd = self.new_cwd.to_string_lossy().as_ref().into();
        let file = path.to_string_lossy().as_ref().into();
        super::super::crash_restart::reopen_project_file(state, &self.id, &cwd, &file, None).await?;
        find_session_summary(state, &self.id)?
            .map(JsValue::Object)
            .ok_or_else(|| JsString::from("Missing restored session"))
    }
}

async fn helper(args: Vec<String>) -> Result<(), JsString> {
    project_quotas::run_helper(args)
        .await
        .map(|_| ())
        .map_err(|(_, message)| message.into())
}
