//! Launch preparation for `BridgeProvider`: account selection, account rechecks, the MCP manifest and Claude Code launch options.

use super::*;

impl BridgeProvider {
    pub(super) async fn prepare_launch(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
        cwd: PathBuf,
    ) -> Result<LaunchOptions, CallbackError> {
        let mut launch = self
            .prepare_account_launch(model, context, options, cwd.clone())
            .await?;
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = sessions.as_mut().map_err(|e| e.clone())?;
        let key = options.stream.session_id.clone().unwrap_or_else(|| "(none)".into());
        store.verification_logs = Some(self.logs.as_ref().map_err(std::clone::Clone::clone)?.clone());
        store.verification_ui = self
            .ui
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        launch.preserve_shared_session = store.preserve_unowned(&key, context);
        launch.resume = store.sync(&key, context, &cwd, &launch.model)?;
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug_prompt_blocks(context)?;
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug_fresh_query(
                &launch,
                context,
                self.captures
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .debug_context_file_count(context.system_prompt.as_ref())?,
            )?;
        Ok(launch)
    }

    async fn prepare_account_launch(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
        cwd: PathBuf,
    ) -> Result<LaunchOptions, CallbackError> {
        match self.launch_options(model, context, options, cwd.clone(), "provider") {
            Err(error) if error.message == super::super::account_state::ACCOUNTS_EXHAUSTED => {
                let signal = options.stream.request.signal.clone().unwrap_or_default();
                self.recheck_accounts(&model.id, &signal).await?;
                self.launch_options(model, context, options, cwd, "provider")
            }
            other => other,
        }
    }

    pub(in super::super) async fn recheck_accounts(
        &self,
        model: &str,
        signal: &pi_js_compat::abort::AbortSignal,
    ) -> Result<(), CallbackError> {
        let home = {
            let accounts = self.accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            accounts
                .as_ref()
                .map_err(std::clone::Clone::clone)?
                .as_ref()
                .ok_or_else(|| CallbackError::new(super::super::account_state::ACCOUNTS_EXHAUSTED))?
                .home()
                .to_path_buf()
        };
        super::super::usage::UsageService {
            bridge: self.clone(),
            home,
            config_dir: None,
            runtime: self.usage_runtime.clone(),
        }
        .recheck(model, signal)
        .await
        .map(|_| ())
        .map_err(CallbackError::new)
    }

    fn mcp_manifest(context: &Context) -> Result<Option<JsValue>, CallbackError> {
        let tools: Vec<_> = context
            .tools
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|tool| tool.name != "web_search")
            .cloned()
            .collect();
        if tools.is_empty() {
            return Ok(None);
        }
        validate_tools(&tools)?;
        let request = |method: &str| JsValue::object([("method", JsValue::String(method.into()))]);
        Ok(Some(JsValue::object([
            ("initializeResult", mcp_result(&request("initialize"), &tools)?),
            ("toolsListResult", mcp_result(&request("tools/list"), &tools)?),
        ])))
    }

    pub fn launch_options(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
        cwd: PathBuf,
        tag: &str,
    ) -> Result<LaunchOptions, CallbackError> {
        let logs = self.logs.as_ref().map_err(std::clone::Clone::clone)?;
        let account = self.prepare_selected_account(logs)?;
        let profile = match &account {
            Some((name, _)) => self.account_auth_profile(name)?,
            None => None,
        };
        Ok(LaunchOptions {
            append: self.project_prompt_append(context)?,
            mcp_manifest: Self::mcp_manifest(context)?,
            cli_debug: Some(logs.cli(tag, profile)?),
            executable: self.executable.clone()?,
            cwd,
            model: super::super::models::cli_model_id(&model.id, &self.settings),
            provider: self.settings.clone(),
            effort: super::super::models::effort(model, options.reasoning).map(str::to_owned),
            summary_system_prompt: None,
            summary: false,
            resume: None,
            preserve_shared_session: false,
            claude_dir: account.as_ref().map(|(_, dir)| dir.clone()),
            account_profile: account.map(|(name, _)| name),
            isolated: false,
        })
    }

    /// The selected account's (name, Claude directory), or `None` without account management.
    fn prepare_selected_account(
        &self,
        logs: &super::super::logging::Logs,
    ) -> Result<Option<(String, PathBuf)>, CallbackError> {
        let mut accounts = self.accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match accounts.as_mut().map_err(|e| e.clone())? {
            Some(manager) => Ok(Some(
                manager.prepare_selected(super::super::account_state::now_seconds()?, |line| logs.debug(line))?,
            )),
            None => Ok(None),
        }
    }

    fn account_auth_profile(&self, name: &str) -> Result<Option<super::super::auth_trace::AuthProfile>, CallbackError> {
        let accounts = self.accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(accounts
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .as_ref()
            .map(|manager| super::super::auth_trace::AuthProfile {
                home: manager.home().into(),
                name: name.to_owned(),
            }))
    }

    fn project_prompt_append(&self, context: &Context) -> Result<Option<JsString>, CallbackError> {
        let has_read_tool = context
            .tools
            .as_ref()
            .is_some_and(|tools| tools.iter().any(|tool| tool.name == "read"));
        self.captures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .project(context.system_prompt.as_ref(), has_read_tool)
    }
}
