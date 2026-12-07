//! `ProviderActions` callbacks that let extensions register and unregister model providers.

use super::*;

pub(super) fn extension_provider_actions(weak: Weak<Inner>) -> ProviderActions {
    let register_weak = weak.clone();
    let register_provider: Option<RegisterProviderAction> = Some(Arc::new(
        move |name: &str, config: &crate::core::model_registry::ProviderConfigInput| {
            let Some(inner) = register_weak.upgrade() else {
                return Err("Session is disposed".into());
            };
            // Propagate registration errors before
            // refreshing the selected model, including raw callback rejections.
            inner.model_registry.register_provider(name, config.clone())?;
            AgentSession { inner }.refresh_current_model_from_registry()?;
            Ok(())
        },
    ));
    let unregister_weak = weak;
    let unregister_provider: Option<UnregisterProviderAction> = Some(Arc::new(move |name: &str| {
        if let Some(inner) = unregister_weak.upgrade() {
            inner.model_registry.unregister_provider(name)?;
            AgentSession { inner }.refresh_current_model_from_registry()?;
        }
        Ok(())
    }));
    ProviderActions {
        register_provider,
        unregister_provider,
    }
}
