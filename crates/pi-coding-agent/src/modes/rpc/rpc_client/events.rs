use super::*;

impl RpcClient {
    /// Waits until the agent settles after retries and queued work.
    pub async fn wait_for_idle(&self, timeout_ms: f64) -> Result<(), RpcClientError> {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let _subscription = self.subscribe_sender(sender);
        let outcome = tokio::time::timeout(event_timeout(timeout_ms), async {
            while let Some(event) = receiver.recv().await {
                if is_agent_settled(&event) {
                    return;
                }
            }
        })
        .await;
        outcome.map_err(|_| RpcClientError::IdleTimeout {
            stderr: self.inner.stderr(),
        })
    }

    /// Collects events until the agent becomes idle.
    pub async fn collect_events(&self, timeout_ms: f64) -> Result<Vec<JsValue>, RpcClientError> {
        self.start_collector(timeout_ms).finish().await
    }

    /// Sends a prompt and waits for completion, returning all events.
    pub async fn prompt_and_wait(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
        timeout_ms: f64,
    ) -> Result<Vec<JsValue>, RpcClientError> {
        let mut collector = self.start_collector(timeout_ms);
        if let Err(error) = self.prompt(message, images).await {
            collector.cancel().await;
            return Err(error);
        }
        collector.finish().await
    }

    fn start_collector(&self, timeout_ms: f64) -> EventCollector {
        let (sender, receiver) = mpsc::unbounded_channel();
        let subscription = self.subscribe_sender(sender);
        let deadline = tokio::time::Instant::now() + event_timeout(timeout_ms);
        let inner = Arc::clone(&self.inner);
        let (result_sender, result) = oneshot::channel();
        let task = tokio::spawn(async move {
            let result = collect_event_stream(receiver, deadline, &inner).await;
            drop(subscription);
            let _ = result_sender.send(result);
        });
        EventCollector {
            receiver: result,
            task: Some(task),
        }
    }

    fn subscribe_sender(&self, sender: mpsc::UnboundedSender<JsValue>) -> RpcEventSubscription {
        let inner = Arc::downgrade(&self.inner);
        self.register_listener(move |id| {
            Arc::new(move |event| {
                let _ = sender.send(event.clone());
                if is_agent_settled(event)
                    && let Some(inner) = inner.upgrade()
                {
                    inner
                        .sync
                        .lock()
                        .expect("sync state poisoned")
                        .listeners
                        .retain(|listener| listener.id != id);
                }
                Ok(())
            })
        })
    }
}

fn event_timeout(timeout_ms: f64) -> Duration {
    Duration::from_secs_f64(pi_js_compat::node_timers::normalize_timeout_delay(timeout_ms) / 1000.0)
}

struct EventCollector {
    receiver: oneshot::Receiver<Result<Vec<JsValue>, RpcClientError>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl EventCollector {
    async fn finish(mut self) -> Result<Vec<JsValue>, RpcClientError> {
        (&mut self.receiver)
            .await
            .expect("collector task must publish before it exits")
    }

    async fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for EventCollector {
    fn drop(&mut self) {
        // Explicit caller cancellation keeps the approved native SDK boundary.
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn collect_event_stream(
    mut receiver: mpsc::UnboundedReceiver<JsValue>,
    deadline: tokio::time::Instant,
    inner: &ClientInner,
) -> Result<Vec<JsValue>, RpcClientError> {
    let mut events = Vec::new();
    tokio::time::timeout_at(deadline, async {
        while let Some(event) = receiver.recv().await {
            let done = is_agent_settled(&event);
            events.push(event);
            if done {
                return;
            }
        }
    })
    .await
    .map_err(|_| RpcClientError::CollectTimeout { stderr: inner.stderr() })?;
    Ok(events)
}

fn is_agent_settled(event: &JsValue) -> bool {
    event.get("type").and_then(JsValue::as_string) == Some(&"agent_settled".into())
}
