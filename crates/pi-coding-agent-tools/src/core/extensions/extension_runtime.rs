//! Extension runtime state (`core/extensions/extension-runtime.ts`).

use pi_js_compat::js_json::JsString;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};

use indexmap::IndexMap;

use crate::core::event_bus::{EventBusSubscriptions, Subscription};

use super::types::{
    ExtensionActions, ExtensionError, ExtensionFlag, FlagValue, HandlerError, ProviderConfig, RegisterProviderHandler,
    UnregisterProviderRuntimeCallback,
};
use pi_ai::request::CallbackError;

pub(crate) const DEFAULT_STALE_MESSAGE: &str = "This extension ctx is stale after session replacement or reload. Do not use a captured pi or command ctx after ctx.newSession(), ctx.fork(), ctx.switchSession(), or ctx.reload(). For newSession, fork, and switchSession, move post-replacement work into withSession and use the ctx passed to withSession. For reload, do not use the old ctx after await ctx.reload().";

const NOT_INITIALIZED: &str =
    "Extension runtime not initialized. Action methods cannot be called during extension loading.";

type ExtensionErrorReporter = Arc<dyn Fn(ExtensionError) + Send + Sync>;

#[derive(Clone)]
pub struct PendingProviderRegistration {
    pub name: String,
    pub config: ProviderConfig,
    pub extension_path: JsString,
}

/// Registration hooks installed by `ExtensionRunner::bindCore`.
#[derive(Clone)]
pub struct ProviderHandlers {
    pub register_provider: RegisterProviderHandler,
    pub unregister_provider: UnregisterProviderRuntimeCallback,
}

pub struct RuntimeInner {
    stale_message: Mutex<Option<String>>,
    flag_values: Mutex<IndexMap<String, FlagValue>>,
    registered_flag_names: Mutex<HashSet<String>>,
    pending_provider_registrations: Mutex<Vec<PendingProviderRegistration>>,
    actions: RwLock<ExtensionActions>,
    provider_handlers: RwLock<Option<ProviderHandlers>>,
    error_reporter: RwLock<Option<ExtensionErrorReporter>>,
    event_bus_subscriptions: EventBusSubscriptions,
}

/// Registrations captured while an extension factory runs. A failed factory must leave
/// the shared runtime and event bus exactly as they were before it started.
pub(crate) struct FactoryRegistrationRollback {
    runtime: ExtensionRuntime,
    flag_values: IndexMap<String, FlagValue>,
    registered_flag_names: HashSet<String>,
    pending_provider_registrations: Vec<PendingProviderRegistration>,
    previous_event_bus_subscriptions: Vec<Subscription>,
}

impl FactoryRegistrationRollback {
    pub(crate) fn capture(runtime: ExtensionRuntime) -> Self {
        let previous_event_bus_subscriptions = runtime.inner.event_bus_subscriptions.snapshot();
        let registered_flag_names = lock(&runtime.inner.registered_flag_names).clone();
        Self {
            flag_values: runtime.flag_values(),
            registered_flag_names,
            pending_provider_registrations: runtime.pending_provider_registrations(),
            previous_event_bus_subscriptions,
            runtime,
        }
    }

    pub(crate) fn rollback(self) {
        self.runtime
            .inner
            .event_bus_subscriptions
            .unsubscribe_added_since(&self.previous_event_bus_subscriptions);
        *lock(&self.runtime.inner.flag_values) = self.flag_values;
        *lock(&self.runtime.inner.registered_flag_names) = self.registered_flag_names;
        *lock(&self.runtime.inner.pending_provider_registrations) = self.pending_provider_registrations;
    }
}

/// Runtime state plus action implementations.
#[derive(Clone)]
pub struct ExtensionRuntime {
    pub(crate) inner: Arc<RuntimeInner>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn uninitialized_actions() -> ExtensionActions {
    ExtensionActions {
        send_message: Arc::new(|_, _| Err(HandlerError::new(NOT_INITIALIZED))),
        send_user_message: Arc::new(|_, _| Err(HandlerError::new(NOT_INITIALIZED))),
        append_entry: Arc::new(|_, _| Err(HandlerError::new(NOT_INITIALIZED))),
        request_resume_continuation: Arc::new(|_| Err(NOT_INITIALIZED.into())),
        set_session_name: Arc::new(|_, _| Err(HandlerError::new(NOT_INITIALIZED))),
        get_session_name: Arc::new(|| Err(HandlerError::new(NOT_INITIALIZED))),
        set_label: Arc::new(|_, _| Err(HandlerError::new(NOT_INITIALIZED))),
        get_active_tools: Arc::new(|| Err(HandlerError::new(NOT_INITIALIZED))),
        get_all_tools: Arc::new(|| Err(HandlerError::new(NOT_INITIALIZED))),
        set_active_tools: Arc::new(|_| Err(HandlerError::new(NOT_INITIALIZED))),
        call_tool: Arc::new(|_, _, _, _| Box::pin(async { Err("Extension runtime not initialized".into()) })),
        call_command: Arc::new(|_, _| Box::pin(async { Err("Extension runtime not initialized".into()) })),
        refresh_tools: Arc::new(|| Ok(())),
        get_commands: Arc::new(|| Err(HandlerError::new(NOT_INITIALIZED))),
        set_model: Arc::new(|_| Box::pin(async { Err("Extension runtime not initialized".into()) })),
        get_thinking_level: Arc::new(|| Err(HandlerError::new(NOT_INITIALIZED))),
        set_thinking_level: Arc::new(|_| Err(HandlerError::new(NOT_INITIALIZED))),
    }
}

impl ExtensionRuntime {
    pub(crate) fn create() -> Self {
        Self {
            inner: Arc::new(RuntimeInner {
                stale_message: Mutex::new(None),
                flag_values: Mutex::new(IndexMap::new()),
                registered_flag_names: Mutex::new(HashSet::new()),
                pending_provider_registrations: Mutex::new(Vec::new()),
                actions: RwLock::new(uninitialized_actions()),
                provider_handlers: RwLock::new(None),
                error_reporter: RwLock::new(None),
                event_bus_subscriptions: EventBusSubscriptions::default(),
            }),
        }
    }

    pub fn assert_active(&self) -> Result<(), String> {
        match lock(&self.inner.stale_message).as_ref() {
            Some(message) => Err(message.clone()),
            None => Ok(()),
        }
    }

    pub(crate) fn set_error_reporter(&self, reporter: ExtensionErrorReporter) {
        *write(&self.inner.error_reporter) = Some(reporter);
    }

    pub(crate) fn has_error_reporter(&self) -> bool {
        read(&self.inner.error_reporter).is_some()
    }

    pub(crate) fn report_error(&self, error: ExtensionError) {
        let reporter = read(&self.inner.error_reporter).clone();
        if self.assert_active().is_ok()
            && let Some(reporter) = reporter
        {
            reporter(error);
        }
    }

    pub fn invalidate(&self, message: Option<&str>) {
        let mut stale = lock(&self.inner.stale_message);
        if stale.is_some() {
            return;
        }
        *stale = Some(message.map_or_else(|| DEFAULT_STALE_MESSAGE.to_owned(), str::to_owned));
        drop(stale);
        self.inner.event_bus_subscriptions.unsubscribe_all();
    }

    pub fn track_event_bus_subscription(&self, subscription: Subscription) -> Arc<dyn Fn() + Send + Sync> {
        self.inner.event_bus_subscriptions.track(&subscription);
        subscription.into_unsubscriber()
    }

    /// Snapshot of the bound actions; cloning keeps no lock across await points.
    pub fn actions(&self) -> ExtensionActions {
        read(&self.inner.actions).clone()
    }

    pub fn set_actions(&self, actions: ExtensionActions) {
        *write(&self.inner.actions) = actions;
    }

    pub fn flag_value(&self, name: &str) -> Option<FlagValue> {
        lock(&self.inner.flag_values).get(name).cloned()
    }

    pub fn set_flag_value(&self, name: &str, value: FlagValue) {
        lock(&self.inner.flag_values).insert(name.to_owned(), value);
    }

    pub fn remove_flag_value(&self, name: &str) {
        lock(&self.inner.flag_values).shift_remove(name);
    }

    pub fn set_default_flag_value(&self, name: &str, value: FlagValue) {
        let mut values = lock(&self.inner.flag_values);
        if !values.contains_key(name) {
            values.insert(name.to_owned(), value);
        }
    }

    pub fn flag_values(&self) -> IndexMap<String, FlagValue> {
        lock(&self.inner.flag_values).clone()
    }

    pub fn register_flag_definition(&self, flag: &ExtensionFlag) {
        let mut names = lock(&self.inner.registered_flag_names);
        if !names.insert(flag.name.clone()) {
            return;
        }
        drop(names);
        if let Some(default) = &flag.default {
            self.set_default_flag_value(&flag.name, default.clone());
        }
    }

    pub fn pending_provider_registrations(&self) -> Vec<PendingProviderRegistration> {
        lock(&self.inner.pending_provider_registrations).clone()
    }

    pub fn clear_pending_provider_registrations(&self) {
        lock(&self.inner.pending_provider_registrations).clear();
    }

    pub fn register_provider(
        &self,
        name: &str,
        config: ProviderConfig,
        extension_path: Option<&JsString>,
    ) -> Result<(), CallbackError> {
        let handlers = read(&self.inner.provider_handlers).clone();
        if let Some(handlers) = handlers {
            return (handlers.register_provider)(name, &config, extension_path);
        }
        lock(&self.inner.pending_provider_registrations).push(PendingProviderRegistration {
            name: name.to_owned(),
            config,
            extension_path: extension_path.cloned().unwrap_or_else(|| "<unknown>".into()),
        });
        Ok(())
    }

    pub fn unregister_provider(&self, name: &str, extension_path: Option<&JsString>) -> Result<(), CallbackError> {
        let handlers = read(&self.inner.provider_handlers).clone();
        if let Some(handlers) = handlers {
            return (handlers.unregister_provider)(name, extension_path);
        }
        lock(&self.inner.pending_provider_registrations).retain(|entry| entry.name != name);
        Ok(())
    }

    pub fn set_provider_handlers(&self, handlers: ProviderHandlers) {
        *write(&self.inner.provider_handlers) = Some(handlers);
    }
}

/// Create a runtime with action stubs that `ExtensionRunner::bindCore` replaces.
pub fn create_extension_runtime() -> ExtensionRuntime {
    ExtensionRuntime::create()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::event_bus::{create_event_bus, create_reloadable_event_bus};
    use crate::core::extensions::types::ExtensionEventBus;
    use pi_js_compat::js_json::JsValue;
    use std::sync::mpsc::{self, TryRecvError};

    #[test]
    fn manual_unsubscribe_releases_cleanup_before_reload() {
        let bus = Arc::new(create_reloadable_event_bus(Arc::new(create_event_bus())));
        let runtime = create_extension_runtime();
        let events = ExtensionEventBus::new(bus.clone(), runtime.clone(), "<progress-extension>".into());
        let channel = JsString::from("build:progress");
        let (send, receive) = mpsc::channel();
        let unsubscribe = events
            .on(
                &channel,
                Arc::new(move |value| {
                    send.send(value.clone()).unwrap();
                    Ok(())
                }),
            )
            .unwrap();
        let cleanup = Arc::downgrade(&unsubscribe);

        let progress = JsValue::String("compiling".into());
        assert!(events.emit(&channel, progress.clone()).unwrap().is_empty());
        assert_eq!(receive.try_recv().unwrap(), progress);

        unsubscribe();
        unsubscribe();
        drop(unsubscribe);
        assert_eq!(receive.try_recv(), Err(TryRecvError::Disconnected));
        assert!(cleanup.upgrade().is_none(), "cleanup retained after unsubscribe");

        bus.renew()();
        runtime.invalidate(None);
    }
}
