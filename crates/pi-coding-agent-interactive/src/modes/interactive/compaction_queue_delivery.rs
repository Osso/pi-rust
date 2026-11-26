use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) type DeliveryFuture<'a, E> = Pin<Box<dyn Future<Output = Result<(), E>> + 'a>>;
pub(crate) type PromptFuture<E> = Pin<Box<dyn Future<Output = Result<(), E>> + 'static>>;
pub(crate) type PromptPreflightCallback = Arc<dyn Fn(bool) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompactionQueueDeliveryError {
    PreflightChannelClosed,
}

async fn report_prompt_completion<E>(
    prompt_future: PromptFuture<E>,
    prompt_accepted: Arc<AtomicBool>,
    completion_sender: tokio::sync::watch::Sender<Option<bool>>,
    on_prompt_error: Rc<dyn Fn(E, bool)>,
) where
    E: 'static,
{
    match prompt_future.await {
        Ok(()) if !prompt_accepted.load(Ordering::SeqCst) => {
            completion_sender.send_replace(Some(true));
        }
        Err(error) => {
            let accepted = prompt_accepted.load(Ordering::SeqCst);
            on_prompt_error(error, accepted);
            if !accepted {
                completion_sender.send_replace(Some(false));
            }
        }
        Ok(()) => {}
    }
}

fn start_prompt_task<T, E>(
    message: &T,
    prompt: &mut impl FnMut(T, PromptPreflightCallback) -> PromptFuture<E>,
    on_prompt_error: Rc<dyn Fn(E, bool)>,
) -> tokio::sync::watch::Receiver<Option<bool>>
where
    T: Clone,
    E: 'static,
{
    let (preflight_sender, preflight_receiver) = tokio::sync::watch::channel(None);
    let prompt_accepted = Arc::new(AtomicBool::new(false));
    let callback_accepted = prompt_accepted.clone();
    let callback_sender = preflight_sender.clone();
    let preflight_callback: PromptPreflightCallback = Arc::new(move |accepted| {
        callback_accepted.store(accepted, Ordering::SeqCst);
        callback_sender.send_replace(Some(accepted));
    });
    let prompt_future = prompt(message.clone(), preflight_callback);

    tokio::task::spawn_local(report_prompt_completion(
        prompt_future,
        prompt_accepted,
        preflight_sender,
        on_prompt_error,
    ));

    preflight_receiver
}

async fn wait_for_prompt_preflight(
    mut receiver: tokio::sync::watch::Receiver<Option<bool>>,
) -> Result<bool, CompactionQueueDeliveryError> {
    if receiver.borrow().is_none() {
        receiver
            .changed()
            .await
            .map_err(|_| CompactionQueueDeliveryError::PreflightChannelClosed)?;
    }
    receiver
        .borrow_and_update()
        .as_ref()
        .copied()
        .ok_or(CompactionQueueDeliveryError::PreflightChannelClosed)
}

async fn deliver_one<'a, T, E>(
    message: T,
    deliver: &mut impl FnMut(T) -> DeliveryFuture<'a, E>,
    on_delivery_error: &Rc<dyn Fn(E)>,
) {
    if let Err(error) = deliver(message).await {
        on_delivery_error(error);
    }
}

async fn deliver_remaining<'a, T, E>(
    messages: &[T],
    deliver: &mut impl FnMut(T) -> DeliveryFuture<'a, E>,
    on_delivery_error: &Rc<dyn Fn(E)>,
) where
    T: Clone,
{
    for message in messages {
        deliver_one(message.clone(), deliver, on_delivery_error).await;
    }
}

pub(crate) async fn deliver_compaction_queue_prompts<'a, T, E>(
    messages: &'a [T],
    is_extension_command: impl Fn(&T) -> bool,
    mut deliver: impl FnMut(T) -> DeliveryFuture<'a, E>,
    mut prompt: impl FnMut(T, PromptPreflightCallback) -> PromptFuture<E>,
    on_prompt_error: Rc<dyn Fn(E, bool)>,
    on_delivery_error: Rc<dyn Fn(E)>,
) -> Result<(), CompactionQueueDeliveryError>
where
    T: Clone + 'static,
    E: 'static,
{
    for (index, message) in messages.iter().enumerate() {
        if is_extension_command(message) {
            deliver_one(message.clone(), &mut deliver, &on_delivery_error).await;
            continue;
        }

        let receiver = start_prompt_task(message, &mut prompt, on_prompt_error.clone());
        if wait_for_prompt_preflight(receiver).await? {
            deliver_remaining(&messages[index + 1..], &mut deliver, &on_delivery_error).await;
            return Ok(());
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::deliver_compaction_queue_prompts;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[derive(Clone)]
    struct Message {
        text: &'static str,
        extension: bool,
        accepted: bool,
    }

    #[tokio::test(flavor = "current_thread")]
    async fn rejected_prompts_and_failed_deliveries_do_not_drop_later_messages() {
        let messages = vec![
            Message {
                text: "rejected",
                extension: false,
                accepted: false,
            },
            Message {
                text: "/first",
                extension: true,
                accepted: false,
            },
            Message {
                text: "accepted",
                extension: false,
                accepted: true,
            },
            Message {
                text: "/last",
                extension: true,
                accepted: false,
            },
        ];
        let delivered = Rc::new(RefCell::new(Vec::new()));
        let prompts = Rc::new(RefCell::new(Vec::new()));
        let errors = Rc::new(RefCell::new(Vec::new()));
        let prompt_calls = prompts.clone();
        let prompt_errors = errors.clone();
        let delivery_errors = errors.clone();

        tokio::task::LocalSet::new()
            .run_until(async {
                deliver_compaction_queue_prompts(
                    &messages,
                    |message| message.extension,
                    {
                        let delivered = delivered.clone();
                        move |message| {
                            let delivered = delivered.clone();
                            Box::pin(async move {
                                delivered.borrow_mut().push(message.text);
                                if message.text == "/first" {
                                    Err("first delivery failed".to_owned())
                                } else {
                                    Ok(())
                                }
                            })
                        }
                    },
                    move |message, _preflight| {
                        prompt_calls.borrow_mut().push(message.text);
                        Box::pin(async move {
                            if message.accepted {
                                Ok(())
                            } else {
                                Err("prompt rejected".to_owned())
                            }
                        })
                    },
                    Rc::new(move |error, accepted| {
                        prompt_errors.borrow_mut().push(format!("{error}; accepted={accepted}"));
                    }),
                    Rc::new(move |error| delivery_errors.borrow_mut().push(error)),
                )
                .await
                .expect("each prompt reports its preflight result");
            })
            .await;

        assert_eq!(*prompts.borrow(), vec!["rejected", "accepted"]);
        assert_eq!(*delivered.borrow(), vec!["/first", "/last"]);
        assert_eq!(
            *errors.borrow(),
            vec!["prompt rejected; accepted=false", "first delivery failed"]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn accepted_prompt_failure_is_reported_after_following_messages_are_delivered() {
        let messages = vec![Message {
            text: "accepted",
            extension: false,
            accepted: true,
        }];
        let (finish_sender, finish_receiver) = tokio::sync::watch::channel(false);
        let (error_sender, mut error_receiver) = tokio::sync::watch::channel(None);
        let delivery_failed = Rc::new(Cell::new(false));
        let delivery_failure = delivery_failed.clone();
        let local = tokio::task::LocalSet::new();

        local
            .run_until(async {
                deliver_compaction_queue_prompts(
                    &messages,
                    |message| message.extension,
                    |_| Box::pin(async { Ok::<(), String>(()) }),
                    move |_message, preflight| {
                        let mut finish_receiver = finish_receiver.clone();
                        Box::pin(async move {
                            preflight(true);
                            finish_receiver.changed().await.map_err(|error| error.to_string())?;
                            Err("accepted prompt failed later".to_owned())
                        })
                    },
                    Rc::new(move |error, accepted| {
                        error_sender.send_replace(Some((error, accepted)));
                    }),
                    Rc::new(move |_| delivery_failure.set(true)),
                )
                .await
                .expect("the prompt must report its preflight result");
            })
            .await;

        finish_sender.send_replace(true);
        local
            .run_until(async {
                error_receiver
                    .changed()
                    .await
                    .expect("the accepted prompt task must report its later failure");
            })
            .await;
        assert_eq!(
            error_receiver.borrow_and_update().as_ref(),
            Some(&("accepted prompt failed later".to_owned(), true))
        );
        assert!(!delivery_failed.get());
    }
}
