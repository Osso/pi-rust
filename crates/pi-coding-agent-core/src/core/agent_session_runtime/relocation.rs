//! Working-directory and tool-result relocation of the active session.

use super::*;
use crate::core::agent_session::prompt_basis_details;
use crate::core::system_prompt::{ContextFile, format_project_instructions};
use pi_agent_core::harness::messages::CustomMessageContent;

impl AgentSessionRuntime {
    fn resolve_existing_directory(&self, input_path: &JsString) -> Result<JsString, CallbackError> {
        let resolved =
            resolve_path(input_path, self.cwd(), &PathInputOptions::default()).map_err(CallbackError::from)?;
        let encoded = encode_node_utf8(&resolved);
        let path = std::path::Path::new(&encoded);
        if !path.exists() {
            return Err((JsString::from("Directory does not exist: ") + &resolved).into());
        }
        if !path.is_dir() {
            return Err((JsString::from("Not a directory: ") + &resolved).into());
        }
        Ok(resolved)
    }

    fn prepare_relocation(
        &self,
        target_cwd: &JsString,
        project_trust_context: Option<ProjectTrustContext>,
    ) -> Result<PreparedCwdRelocation, CallbackError> {
        Ok(PreparedCwdRelocation {
            project_trust_context,
            target_cwd: self.resolve_existing_directory(target_cwd)?,
        })
    }

    async fn activate_relocation(&self, prepared: PreparedCwdRelocation) -> Result<(), CallbackError> {
        let outgoing_agent = self.session().agent().clone();
        let steering = outgoing_agent.clear_steering_queue();
        let follow_ups = outgoing_agent.clear_follow_up_queue();
        let previous_cwd = self.cwd().to_owned();
        let previous_session_file = self.session().session_file();
        let prompt_basis = self.session().system_prompt_options();
        let run_prompt = self.session().system_prompt_override();
        let (session_manager, cwd, session_file) = self.relocate_session_transcript(&prepared.target_cwd)?;
        self.repair_process_working_directory(&cwd).await?;
        self.teardown_current(SessionShutdownReason::Resume, session_file)
            .await?;
        let result = self
            .create_runtime(
                &cwd,
                session_manager,
                SessionStartReason::Resume,
                previous_session_file,
                prepared.project_trust_context,
            )
            .await?;
        self.apply(result);
        let session = self.session();
        // The provider prompt cache needs a byte-identical system prompt; the new cwd and its
        // project context reach the model as the cwd_changed message instead.
        // The kept inputs are recorded in the note, so a restart rebuilds the same prompt.
        let (added_context, recorded_basis) = match prompt_basis {
            Some(basis) => {
                let recorded = prompt_basis_details(&basis)?;
                (session.keep_system_prompt_basis(basis, run_prompt)?, Some(recorded))
            }
            None => (Vec::new(), None),
        };
        let (content, details) =
            cwd_changed_message(&previous_cwd, &prepared.target_cwd, &added_context, recorded_basis);
        session
            .send_custom_message(&"cwd_changed".into(), content, true, Some(details), Some(false), None)
            .await?;
        let replacement_agent = session.agent().clone();
        for message in steering {
            replacement_agent.steer(message);
        }
        for message in follow_ups {
            replacement_agent.follow_up(message);
        }
        self.finish_session_replacement(None).await?;
        Ok(())
    }

    fn relocate_session_transcript(
        &self,
        target_cwd: &JsString,
    ) -> Result<(SessionManager, JsString, Option<JsString>), CallbackError> {
        let session = self.session();
        let mut session_manager = session.session_manager();
        session_manager
            .relocate(target_cwd, Some(&self.services().agent_dir))
            .map_err(CallbackError::from)?;
        let session_manager = session_manager.clone();
        let cwd = session_manager.get_cwd().to_owned();
        let session_file = session_manager.get_session_file().cloned();
        Ok((session_manager, cwd, session_file))
    }

    /// Holds the lifecycle permit across the tool-result prepare/activate boundary.
    pub(super) async fn prepare_tool_result_relocation_unlocked(
        &self,
        target_cwd: &JsString,
    ) -> Result<(), CallbackError> {
        if lock(&self.inner.prepared_tool_result_relocation).is_some() {
            return Err("A tool-result working-directory relocation is already prepared".into());
        }
        let permit = self.inner.lifecycle.clone().lock_owned().await;
        if lock(&self.inner.prepared_tool_result_relocation).is_some() {
            return Err("A tool-result working-directory relocation is already prepared".into());
        }
        let relocation = self.prepare_relocation(target_cwd, None)?;
        *lock(&self.inner.prepared_tool_result_relocation) = Some(PreparedToolResultRelocation { relocation, permit });
        Ok(())
    }

    pub(super) async fn activate_tool_result_relocation_unlocked(&self) -> Result<(), CallbackError> {
        let prepared = lock(&self.inner.prepared_tool_result_relocation).take();
        let Some(prepared) = prepared else {
            return Ok(());
        };
        let result = self.activate_relocation(prepared.relocation).await;
        drop(prepared.permit);
        result?;
        self.session()
            .continue_relocated_run()
            .await
            .map_err(CallbackError::from)
    }

    /// Relocates the session to a new working directory.
    pub(super) async fn relocate_unlocked(
        &self,
        target_cwd: &JsString,
        project_trust_context: Option<ProjectTrustContext>,
    ) -> Result<(), CallbackError> {
        let prepared = self.prepare_relocation(target_cwd, project_trust_context)?;
        self.activate_relocation(prepared).await
    }
}

/// The cwd_changed note, with the project context files the new cwd adds to the kept system prompt
/// and, in its details, the recorded prompt inputs.
fn cwd_changed_message(
    previous_cwd: &JsString,
    cwd: &JsString,
    added_context: &[ContextFile],
    recorded_basis: Option<(JsString, JsValue)>,
) -> (CustomMessageContent, JsValue) {
    let mut text = JsString::from("Working directory changed from ") + previous_cwd + " to " + cwd + ".";
    if !added_context.is_empty() {
        text = text
            + "\n\nProject-specific instructions and guidelines for the new working directory:\n\n"
            + format_project_instructions(added_context);
    }
    let mut details = JsObject::new();
    details.insert("previousCwd".into(), JsValue::String(previous_cwd.clone()));
    details.insert("cwd".into(), JsValue::String(cwd.clone()));
    details.extend(recorded_basis);
    (CustomMessageContent::Text(text), JsValue::Object(details))
}
