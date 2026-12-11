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
        match self
            .launch_options(model, context, options, cwd.clone(), "provider")
            .await
        {
            Err(error) if error.message == super::super::account_state::ACCOUNTS_EXHAUSTED => {
                let signal = options.stream.request.signal.clone().unwrap_or_default();
                self.recheck_accounts(&model.id, &signal).await?;
                self.launch_options(model, context, options, cwd, "provider").await
            }
            other => other,
        }
    }

    pub(in super::super) async fn recheck_accounts(
        &self,
        model: &str,
        signal: &pi_js_compat::abort::AbortSignal,
    ) -> Result<(), CallbackError> {
        super::super::usage::UsageService {
            bridge: self.clone(),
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

    pub async fn launch_options(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
        cwd: PathBuf,
        tag: &str,
    ) -> Result<LaunchOptions, CallbackError> {
        let logs = self.logs.as_ref().map_err(std::clone::Clone::clone)?;
        let (account_profile, oauth_token) = self.prepare_selected_account(logs).await?;
        Ok(LaunchOptions {
            append: self.project_prompt_append(context)?,
            mcp_manifest: Self::mcp_manifest(context)?,
            cli_debug: Some(logs.cli(tag)?),
            executable: self.executable.clone()?,
            cwd,
            model: super::super::models::cli_model_id(&model.id, &self.settings),
            provider: self.settings.clone(),
            effort: super::super::models::effort(model, options.reasoning).map(str::to_owned),
            summary_system_prompt: None,
            summary: false,
            resume: None,
            preserve_shared_session: false,
            oauth_token,
            account_profile,
            isolated: false,
        })
    }

    /// Resolve a login without holding the account manager mutex during renewal.
    async fn prepare_selected_account(
        &self,
        logs: &super::super::logging::Logs,
    ) -> Result<(Option<String>, JsString), CallbackError> {
        use super::super::account_state::{ACCOUNTS_EXHAUSTED, now_seconds};
        use super::super::credentials::{AccessToken, DEFAULT_ACCOUNT};
        let credentials = self.credentials.as_ref().map_err(Clone::clone)?;
        let selected = self.with_account_manager(|manager| manager.select(now_seconds()?))?;
        let Some(mut selected) = selected else {
            return match credentials.access_token(DEFAULT_ACCOUNT).await? {
                AccessToken::Ready(token) => Ok((None, token)),
                AccessToken::LoginRequired(message) => Err(CallbackError::new(message)),
            };
        };
        loop {
            let name = selected.ok_or_else(|| CallbackError::new(ACCOUNTS_EXHAUSTED))?;
            match credentials.access_token(&name).await? {
                AccessToken::Ready(token) => return Ok((Some(name), token)),
                AccessToken::LoginRequired(message) => {
                    logs.debug(
                        JsString::from(format!("provider: {name} has no usable credentials ("))
                            + message
                            + "); using the next account",
                    )?;
                    selected = self
                        .with_account_manager(|manager| manager.reject(&name, None, now_seconds()?))?
                        .ok_or_else(|| CallbackError::new(ACCOUNTS_EXHAUSTED))?;
                }
            }
        }
    }

    /// Runs `action` on the account manager under its mutex; `None` without configured accounts.
    fn with_account_manager<T>(
        &self,
        action: impl FnOnce(&mut super::super::account_state::AccountManager) -> Result<T, CallbackError>,
    ) -> Result<Option<T>, CallbackError> {
        let mut accounts = self.accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        accounts
            .as_mut()
            .map_err(|e| e.clone())?
            .as_mut()
            .map(action)
            .transpose()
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
