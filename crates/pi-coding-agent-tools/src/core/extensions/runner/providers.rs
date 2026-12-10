//! Provider registration and provider action bindings.

use super::*;

impl ExtensionRunner {
    pub(super) fn flush_pending_provider_registrations(
        &self,
        provider_actions: Option<&ProviderActions>,
    ) -> Result<(), CallbackError> {
        for registration in self.runtime.pending_provider_registrations() {
            if let Err(error) = self.register_provider(provider_actions, &registration.name, &registration.config) {
                // Catch pending registrations only; converting the error to a message
                // can itself fail.
                let message = error.error_or_string_message()?;
                self.report_provider_registration_error(&registration.extension_path, &message);
            }
        }
        self.runtime.clear_pending_provider_registrations();
        Ok(())
    }

    pub(super) fn bind_immediate_provider_actions(&self, provider_actions: Option<ProviderActions>) {
        // The runtime owns these handlers and the runner owns the runtime, so they hold the runner
        // state weakly; capturing the runner itself would form an Arc cycle that outlives disposal.
        let register_state = Arc::downgrade(&self.state);
        let register_actions = provider_actions.clone();
        let unregister_state = Arc::downgrade(&self.state);
        let unregister_actions = provider_actions;
        self.runtime
            .set_provider_handlers(super::super::extension_runtime::ProviderHandlers {
                register_provider: Arc::new(move |name, config, _extension_path| {
                    register_provider_with(&register_state, register_actions.as_ref(), name, config)
                }),
                unregister_provider: Arc::new(move |name, _extension_path| {
                    unregister_provider_with(&unregister_state, unregister_actions.as_ref(), name)
                }),
            });
    }

    fn register_provider(
        &self,
        provider_actions: Option<&ProviderActions>,
        name: &str,
        config: &ProviderConfig,
    ) -> Result<(), CallbackError> {
        register_provider_with(&Arc::downgrade(&self.state), provider_actions, name, config)
    }

    fn report_provider_registration_error(&self, extension_path: &JsString, error: &JsString) {
        self.emit_error(ExtensionError {
            extension_path: extension_path.to_owned(),
            event: "register_provider".into(),
            error: error.into(),
            stack: None,
        });
    }
}

type WeakContextState = std::sync::Weak<Mutex<ExtensionContextState>>;

fn live_model_registry(state: &WeakContextState) -> Result<Arc<ModelRegistry>, CallbackError> {
    let state = state
        .upgrade()
        .ok_or_else(|| CallbackError::new("Extension runner was disposed"))?;
    let registry = Arc::clone(
        &state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .model_registry,
    );
    Ok(registry)
}

fn register_provider_with(
    state: &WeakContextState,
    provider_actions: Option<&ProviderActions>,
    name: &str,
    config: &ProviderConfig,
) -> Result<(), CallbackError> {
    if let Some(register) = provider_actions.and_then(|actions| actions.register_provider.as_ref()) {
        register(name, config)?;
        return Ok(());
    }
    // Propagate immediate registration failures unchanged.
    live_model_registry(state)?.register_provider(name, config.clone())
}

fn unregister_provider_with(
    state: &WeakContextState,
    provider_actions: Option<&ProviderActions>,
    name: &str,
) -> Result<(), CallbackError> {
    if let Some(unregister) = provider_actions.and_then(|actions| actions.unregister_provider.as_ref()) {
        return unregister(name);
    }
    live_model_registry(state)?.unregister_provider(name)
}
