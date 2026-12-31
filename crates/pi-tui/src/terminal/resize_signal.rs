//! Unix SIGWINCH listener that reports terminal resizes to `ProcessTerminal`.

use super::*;

#[cfg(unix)]
pub(super) struct ResizeSignalListener {
    events: Receiver<()>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl ResizeSignalListener {
    pub(super) fn start(input_signal: Arc<tokio::sync::Notify>) -> std::io::Result<Self> {
        let (event_sender, events) = channel();
        let (stop_sender, stop_receiver) = tokio::sync::oneshot::channel();
        let (ready_sender, ready_receiver) = std::sync::mpsc::sync_channel(1);
        let thread = spawn_resize_signal_listener(event_sender, input_signal, stop_receiver, ready_sender)?;
        let registration = ready_receiver.recv().unwrap_or_else(|error| Err(error.to_string()));
        if let Err(error) = registration {
            let _ = stop_sender.send(());
            let _ = thread.join();
            return Err(std::io::Error::other(error));
        }
        Ok(Self {
            events,
            stop: Some(stop_sender),
            thread: Some(thread),
        })
    }

    pub(super) fn take_pending(&self) -> usize {
        self.events.try_iter().count()
    }
}

#[cfg(unix)]
fn spawn_resize_signal_listener(
    event_sender: std::sync::mpsc::Sender<()>,
    input_signal: Arc<tokio::sync::Notify>,
    stop_receiver: tokio::sync::oneshot::Receiver<()>,
    ready_sender: std::sync::mpsc::SyncSender<Result<(), String>>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("pi-tui-resize-signal".to_owned())
        .spawn(move || run_resize_signal_listener(event_sender, &input_signal, stop_receiver, ready_sender))
}

#[cfg(unix)]
fn run_resize_signal_listener(
    event_sender: std::sync::mpsc::Sender<()>,
    input_signal: &tokio::sync::Notify,
    stop_receiver: tokio::sync::oneshot::Receiver<()>,
    ready_sender: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready_sender.send(Err(error.to_string()));
            return;
        }
    };
    runtime.block_on(listen_for_resize_signal(
        event_sender,
        input_signal,
        stop_receiver,
        ready_sender,
    ));
}

#[cfg(unix)]
async fn listen_for_resize_signal(
    event_sender: std::sync::mpsc::Sender<()>,
    input_signal: &tokio::sync::Notify,
    mut stop_receiver: tokio::sync::oneshot::Receiver<()>,
    ready_sender: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    let mut signals = match signal(SignalKind::window_change()) {
        Ok(signals) => signals,
        Err(error) => {
            let _ = ready_sender.send(Err(error.to_string()));
            return;
        }
    };
    if ready_sender.send(Ok(())).is_err() {
        return;
    }
    loop {
        tokio::select! {
            _ = &mut stop_receiver => break,
            received = signals.recv() => {
                if received.is_none() || event_sender.send(()).is_err() {
                    break;
                }
                input_signal.notify_one();
            }
        }
    }
}

#[cfg(unix)]
impl Drop for ResizeSignalListener {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().expect("resize signal listener must stop");
        }
    }
}
