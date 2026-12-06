//! Provider auth interaction bridged to the mode's UI loop.

use super::*;

/// UI work produced by a provider auth flow running off the TUI thread.
pub(super) enum AuthUiEvent {
    Prompt(
        AuthPrompt,
        tokio::sync::oneshot::Sender<Result<Option<JsString>, JsString>>,
    ),
    Notify(AuthEvent),
}

pub(super) type ManualCodePromise = tokio::sync::watch::Sender<Option<Result<JsString, CallbackError>>>;

/// `AuthInteraction` backed by the mode's UI loop.
pub(super) struct InteractiveAuthInteraction {
    pub(super) sender: std::sync::Mutex<std::sync::mpsc::Sender<AuthUiEvent>>,
    pub(super) signal: pi_js_compat::abort::AbortSignal,
    pub(super) manual_code: ManualCodePromise,
}

impl InteractiveAuthInteraction {
    fn notify_ui(&self, event: AuthEvent) {
        let _ = self.send(AuthUiEvent::Notify(event));
    }

    fn send(&self, event: AuthUiEvent) -> Result<(), CallbackError> {
        self.sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(event)
            .map_err(|_| CallbackError::new("Login cancelled"))
    }

    async fn request_prompt(&self, prompt: AuthPrompt) -> Result<Option<JsString>, CallbackError> {
        let prompt_signal = prompt.signal.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.send(AuthUiEvent::Prompt(prompt, sender))?;
        let result = match prompt_signal {
            Some(signal) => tokio::select! {
                result = receiver => result,
                _ = signal.wait() => return Err(CallbackError::new("Login cancelled")),
            },
            None => receiver.await,
        };
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(message)) => Err(CallbackError::new(message)),
            Err(_) => Err(CallbackError::new("Login cancelled")),
        }
    }
}

impl AuthInteraction for InteractiveAuthInteraction {
    fn signal(&self) -> pi_js_compat::abort::AbortSignal {
        self.signal.clone()
    }

    fn prompt(&self, prompt: AuthPrompt) -> pi_ai::request::BoxFuture<'_, Result<JsString, CallbackError>> {
        Box::pin(async move {
            self.request_prompt(prompt)
                .await?
                .ok_or_else(|| CallbackError::new("Login cancelled"))
        })
    }

    fn notify(&self, event: AuthEvent) -> Result<(), CallbackError> {
        self.notify_ui(event);
        Ok(())
    }
}

impl pi_ai::oauth::OAuthLoginCallbacks for InteractiveAuthInteraction {
    fn on_auth(&self, info: pi_ai::oauth::OAuthAuthInfo) -> Result<(), CallbackError> {
        self.notify_ui(AuthEvent::AuthUrl {
            url: info.url,
            instructions: info.instructions,
        });
        Ok(())
    }
    fn on_device_code(&self, info: pi_ai::oauth::OAuthDeviceCodeInfo) -> Result<(), CallbackError> {
        self.notify_ui(AuthEvent::DeviceCode {
            user_code: info.user_code,
            verification_uri: info.verification_uri,
            interval_seconds: info.interval_seconds,
            expires_in_seconds: info.expires_in_seconds,
        });
        Ok(())
    }
    fn on_prompt(
        &self,
        prompt: pi_ai::oauth::OAuthPrompt,
    ) -> pi_ai::request::BoxFuture<'_, Result<JsString, CallbackError>> {
        self.prompt(AuthPrompt {
            signal: Some(self.signal.clone()),
            kind: AuthPromptKind::Text {
                message: prompt.message,
                placeholder: prompt.placeholder,
            },
        })
    }
    fn on_progress(&self, message: &JsString) -> Result<(), CallbackError> {
        self.notify_ui(AuthEvent::Progress {
            message: message.clone(),
        });
        Ok(())
    }
    fn on_manual_code_input(&self) -> Option<pi_ai::request::BoxFuture<'_, Result<JsString, CallbackError>>> {
        Some(Box::pin(async move {
            let mut receiver = self.manual_code.subscribe();
            loop {
                if let Some(result) = receiver.borrow_and_update().clone() {
                    return result;
                }
                receiver
                    .changed()
                    .await
                    .expect("manual promise sender lives with callbacks");
            }
        }))
    }
    fn on_select(
        &self,
        prompt: pi_ai::oauth::OAuthSelectPrompt,
    ) -> pi_ai::request::BoxFuture<'_, Result<Option<JsString>, CallbackError>> {
        Box::pin(async move {
            self.request_prompt(AuthPrompt {
                signal: Some(self.signal.clone()),
                kind: AuthPromptKind::Select {
                    message: prompt.message,
                    options: prompt
                        .options
                        .into_iter()
                        .map(|option| pi_ai::auth::types::AuthSelectOption {
                            id: option.id,
                            label: option.label,
                            description: None,
                        })
                        .collect(),
                },
            })
            .await
        })
    }
    fn signal(&self) -> Option<pi_js_compat::abort::AbortSignal> {
        Some(self.signal.clone())
    }
}

/// Active auth flow UI state polled by the mode loop.
pub(super) struct AuthUiState {
    pub(super) receiver: std::sync::mpsc::Receiver<AuthUiEvent>,
    pub(super) dialog: Rc<RefCell<LoginDialogComponent>>,
    pub(super) manual_code: ManualCodePromise,
    pub(super) uses_callback_server: bool,
}
