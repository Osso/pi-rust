//! Session and question update events published to subscribed clients.

use super::*;
use crate::cli::server_command_handlers::secret_prompts;

pub(super) const UPDATE_INTERVAL: Duration = Duration::from_millis(500);

pub(super) const SESSION_UPDATE_INTERVAL_MS: i64 = 2_000;

#[derive(Default)]
pub(super) struct PublishedSessions {
    pub(super) summaries: UpdateSnapshot,
    pub(super) updated_at: IndexMap<JsString, i64>,
}

#[derive(Default)]
pub(super) struct UpdateSnapshots {
    pub(super) sessions: PublishedSessions,
    pub(super) questions: UpdateSnapshot,
    pub(super) secret_prompts: Vec<JsValue>,
    pub(super) push: LocalPushTriggers,
}

pub(super) fn create_update_publisher(
    workers: Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    clients: ServerClients,
    revisions: Arc<Mutex<RevisionCounters>>,
    hub: Arc<Mutex<Option<ServerHub>>>,
    push: Option<PushNotifier>,
) -> Arc<dyn Fn() + Send + Sync> {
    let snapshots = Arc::new(Mutex::new(UpdateSnapshots::default()));
    Arc::new(move || {
        if let Err(error) = publish_updates(&workers, &clients, &revisions, &snapshots, &hub, push.as_ref()) {
            eprintln!("pi server update: {}", encode_node_utf8(&error));
        }
    })
}

pub(super) fn publish_updates(
    workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    clients: &ServerClients,
    revisions: &Arc<Mutex<RevisionCounters>>,
    snapshots: &Arc<Mutex<UpdateSnapshots>>,
    hub: &Mutex<Option<ServerHub>>,
    push: Option<&PushNotifier>,
) -> Result<(), JsString> {
    let mut previous = snapshots.lock().expect("server update snapshot lock");
    let remote = hub
        .lock()
        .expect("server hub lock")
        .as_ref()
        .map_or_else(Vec::new, ServerHub::cached_questions);
    let (current_sessions, current_questions, open_asks) = collect_update_snapshots(workers, &remote, &previous)?;
    let current_secret_prompts =
        secret_prompts(&workers.lock().expect("server worker map lock"), hub, &JsObject::new());
    let (session_events, mut question_events) = {
        let mut revisions = revisions.lock().expect("server revisions lock");
        (
            session_update_events(
                &mut previous.sessions,
                current_sessions,
                &mut revisions.sessions,
                pi_js_compat::date::js_now_millis() as i64,
            ),
            question_update_events(&previous.questions, &current_questions, &mut revisions.questions),
        )
    };
    if previous.secret_prompts != current_secret_prompts {
        question_events.push(next_revision_event(
            &mut revisions.lock().expect("server revisions lock").questions,
            "secret_prompts_updated",
            "secretPrompts",
            JsValue::Array(current_secret_prompts.clone()),
        ));
        previous.secret_prompts = current_secret_prompts;
    }
    broadcast(clients, Subscription::Sessions, &session_events);
    broadcast(clients, Subscription::Questions, &question_events);
    if let Some(push) = push {
        request_local_pushes(push, &mut previous.push, &current_questions, open_asks)?;
    }
    previous.questions = current_questions;
    Ok(())
}

pub(super) fn request_local_pushes(
    push: &PushNotifier,
    triggers: &mut LocalPushTriggers,
    questions: &UpdateSnapshot,
    open_asks: std::collections::HashSet<i64>,
) -> Result<(), JsString> {
    let changes = triggers.observe(questions.values().map(|(_, question)| question), open_asks);
    if changes.question_became_visible {
        push.notify(PushKind::Question);
    }
    let closed = changes.closed_asks;
    if !closed.is_empty() && any_user_question_answered(&closed).map_err(|error| error.message().clone())? {
        push.notify(PushKind::AskAnswer);
    }
    Ok(())
}

pub(super) fn session_update_events(
    published: &mut PublishedSessions,
    current: UpdateSnapshot,
    revision: &mut u64,
    now: i64,
) -> Vec<JsValue> {
    let mut events = Vec::new();
    let mut next = UpdateSnapshot::new();
    for (session_id, snapshot) in current {
        let previous = published.summaries.get(&session_id);
        let last_update = published.updated_at.get(&session_id).copied().unwrap_or(0);
        let throttled = now - last_update < SESSION_UPDATE_INTERVAL_MS;
        if let Some(previous) = previous.filter(|previous| previous.0 == snapshot.0 || throttled) {
            next.insert(session_id, previous.clone());
            continue;
        }
        events.push(next_revision_event(
            revision,
            "session_updated",
            "session",
            snapshot.1.clone(),
        ));
        published.updated_at.insert(session_id.clone(), now);
        next.insert(session_id, snapshot);
    }
    for session_id in published
        .summaries
        .keys()
        .filter(|session_id| !next.contains_key(*session_id))
    {
        events.push(next_revision_event(
            revision,
            "session_removed",
            "sessionId",
            JsValue::String(session_id.clone()),
        ));
        published.updated_at.shift_remove(session_id);
    }
    published.summaries = next;
    events
}

#[cfg(all(test, unix))]
mod session_update_tests {
    use super::*;

    fn session_snapshot(activity: &str) -> UpdateSnapshot {
        let session = pi_js_compat::js_json!({"sessionId":"live","agents":[{"id":"helper","activity":activity}]});
        snapshot_entries(
            vec![session.as_object().unwrap().clone()],
            "sessionId",
            &UpdateSnapshot::new(),
        )
    }

    #[test]
    fn publishes_latest_agent_activity_after_interval_and_removes_immediately() {
        let mut published = PublishedSessions::default();
        let mut revision = 0;
        let thinking = session_update_events(&mut published, session_snapshot("thinking"), &mut revision, 10_000);
        assert_eq!(
            thinking,
            vec![
                pi_js_compat::js_json!({"type":"session_updated","revision":1,"session":{"sessionId":"live","agents":[{"id":"helper","activity":"thinking"}]}})
            ]
        );
        let waiting = session_update_events(&mut published, session_snapshot("read"), &mut revision, 10_500);
        assert!(waiting.is_empty());
        assert_eq!(revision, 1);
        assert!(
            session_update_events(&mut published, session_snapshot("bash: sleep 4"), &mut revision, 11_999).is_empty()
        );
        let latest = session_update_events(&mut published, session_snapshot("bash: sleep 4"), &mut revision, 12_000);
        assert_eq!(
            latest,
            vec![
                pi_js_compat::js_json!({"type":"session_updated","revision":2,"session":{"sessionId":"live","agents":[{"id":"helper","activity":"bash: sleep 4"}]}})
            ]
        );
        assert!(
            session_update_events(&mut published, session_snapshot("bash: sleep 4"), &mut revision, 14_001).is_empty()
        );
        let removed = session_update_events(&mut published, UpdateSnapshot::new(), &mut revision, 14_002);
        assert_eq!(
            removed,
            vec![pi_js_compat::js_json!({"type":"session_removed","revision":3,"sessionId":"live"})]
        );
        let reappears = session_update_events(&mut published, session_snapshot("thinking"), &mut revision, 14_003);
        assert_eq!(reappears[0]["revision"], JsValue::Number(4.0));
    }
}

pub(super) fn question_update_events(
    previous: &UpdateSnapshot,
    current: &UpdateSnapshot,
    revision: &mut u64,
) -> Vec<JsValue> {
    let mut events = changed_update_events(previous, current, revision, "question_updated", "question");
    for (question_id, (_, question)) in previous {
        let pending = question
            .get("state")
            .and_then(JsValue::as_string)
            .is_some_and(|state| state == "pending");
        if current.contains_key(question_id) || !pending {
            continue;
        }
        let mut cancelled = question.clone();
        if let Some(cancelled) = cancelled.as_object_mut() {
            cancelled.insert("state".into(), JsValue::String("cancelled".into()));
            cancelled.insert("answerable".into(), JsValue::Bool(false));
        }
        events.push(next_revision_event(revision, "question_updated", "question", cancelled));
    }
    events
}

pub(super) fn changed_update_events(
    previous: &UpdateSnapshot,
    current: &UpdateSnapshot,
    revision: &mut u64,
    event_type: &str,
    value_key: &'static str,
) -> Vec<JsValue> {
    let mut events = Vec::new();
    for (id, (serialized, value)) in current {
        if previous.get(id).map(|(prior, _)| prior) != Some(serialized) {
            events.push(next_revision_event(revision, event_type, value_key, value.clone()));
        }
    }
    events
}

pub(super) fn next_revision_event(
    revision: &mut u64,
    event_type: &str,
    value_key: &'static str,
    value: JsValue,
) -> JsValue {
    *revision += 1;
    frame_object([
        ("type", JsValue::String(event_type.into())),
        ("revision", JsValue::Number(*revision as f64)),
        (value_key, value),
    ])
}

pub(super) fn collect_update_snapshots(
    workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    remote: &[JsValue],
    previous: &UpdateSnapshots,
) -> Result<(UpdateSnapshot, UpdateSnapshot, std::collections::HashSet<i64>), JsString> {
    let workers = workers.lock().expect("server worker map lock");
    let sessions = session_summaries(&workers).map_err(|error| error.message().clone())?;
    let worker_states = workers
        .values()
        .map(|worker| worker.lock().expect("worker state lock"))
        .collect::<Vec<_>>();
    let worker_views = worker_states
        .iter()
        .map(|worker| WorkerQuestionView::from(&**worker))
        .collect::<Vec<_>>();
    let QuestionPoll { questions, open_asks } =
        poll_questions(&worker_views, remote).map_err(|error| error.message().clone())?;
    Ok((
        snapshot_entries(sessions, "sessionId", &previous.sessions.summaries),
        snapshot_entries(questions, "questionId", &previous.questions),
        open_asks,
    ))
}

pub(super) async fn update_timer(state: Arc<ServerState>) {
    let first_tick = tokio::time::Instant::now() + UPDATE_INTERVAL;
    let mut interval = tokio::time::interval_at(first_tick, UPDATE_INTERVAL);
    // A publish runs on the thread that answers clients. When one takes longer than the
    // interval, catching up on missed ticks would run publishes back to back and starve
    // every request; wait a full interval after each publish instead.
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        crate::cli::server_stall_log::watch_call("update timer", || (state.publish_updates)());
    }
}
