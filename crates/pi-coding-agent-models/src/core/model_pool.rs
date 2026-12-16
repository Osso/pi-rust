//! Registry-owned model pools and pre-output provider failover.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use indexmap::IndexMap;
use pi_ai::compat::{self, ApiProvider};
use pi_ai::request::{BoxFuture, CallbackError, SimpleStreamOptions, StreamOptions};
use pi_ai::types::{AssistantMessage, AssistantMessageEvent, Context, ErrorReason, Model, StopReason};
use pi_ai::utils::event_stream::{
    AssistantMessageEventSender, AssistantMessageEventStream, create_assistant_message_event_stream,
    paced_assistant_message_event_stream,
};
use pi_ai::utils::provider_retry::DEFAULT_MAX_RETRY_DELAY_MS;
use pi_ai::utils::retry::classify_provider_error;
use pi_js_compat::abort::{AbortSignal, AbortSubscription};
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use tokio::time::Instant;

use super::{ModelRegistry, RegistryState, ResolvedRequestAuth};

#[path = "model_pool/pool_model.rs"]
mod pool_model;
use pool_model::create_pool_model;

pub const POOL_EXHAUSTION_COOLDOWN_MS: u64 = 15 * 60 * 1000;
pub const POOL_RATE_LIMIT_COOLDOWN_MS: u64 = 60 * 1000;

pub(super) type PoolConfigs = IndexMap<String, Vec<String>>;

pub type PoolMemberStream = Arc<
    dyn Fn(
            Model,
            Context,
            Option<SimpleStreamOptions>,
            ResolvedRequestAuth,
        ) -> BoxFuture<'static, Result<AssistantMessageEventStream, CallbackError>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub(super) struct ModelPools {
    owner: Arc<PoolOwner>,
}

struct PoolOwner {
    id: u64,
    members: Mutex<HashMap<String, Arc<[Model]>>>,
    cooldowns: Mutex<HashMap<String, MemberCooldown>>,
    auth_storage: crate::core::auth_storage::AuthStorage,
    registry_state: Weak<Mutex<RegistryState>>,
}

#[derive(Clone, Copy)]
struct MemberCooldown {
    until: Option<Instant>,
    rate_limited: bool,
}

struct PoolRequest {
    model: Model,
    context: Context,
    options: Option<SimpleStreamOptions>,
    stream_member: PoolMemberStream,
    sender: AssistantMessageEventSender,
    active: Arc<Mutex<Model>>,
}

enum MemberAttempt {
    /// The member produced output, or the request was aborted.
    Finished,
    /// The member is cooling down, unconfigured or unauthenticated.
    Unavailable,
    /// The member failed before output; the pool tries the next member.
    Rotated(Box<AssistantMessageEvent>, MemberCooldown),
}

/// Failures collected while rotating through pool members.
#[derive(Default)]
struct PoolRotation {
    last_error: Option<AssistantMessageEvent>,
    last_rate_limit_message: Option<JsString>,
    rate_limited_now: HashSet<String>,
}

impl PoolRotation {
    fn record(
        &mut self,
        key: &str,
        rotation_error: AssistantMessageEvent,
        cooldown: MemberCooldown,
    ) -> Result<(), JsString> {
        let AssistantMessageEvent::Error { error, .. } = &rotation_error else {
            return Err("pool rotation requires an error event".into());
        };
        if cooldown.rate_limited {
            self.last_rate_limit_message = error.error_message.clone();
            self.rate_limited_now.insert(key.to_owned());
        }
        self.last_error = Some(rotation_error);
        Ok(())
    }
}

struct FirstMemberOutput {
    starts: Vec<AssistantMessageEvent>,
    event: Option<AssistantMessageEvent>,
}

static NEXT_POOL_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static POOL_OWNERS: OnceLock<Mutex<HashMap<u64, Weak<PoolOwner>>>> = OnceLock::new();

fn owners() -> &'static Mutex<HashMap<u64, Weak<PoolOwner>>> {
    POOL_OWNERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ModelPools {
    pub(super) fn new(
        auth_storage: crate::core::auth_storage::AuthStorage,
        registry_state: &Arc<Mutex<RegistryState>>,
    ) -> Self {
        let id = NEXT_POOL_OWNER_ID.fetch_add(1, Ordering::Relaxed);
        let owner = Arc::new(PoolOwner {
            id,
            members: Mutex::new(HashMap::new()),
            cooldowns: Mutex::new(HashMap::new()),
            auth_storage,
            registry_state: Arc::downgrade(registry_state),
        });
        let mut owners = lock(owners());
        owners.retain(|_, owner| owner.strong_count() > 0);
        owners.insert(id, Arc::downgrade(&owner));
        Self { owner }
    }

    pub(super) fn configure(&self, pools: &PoolConfigs, models: &[Model]) -> (Vec<Model>, Vec<JsString>) {
        let mut members_by_pool = HashMap::new();
        let mut pool_models = Vec::new();
        let mut errors = Vec::new();

        for (name, references) in pools {
            let members: Vec<Model> = references
                .iter()
                .filter_map(|reference| resolve_member(reference, models))
                .collect();
            if members.is_empty() {
                errors.push(js_format!(
                    "Pool \"{}\": no members resolve in the model registry.",
                    name
                ));
                continue;
            }
            let mut pool_model = create_pool_model(name, &members);
            pool_model.properties.set_runtime_pool_owner_id(self.owner.id);
            members_by_pool.insert(name.clone(), Arc::from(members));
            pool_models.push(pool_model);
        }

        *lock(&self.owner.members) = members_by_pool;
        register_pool_api();
        (pool_models, errors)
    }

    pub(super) fn get_members(&self, model: &Model) -> Arc<[Model]> {
        if model.provider != "pool" {
            return Arc::default();
        }
        lock(&self.owner.members).get(&model.id).cloned().unwrap_or_default()
    }

    pub(super) fn has_configured_auth(&self, model: &Model) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
        for member in self.get_members(model).iter() {
            let state = self.owner.registry_state.upgrade().ok_or_else(|| {
                pi_js_compat::node_error::NativeNodeError::new("Error", "Model registry is no longer available")
            })?;
            if ModelRegistry::has_configured_auth_from_state(&self.owner.auth_storage, &state, member)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn stream(
        &self,
        model: Model,
        context: Context,
        options: Option<SimpleStreamOptions>,
        stream_member: Option<PoolMemberStream>,
    ) -> AssistantMessageEventStream {
        let (sender, stream) = paced_assistant_message_event_stream();
        let active = Arc::new(Mutex::new(model.clone()));
        let signal = options
            .as_ref()
            .and_then(|options| options.stream.request.signal.clone());
        let subscription = match signal.as_ref() {
            Some(signal) => match subscribe_abort(signal, &active, &sender) {
                Ok(Some(subscription)) => Some(subscription),
                Ok(None) => return stream,
                Err(()) => {
                    sender.push(create_error_event(
                        &model,
                        "Request aborted".into(),
                        ErrorReason::Aborted,
                    ));
                    return stream;
                }
            },
            None => None,
        };
        let Some(handle) = tokio::runtime::Handle::try_current().ok() else {
            sender.push(create_error_event(
                &model,
                format!("Pool \"{}\": no async runtime available.", model.id).into(),
                ErrorReason::Error,
            ));
            return stream;
        };
        let request = PoolRequest {
            model,
            context,
            options,
            stream_member: stream_member.unwrap_or_else(default_member_stream),
            sender: sender.clone(),
            active: Arc::clone(&active),
        };
        let pools = self.clone();
        handle.spawn(async move {
            if let Err(error) = pools.route_members(request).await {
                let active = lock(&active).clone();
                sender.push(create_error_event(&active, error, ErrorReason::Error));
            }
            sender.end(None);
            drop(subscription);
        });
        stream
    }

    async fn route_members(&self, request: PoolRequest) -> Result<(), JsString> {
        let max_retry_delay_ms = request
            .options
            .as_ref()
            .and_then(|options| options.stream.request.max_retry_delay_ms)
            .unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
        let mut rotation = PoolRotation::default();
        let members = self.get_members(&request.model);
        for member in members.iter() {
            let key = member_key(member);
            if self.is_rate_limit_cooling_down(&key) {
                rotation.rate_limited_now.insert(key.clone());
            }
            match self.attempt_member(&request, member, max_retry_delay_ms).await? {
                MemberAttempt::Finished => return Ok(()),
                MemberAttempt::Unavailable => continue,
                MemberAttempt::Rotated(rotation_error, cooldown) => {
                    rotation.record(&key, *rotation_error, cooldown)?;
                    lock(&self.owner.cooldowns).insert(key, cooldown);
                }
            }
        }

        request.sender.push(self.exhausted_pool_error(&request.model, rotation));
        Ok(())
    }

    /// The rate-limit summary, else the last member error, else a no-eligible-members error.
    fn exhausted_pool_error(&self, model: &Model, rotation: PoolRotation) -> AssistantMessageEvent {
        self.rate_limited_pool_error(
            model,
            rotation.last_rate_limit_message.as_ref(),
            &rotation.rate_limited_now,
        )
        .or(rotation.last_error)
        .unwrap_or_else(|| {
            create_error_event(
                model,
                format!("Pool \"{}\": no eligible members available.", model.id).into(),
                ErrorReason::Error,
            )
        })
    }

    fn is_rate_limit_cooling_down(&self, key: &str) -> bool {
        let earlier_cooldown = lock(&self.owner.cooldowns).get(key).copied();
        earlier_cooldown.is_some_and(|cooldown| cooldown.rate_limited && is_cooling_down(cooldown, Instant::now()))
    }

    /// Streams through `member` when it is available, returning its rotation error when it fails before output.
    async fn attempt_member(
        &self,
        request: &PoolRequest,
        member: &Model,
        max_retry_delay_ms: f64,
    ) -> Result<MemberAttempt, JsString> {
        let auth = self.resolve_available_member(member).await?;
        if is_aborted(request.options.as_ref()) {
            return Ok(MemberAttempt::Finished);
        }
        let Some(auth) = auth else {
            return Ok(MemberAttempt::Unavailable);
        };
        *lock(&request.active) = member.clone();
        let input = (request.stream_member)(member.clone(), request.context.clone(), request.options.clone(), auth)
            .await
            .map_err(|error| error.message)?;
        let signal = request
            .options
            .as_ref()
            .and_then(|options| options.stream.request.signal.as_ref());
        let rotation = forward_member(member, input, &request.sender, signal, max_retry_delay_ms).await?;
        Ok(rotation.map_or(MemberAttempt::Finished, |(error, cooldown)| {
            MemberAttempt::Rotated(Box::new(error), cooldown)
        }))
    }

    async fn resolve_available_member(&self, member: &Model) -> Result<Option<ResolvedRequestAuth>, JsString> {
        let now = Instant::now();
        if lock(&self.owner.cooldowns)
            .get(&member_key(member))
            .is_some_and(|cooldown| is_cooling_down(*cooldown, now))
        {
            return Ok(None);
        }
        let state = self
            .owner
            .registry_state
            .upgrade()
            .ok_or_else(|| JsString::from("Model registry is no longer available"))?;
        let configured = ModelRegistry::has_configured_auth_from_state(&self.owner.auth_storage, &state, member)
            .map_err(|error| error.message)?;
        if !configured {
            return Ok(None);
        }
        // `getApiKeyAndHeaders` reports a disabled provider or a failed resolution as `ok: false`; the pool skips the member.
        if lock(&state).disabled_providers.contains(&member.provider) {
            return Ok(None);
        }
        let auth = ModelRegistry::resolve_request_auth_from_state(&self.owner.auth_storage, &state, member).await;
        Ok(auth.ok().filter(|auth| matches!(auth, ResolvedRequestAuth::Ok { .. })))
    }

    fn earliest_retry_delay(&self, model: &Model, rate_limited_now: &HashSet<String>) -> Option<Duration> {
        let now = Instant::now();
        let members = self.get_members(model);
        let cooldowns = lock(&self.owner.cooldowns);
        members
            .iter()
            .filter_map(|member| {
                let key = member_key(member);
                let cooldown = cooldowns.get(&key).copied()?;
                if !cooldown.rate_limited {
                    return None;
                }
                remaining_cooldown(cooldown, now).or_else(|| rate_limited_now.contains(&key).then_some(Duration::ZERO))
            })
            .min()
    }

    fn rate_limited_pool_error(
        &self,
        model: &Model,
        last_rate_limit_message: Option<&JsString>,
        rate_limited_now: &HashSet<String>,
    ) -> Option<AssistantMessageEvent> {
        let retry_after = self.earliest_retry_delay(model, rate_limited_now)?;
        // Subtracting integer timestamps can produce the ceiling.
        let retry_after_ms = (retry_after.as_secs_f64() * 1000.0).ceil();
        let suffix = last_rate_limit_message
            .filter(|message| !message.is_empty())
            .map(|message| js_format!(" Last error: {}", message))
            .unwrap_or_default();
        let seconds = (retry_after_ms / 1000.0).ceil();
        let mut event = create_error_event(
            model,
            js_format!(
                "Pool \"{}\": every member is rate limited or out of quota; the next frees in {}s.{}",
                model.id,
                pi_js_compat::number::js_number_to_string(seconds),
                suffix
            ),
            ErrorReason::Error,
        );
        if let AssistantMessageEvent::Error { error, .. } = &mut event {
            error.retry_after_ms = Some(retry_after_ms);
        }
        Some(event)
    }
}

fn resolve_member(reference: &str, models: &[Model]) -> Option<Model> {
    let (provider, id) = reference.split_once('/')?;
    if provider.is_empty() {
        return None;
    }
    models
        .iter()
        .find(|model| model.provider == provider && model.id == id)
        .filter(|model| model.provider != "pool" && model.api != "pool")
        .cloned()
}

fn register_pool_api() {
    compat::register_api_provider(
        ApiProvider::new(
            "pool",
            |model, context, options: StreamOptions| {
                Ok(stream_owned_pool(
                    model,
                    context,
                    Some(SimpleStreamOptions {
                        stream: options,
                        ..Default::default()
                    }),
                ))
            },
            |model, context, options| Ok(stream_owned_pool(model, context, Some(options))),
        ),
        Some("provider:pool".to_owned()),
    );
}

fn stream_owned_pool(
    model: Model,
    context: Context,
    options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
    let owner_id = model.properties.runtime_pool_owner_id();
    let owner = owner_id.and_then(|id| lock(owners()).get(&id).and_then(Weak::upgrade));
    let Some(owner) = owner else {
        let (sender, stream) = create_assistant_message_event_stream();
        sender.push(create_error_event(
            &model,
            format!("Pool \"{}\" was not loaded by a model registry.", model.id).into(),
            ErrorReason::Error,
        ));
        return stream;
    };
    ModelPools { owner }.stream(model, context, options, None)
}

fn default_member_stream() -> PoolMemberStream {
    Arc::new(|model, context, options, auth| {
        Box::pin(async move {
            let mut options = options.unwrap_or_default();
            let ResolvedRequestAuth::Ok { api_key, headers, env } = auth else {
                return Err(CallbackError::new("Pool member auth was not resolved"));
            };
            options.stream.request.api_key = api_key;
            options.stream.request.headers = merge_member_map(headers, options.stream.request.headers.take());
            options.stream.request.env = merge_member_map(env, options.stream.request.env.take());
            compat::stream_simple(model, context, options)
        })
    })
}

/// Merge the auth and caller maps: caller entries win,
/// and an empty map that either side supplied is kept.
fn merge_member_map<V>(
    member: Option<IndexMap<String, V>>,
    caller: Option<IndexMap<String, V>>,
) -> Option<IndexMap<String, V>> {
    match (member, caller) {
        (None, None) => None,
        (member, caller) => {
            let mut merged = member.unwrap_or_default();
            merged.extend(caller.unwrap_or_default());
            Some(merged)
        }
    }
}

fn subscribe_abort(
    signal: &AbortSignal,
    active: &Arc<Mutex<Model>>,
    sender: &AssistantMessageEventSender,
) -> Result<Option<AbortSubscription>, ()> {
    let active = Arc::clone(active);
    let sender = sender.clone();
    match signal.subscribe(move |_| {
        let active = lock(&active).clone();
        sender.push(create_error_event(
            &active,
            "Request aborted".into(),
            ErrorReason::Aborted,
        ));
    }) {
        Ok(subscription) => Ok(Some(subscription)),
        Err(_) => Err(()),
    }
}

fn is_aborted(options: Option<&SimpleStreamOptions>) -> bool {
    options
        .and_then(|options| options.stream.request.signal.as_ref())
        .is_some_and(AbortSignal::aborted)
}

async fn forward_member(
    member: &Model,
    mut input: AssistantMessageEventStream,
    sender: &AssistantMessageEventSender,
    signal: Option<&AbortSignal>,
    max_retry_delay_ms: f64,
) -> Result<Option<(AssistantMessageEvent, MemberCooldown)>, JsString> {
    let first = match read_until_output(&mut input, signal).await {
        Ok(Some(first)) => first,
        Ok(None) => return Ok(None),
        Err(error) => {
            sender.push(create_error_event(member, error, ErrorReason::Error));
            return Ok(None);
        }
    };
    if let Some(AssistantMessageEvent::Error { error, .. }) = &first.event
        && let Some(cooldown) = rotation_cooldown(error, max_retry_delay_ms)
    {
        return Ok(first.event.map(|event| (event, cooldown)));
    }
    let mut finished = first.event.as_ref().is_some_and(is_final_event);
    for event in first.starts.into_iter().chain(first.event) {
        sender.forward(event);
    }
    loop {
        sender.wait_for_capacity().await;
        let next = match next_member_event(&mut input, signal).await {
            Ok(Some(event)) => event,
            Ok(None) => break,
            Err(error) => {
                sender.push(create_error_event(member, error, ErrorReason::Error));
                return Ok(None);
            }
        };
        finished = is_final_event(&next);
        sender.forward(next);
    }
    if !finished && !signal.is_some_and(AbortSignal::aborted) {
        push_missing_final_event_error(member, sender);
    }
    Ok(None)
}

fn push_missing_final_event_error(member: &Model, sender: &AssistantMessageEventSender) {
    sender.push(create_error_event(
        member,
        format!(
            "{}/{}: provider stream ended without a final event.",
            member.provider, member.id
        )
        .into(),
        ErrorReason::Error,
    ));
}

fn is_final_event(event: &AssistantMessageEvent) -> bool {
    matches!(
        event,
        AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
    )
}

async fn read_until_output(
    input: &mut AssistantMessageEventStream,
    signal: Option<&AbortSignal>,
) -> Result<Option<FirstMemberOutput>, JsString> {
    let mut starts = Vec::new();
    loop {
        match next_member_event(input, signal).await? {
            Some(AssistantMessageEvent::Start { partial }) => {
                starts.push(AssistantMessageEvent::Start { partial });
            }
            Some(event) => {
                return Ok(Some(FirstMemberOutput {
                    starts,
                    event: Some(event),
                }));
            }
            None if signal.is_some_and(AbortSignal::aborted) => return Ok(None),
            None => return Ok(Some(FirstMemberOutput { starts, event: None })),
        }
    }
}

async fn next_member_event(
    input: &mut AssistantMessageEventStream,
    signal: Option<&AbortSignal>,
) -> Result<Option<AssistantMessageEvent>, JsString> {
    let next = match signal {
        Some(signal) => {
            tokio::select! {
                result = input.next() => result,
                _ = signal.wait() => return Ok(None),
            }
        }
        None => input.next().await,
    };
    match next {
        Some(Ok(event)) => Ok(Some(event)),
        Some(Err(error)) => Err(error.message().clone()),
        None => Ok(None),
    }
}

fn rotation_cooldown(message: &AssistantMessage, max_retry_delay_ms: f64) -> Option<MemberCooldown> {
    let exceeds_cap = message
        .retry_after_ms
        .is_some_and(|delay| max_retry_delay_ms > 0.0 && delay > max_retry_delay_ms);
    let classification = classify_provider_error(message);
    if !exceeds_cap && !classification.quota_exhausted && !classification.rate_limited {
        return None;
    }
    let rate_limited = classification.rate_limited && !exceeds_cap;
    let delay_ms = if rate_limited {
        message.retry_after_ms.unwrap_or(POOL_RATE_LIMIT_COOLDOWN_MS as f64)
    } else {
        POOL_EXHAUSTION_COOLDOWN_MS as f64
    };
    Some(MemberCooldown {
        until: cooldown_expiry(Instant::now(), delay_ms),
        rate_limited,
    })
}

fn cooldown_expiry(now: Instant, delay_ms: f64) -> Option<Instant> {
    if !delay_ms.is_finite() {
        return None;
    }
    if delay_ms <= 0.0 {
        return Some(now);
    }
    let duration = Duration::try_from_secs_f64(delay_ms / 1000.0).ok()?;
    now.checked_add(duration)
}

fn is_cooling_down(cooldown: MemberCooldown, now: Instant) -> bool {
    cooldown.until.is_none_or(|until| until > now)
}

fn remaining_cooldown(cooldown: MemberCooldown, now: Instant) -> Option<Duration> {
    match cooldown.until {
        Some(until) if until > now => Some(until.duration_since(now)),
        None => Some(Duration::MAX),
        _ => None,
    }
}

fn member_key(member: &Model) -> String {
    format!("{}/{}", member.provider, member.id)
}

fn create_error_event(model: &Model, message: JsString, reason: ErrorReason) -> AssistantMessageEvent {
    let mut error = AssistantMessage::empty(
        model.api.clone(),
        model.provider.clone(),
        model.id.clone(),
        now_millis(),
    );
    error.stop_reason = match reason {
        ErrorReason::Aborted => StopReason::Aborted,
        ErrorReason::Error => StopReason::Error,
    };
    error.error_message = Some(message);
    AssistantMessageEvent::Error { reason, error }
}

/// `Date.now()`: integer milliseconds.
fn now_millis() -> f64 {
    pi_ai::request::now_millis() as f64
}

#[tokio::test]
async fn pool_preserves_member_thinking_rates_when_draining_buffered_events() {
    use pi_ai::types::{AssistantContent, DoneReason, ThinkingContent};

    let model = compat::get_model("openai", "gpt-5").unwrap();
    let (member, input) = create_assistant_message_event_stream();
    let mut message = AssistantMessage::empty(&model.api, &model.provider, &model.id, 1.0);
    message
        .content
        .push(AssistantContent::Thinking(ThinkingContent::new("plan")));
    member.push(AssistantMessageEvent::ThinkingStart {
        content_index: 0,
        partial: message.clone(),
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    message.usage.reasoning = Some(12.0);
    member.push(AssistantMessageEvent::ThinkingEnd {
        content_index: 0,
        content: "plan".into(),
        partial: message.clone(),
    });
    member.push(AssistantMessageEvent::Done {
        reason: DoneReason::Stop,
        message,
    });
    let expected = input.result().await.unwrap();
    let AssistantContent::Thinking(block) = &expected.content[0] else {
        panic!("missing thinking")
    };
    assert!(block.tokens_per_second.is_some());
    let (pool, mut stream) = create_assistant_message_event_stream();
    forward_member(&model, input, &pool, None, 0.0).await.unwrap();
    assert_eq!(stream.result().await.unwrap().content, expected.content);
    assert!(matches!(
        stream.next().await,
        Some(Ok(AssistantMessageEvent::ThinkingStart { .. }))
    ));
    let Some(Ok(AssistantMessageEvent::ThinkingEnd { partial, .. })) = stream.next().await else {
        panic!("missing thinking end")
    };
    assert_eq!(partial.content, expected.content);
}
