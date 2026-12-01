//! Channel event bus (`core/event-bus.ts`).

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use futures_util::future::BoxFuture;

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue};

pub type Handler = dyn Fn(&JsValue) -> Result<(), CallbackError> + Send + Sync;
pub type RequestHandler = dyn Fn(&mut EventRequest) -> Result<(), CallbackError> + Send + Sync;
pub type RequestFuture = BoxFuture<'static, Result<JsValue, JsString>>;

/// Native counterpart of a mutable JS request containing a promise field.
/// Listeners assign `response` synchronously; the emitter awaits the last claim.
pub struct EventRequest {
    pub data: JsValue,
    pub context: Option<Arc<dyn Any + Send + Sync>>,
    pub response: Option<RequestFuture>,
}

impl EventRequest {
    pub fn new(data: JsValue) -> Self {
        Self {
            data,
            context: None,
            response: None,
        }
    }
}

#[derive(Clone)]
enum ListenerHandler {
    Event(Arc<Handler>),
    Request(Arc<RequestHandler>),
}

impl ListenerHandler {
    fn dispatch(&self, request: &mut EventRequest) -> Result<(), CallbackError> {
        match self {
            Self::Event(handler) => handler(&request.data),
            Self::Request(handler) => handler(request),
        }
    }
}

/// A handler failure. The source logs it to stderr and keeps dispatching;
/// callers that need the diagnosis receive it from [`EventBus::emit`].
#[derive(Debug, Clone, PartialEq)]
pub struct HandlerError {
    pub channel: JsString,
    pub error: CallbackError,
}

pub trait EventBus: Send + Sync {
    fn emit(&self, channel: &JsString, data: JsValue) -> Vec<HandlerError>;
    fn on(&self, channel: &JsString, handler: Arc<Handler>) -> Subscription;
    fn emit_request(&self, channel: &JsString, request: &mut EventRequest) -> Vec<HandlerError>;
    fn on_request(&self, channel: &JsString, handler: Arc<RequestHandler>) -> Subscription;
}

pub struct EventBusController {
    listeners: Arc<Mutex<Vec<Listener>>>,
}

struct Listener {
    id: u64,
    active: Arc<AtomicBool>,
    channel: JsString,
    handler: ListenerHandler,
}

impl EventBusController {
    pub fn new() -> Self {
        Self {
            listeners: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Register a `Send + Sync` closure without wrapping it in an `Arc` at the call site.
    pub fn on_handler<H>(&self, channel: &JsString, handler: H) -> Subscription
    where
        H: Fn(&JsValue) -> Result<(), CallbackError> + Send + Sync + 'static,
    {
        self.on(channel, Arc::new(handler))
    }

    pub fn clear(&self) {
        let mut listeners = self.listeners();
        for listener in listeners.iter() {
            listener.active.store(false, Ordering::Release);
        }
        listeners.clear();
    }

    fn subscribe(&self, channel: &JsString, handler: ListenerHandler) -> Subscription {
        let mut listeners = self.listeners();
        let id = listeners.iter().map(|listener| listener.id).max().unwrap_or(0) + 1;
        let active = Arc::new(AtomicBool::new(true));
        listeners.push(Listener {
            id,
            active: Arc::clone(&active),
            channel: channel.clone(),
            handler,
        });
        let listeners = Arc::downgrade(&self.listeners);
        Subscription::new(move || {
            if active.swap(false, Ordering::AcqRel)
                && let Some(listeners) = listeners.upgrade()
            {
                lock(&listeners).retain(|listener| listener.id != id);
            }
        })
    }

    fn listeners(&self) -> MutexGuard<'_, Vec<Listener>> {
        lock(&self.listeners)
    }
}

impl Default for EventBusController {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus for EventBusController {
    fn emit(&self, channel: &JsString, data: JsValue) -> Vec<HandlerError> {
        self.emit_request(channel, &mut EventRequest::new(data))
    }

    fn emit_request(&self, channel: &JsString, request: &mut EventRequest) -> Vec<HandlerError> {
        // Snapshot under the lock, then deliver without it: a handler may emit
        // recursively or unsubscribe, exactly like the source's EventEmitter.
        let handlers: Vec<ListenerHandler> = {
            let listeners = self.listeners();
            listeners
                .iter()
                .filter(|listener| &listener.channel == channel)
                .map(|listener| listener.handler.clone())
                .collect()
        };
        handlers
            .iter()
            .filter_map(|handler| {
                handler.dispatch(request).err().map(|error| {
                    // Frozen event-bus.ts:19-23 catches/logs the original throw and keeps dispatching.
                    crate::core::desktop_notification::report_callback_error(
                        pi_js_compat::js_format!("Event handler error ({}):", channel),
                        &error,
                    );
                    HandlerError {
                        channel: channel.clone(),
                        error,
                    }
                })
            })
            .collect()
    }

    fn on(&self, channel: &JsString, handler: Arc<Handler>) -> Subscription {
        self.subscribe(channel, ListenerHandler::Event(handler))
    }

    fn on_request(&self, channel: &JsString, handler: Arc<RequestHandler>) -> Subscription {
        self.subscribe(channel, ListenerHandler::Request(handler))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

type SubscriptionRecords = Mutex<Vec<Subscription>>;
type SubscriptionOwners = Mutex<Option<Vec<Weak<SubscriptionRecords>>>>;

#[derive(Clone)]
pub struct Subscription {
    owners: Arc<SubscriptionOwners>,
    unsubscribe: Arc<dyn Fn() + Send + Sync>,
}

impl Subscription {
    fn new(remove_listener: impl Fn() + Send + Sync + 'static) -> Self {
        let owners = Arc::new(SubscriptionOwners::new(Some(Vec::new())));
        let tracked_owners = Arc::clone(&owners);
        let unsubscribe = Arc::new(move || {
            remove_owner_records(&tracked_owners);
            remove_listener();
        });
        Self { owners, unsubscribe }
    }

    pub fn unsubscribe(self) {
        (self.unsubscribe)();
    }

    pub fn into_unsubscriber(self) -> Arc<dyn Fn() + Send + Sync> {
        self.unsubscribe
    }
}

fn remove_owner_records(owners: &Arc<SubscriptionOwners>) {
    let mut current_owners = lock(owners);
    let Some(previous_owners) = current_owners.take() else {
        return;
    };
    for owner in previous_owners.into_iter().filter_map(|owner| owner.upgrade()) {
        lock(&owner).retain(|subscription| !Arc::ptr_eq(&subscription.owners, owners));
    }
}

/// Subscriptions owned by an extension runtime or a reload generation.
#[derive(Default)]
pub struct EventBusSubscriptions {
    records: Arc<SubscriptionRecords>,
}

impl EventBusSubscriptions {
    pub fn track(&self, subscription: &Subscription) {
        let mut owners = lock(&subscription.owners);
        if let Some(owners) = owners.as_mut() {
            // Do not keep the owner alive from the subscription it owns.
            owners.push(Arc::downgrade(&self.records));
            lock(&self.records).push(subscription.clone());
        }
    }

    pub fn snapshot(&self) -> Vec<Subscription> {
        lock(&self.records).clone()
    }

    pub fn unsubscribe_added_since(&self, previous: &[Subscription]) {
        let added = lock(&self.records)
            .extract_if(.., |record| {
                !previous.iter().any(|old| Arc::ptr_eq(&record.owners, &old.owners))
            })
            .collect::<Vec<_>>();
        for subscription in added {
            subscription.unsubscribe();
        }
    }

    pub fn unsubscribe_all(&self) {
        self.unsubscribe_added_since(&[]);
    }
}

pub struct ReloadableEventBus {
    bus: Arc<dyn EventBus>,
    extension_listeners: Mutex<EventBusSubscriptions>,
}

impl ReloadableEventBus {
    pub fn renew(&self) -> impl Fn() + Send + Sync + 'static {
        let previous = std::mem::take(&mut *lock(&self.extension_listeners));
        move || previous.unsubscribe_all()
    }

    fn subscribe(&self, subscribe: impl FnOnce() -> Subscription) -> Subscription {
        let generation = lock(&self.extension_listeners);
        let subscription = subscribe();
        generation.track(&subscription);
        subscription
    }
}

impl EventBus for ReloadableEventBus {
    fn emit(&self, channel: &JsString, data: JsValue) -> Vec<HandlerError> {
        self.bus.emit(channel, data)
    }

    fn on(&self, channel: &JsString, handler: Arc<Handler>) -> Subscription {
        self.subscribe(|| self.bus.on(channel, handler))
    }

    fn emit_request(&self, channel: &JsString, request: &mut EventRequest) -> Vec<HandlerError> {
        self.bus.emit_request(channel, request)
    }

    fn on_request(&self, channel: &JsString, handler: Arc<RequestHandler>) -> Subscription {
        self.subscribe(|| self.bus.on_request(channel, handler))
    }
}

pub fn create_event_bus() -> EventBusController {
    EventBusController::new()
}

pub fn create_reloadable_event_bus(bus: Arc<dyn EventBus>) -> ReloadableEventBus {
    ReloadableEventBus {
        bus,
        extension_listeners: Mutex::default(),
    }
}
