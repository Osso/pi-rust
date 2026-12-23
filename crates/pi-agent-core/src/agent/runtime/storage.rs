//! Pending message queues, run handles and identity-tracked agent state storage.

use super::*;

struct PendingMessageBatch {
    identity: Arc<()>,
    messages: Vec<AgentMessage>,
    /// The caller already stored these messages in the transcript.
    recorded: bool,
}

pub(super) struct PendingMessageQueue {
    batches: Vec<PendingMessageBatch>,
    pub(super) mode: QueueMode,
}

impl PendingMessageQueue {
    pub(super) fn new(mode: QueueMode) -> Self {
        Self {
            batches: Vec::new(),
            mode,
        }
    }

    pub(super) fn enqueue(&mut self, message: AgentMessage) {
        self.batches.push(PendingMessageBatch {
            identity: Arc::new(()),
            messages: vec![message],
            recorded: false,
        });
    }

    /// Queues a message that the transcript already holds. It goes ahead of the messages that the
    /// transcript does not hold yet, so the model reads all of them in transcript order.
    pub(super) fn enqueue_recorded(&mut self, message: AgentMessage) {
        let batch = PendingMessageBatch {
            identity: Arc::new(()),
            messages: vec![message],
            recorded: true,
        };
        self.batches.insert(self.recorded_count(), batch);
    }

    fn recorded_count(&self) -> usize {
        self.batches.iter().take_while(|batch| batch.recorded).count()
    }

    pub(super) fn enqueue_batch(&mut self, messages: Vec<AgentMessage>) -> Option<Arc<()>> {
        if messages.is_empty() {
            return None;
        }
        let identity = Arc::new(());
        self.batches.push(PendingMessageBatch {
            identity: Arc::clone(&identity),
            messages,
            recorded: false,
        });
        Some(identity)
    }

    pub(super) fn has_items(&self) -> bool {
        !self.batches.is_empty()
    }

    /// `OneAtATime` limits the messages that are not recorded. Recorded ones all go at once: a reply
    /// between them would not be in transcript order.
    pub(super) fn drain(&mut self) -> Vec<AgentMessage> {
        let count = match self.mode {
            QueueMode::All => self.batches.len(),
            QueueMode::OneAtATime => self.batches.len().min(self.recorded_count() + 1),
        };
        self.batches.drain(..count).flat_map(|batch| batch.messages).collect()
    }

    pub(super) fn remove_batch(&mut self, identity: &Arc<()>) {
        self.batches.retain(|batch| !Arc::ptr_eq(&batch.identity, identity));
    }

    pub(super) fn clear(&mut self) -> Vec<AgentMessage> {
        std::mem::take(&mut self.batches)
            .into_iter()
            .flat_map(|batch| batch.messages)
            .collect()
    }
}

pub(super) struct RunHandle {
    done: Mutex<bool>,
    notify: Notify,
}

impl RunHandle {
    pub(super) fn new() -> Self {
        Self {
            done: Mutex::new(false),
            notify: Notify::new(),
        }
    }

    pub(super) fn finish(&self) {
        *self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.notify.notify_waiters();
    }

    pub(super) async fn wait(&self) {
        loop {
            if *self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                return;
            }
            let notified = self.notify.notified();
            if *self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                return;
            }
            notified.await;
        }
    }
}

pub(super) struct ActiveRun {
    pub(super) token: AbortController,
    pub(super) handle: Arc<RunHandle>,
}

/// Opaque carrier of a stored message’s reference identity.
#[derive(Debug, Clone)]
pub struct AgentMessageIdentity(Arc<()>);
impl AgentMessageIdentity {
    pub fn new() -> Self {
        Self(Arc::new(()))
    }
}
impl Default for AgentMessageIdentity {
    fn default() -> Self {
        Self::new()
    }
}
impl PartialEq for AgentMessageIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for AgentMessageIdentity {}

#[derive(Debug, Clone)]
pub struct AgentStateIdentity {
    pub(super) owner: Weak<AgentInner>,
    pub(super) model_generation: u64,
    pub(super) messages: Vec<AgentMessageIdentity>,
}
impl AgentStateIdentity {
    pub fn has_same_model(&self, other: &Self) -> bool {
        self.owner.ptr_eq(&other.owner) && self.model_generation == other.model_generation
    }
    pub fn message_tokens(&self) -> &[AgentMessageIdentity] {
        &self.messages
    }

    /// Refreshes only the message array snapshot; the captured model reference stays unchanged.
    pub fn refresh_message_references(&mut self, current: &Self) -> Result<(), AgentError> {
        if !self.owner.ptr_eq(&current.owner) {
            return Err(AgentError::new("Cannot refresh message references from another Agent"));
        }
        self.messages = current.messages.clone();
        Ok(())
    }
}

pub(super) struct AgentStorage {
    pub(super) state: AgentState,
    pub(super) model_generation: u64,
    pub(super) message_tokens: Vec<AgentMessageIdentity>,
    pub(super) block_open: bool,
    pub(super) interrupt_after_block: bool,
    pub(super) response_ended: bool,
    pub(super) pending_model_request_end: bool,
    pub(super) turn_open: bool,
}
impl AgentStorage {
    pub(super) fn new(state: AgentState) -> Self {
        let message_tokens = state
            .messages
            .iter()
            .map(|_| AgentMessageIdentity(Arc::new(())))
            .collect();
        Self {
            state,
            model_generation: 0,
            message_tokens,
            block_open: false,
            interrupt_after_block: false,
            response_ended: false,
            pending_model_request_end: false,
            turn_open: false,
        }
    }
    pub(super) fn append_message(&mut self, message: AgentMessage) -> AgentMessageIdentity {
        let token = AgentMessageIdentity(Arc::new(()));
        self.state.messages.push(message);
        self.message_tokens.push(token.clone());
        token
    }
    pub(super) fn replace_message(&mut self, identity: &AgentMessageIdentity, replacement: &AgentMessage) {
        if let Some(index) = self.message_tokens.iter().rposition(|token| token == identity) {
            self.state.messages[index] = replacement.clone();
        }
    }
    pub(super) fn replace_messages(&mut self, messages: Vec<AgentMessage>) {
        self.message_tokens = messages.iter().map(|_| AgentMessageIdentity(Arc::new(()))).collect();
        self.state.messages = messages;
    }
    pub(super) fn truncate_messages(&mut self, length: usize) {
        self.state.messages.truncate(length);
        self.message_tokens.truncate(length);
    }
}
impl std::ops::Deref for AgentStorage {
    type Target = AgentState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
impl std::ops::DerefMut for AgentStorage {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}
