use super::*;

impl InteractiveMode {
    pub(super) async fn shutdown(&self) {
        if self.is_shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        self.save_compaction_queue().await;
        self.clear_extension_widgets();
        self.close_response_complete_notification();
        self.theme_controller.borrow_mut().disable_auto_sync();
        self.ui.terminal().borrow_mut().drain_input(1000, 50);
        self.stop()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        self.runtime
            .clone()
            .dispose()
            .await
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        let resume_command = {
            let session = self.session();
            let manager = session.session_manager();
            format_resume_command(&manager).unwrap_or_else(|error| error.raise_uncaught())
        };
        if let Some(resume_command) = resume_command {
            use std::io::Write;
            let hint = crate::utils::chalk::Chalk::stdout().dim("To resume this session:");
            let _ =
                std::io::stdout().write_all(encode_node_utf8(&js_format!("{} {}\n", hint, resume_command)).as_bytes());
        }
    }

    /// `registerSignalHandlers`: SIGTERM performs the graceful shutdown,
    /// SIGHUP restarts the process unless the terminal has hung up, which exits 129. Both kill
    /// tracked detached children first.
    /// The `uncaughtException` listener becomes the process crash handler; the
    /// stdin/stdout/stderr `error` listeners are `handle_terminal_errors`.
    pub(super) fn register_signal_handlers(self: &Rc<Self>) {
        self.unregister_signal_handlers();
        let handlers = spawn_signal_handlers(self);
        *self.signal_handlers.borrow_mut() = handlers;
        let shutting_down = Arc::clone(&self.is_shutting_down);
        let handlers: Vec<_> = self
            .signal_handlers
            .borrow()
            .iter()
            .map(tokio::task::JoinHandle::abort_handle)
            .collect();
        let restore = self.ui.terminal().borrow().crash_restore();
        set_process_crash_handler(Some(Arc::new(move |payload| {
            Self::uncaught_crash(payload, &shutting_down, &handlers, restore.as_ref());
        })));
    }

    pub(super) fn unregister_signal_handlers(&self) {
        for handler in self.signal_handlers.borrow_mut().drain(..) {
            handler.abort();
        }
        set_process_crash_handler(None);
    }

    /// `emergencyTerminalExit`.
    pub(super) fn emergency_terminal_exit(&self) -> ! {
        self.is_shutting_down.store(true, Ordering::SeqCst);
        self.unregister_signal_handlers();
        kill_tracked_detached_children();
        crate::utils::shell::cancel_tracked_foreground_jobs();
        self.remove_external_editor_draft();
        // The terminal is gone. Do not run normal shutdown because TUI and
        // extension cleanup can write restore sequences and re-trigger EIO.
        std::process::exit(129)
    }

    /// `uncaughtCrash`: last-resort handler for uncaught exceptions. Unlike
    /// `emergency_terminal_exit` the terminal is still alive, so `ui.stop()`
    /// restores cooked mode, the cursor, and the keyboard protocols.
    pub(super) fn uncaught_crash(
        payload: &(dyn Any + Send),
        shutting_down: &AtomicBool,
        handlers: &[tokio::task::AbortHandle],
        restore: Option<&pi_tui::terminal::TerminalRestore>,
    ) -> ! {
        let dead_terminal = payload_is_dead_terminal_error(payload);
        let action = crash_action(dead_terminal, shutting_down.swap(true, Ordering::SeqCst));
        if action == CrashAction::ExitOne {
            std::process::exit(1);
        }
        if action == CrashAction::EmergencyExit {
            Self::unregister_crash_handlers(handlers);
            kill_tracked_detached_children();
            crate::utils::shell::cancel_tracked_foreground_jobs();
            std::process::exit(129);
        }
        swallow_panics(|| Self::unregister_crash_handlers(handlers));
        swallow_panics(kill_tracked_detached_children);
        if let Some(restore) = restore {
            swallow_panics(|| {
                restore.restore_then(|_result| {
                    // Report the original error even if stopping the UI fails.
                    Self::report_uncaught_and_exit(payload);
                })
            });
        }
        Self::report_uncaught_and_exit(payload)
    }

    pub(super) fn unregister_crash_handlers(handlers: &[tokio::task::AbortHandle]) {
        set_process_crash_handler(None);
        for handler in handlers {
            handler.abort();
        }
    }

    pub(super) fn report_uncaught_and_exit(payload: &(dyn Any + Send)) -> ! {
        eprintln!("pi exiting due to uncaughtException:");
        eprintln!("{}", encode_node_utf8(&format_uncaught(payload)));
        std::process::exit(1)
    }

    /// `terminalErrorHandler`: the stdin/stdout/stderr `error` listener.
    pub(super) fn terminal_error_handler(&self, failure: &pi_tui::terminal::TerminalIoError) {
        match terminal_error_action(&failure.error) {
            TerminalErrorAction::EmergencyExit => self.emergency_terminal_exit(),
            TerminalErrorAction::Ignore => {}
            TerminalErrorAction::Rethrow => throw_uncaught(ERROR, terminal_error_message(failure)),
        }
    }

    /// Delivers the terminal's queued I/O failures to `terminal_error_handler`
    /// (Node emits them as stream `error` events).
    pub(super) fn handle_terminal_errors(&self) {
        let errors = self.ui.terminal().borrow_mut().take_errors();
        for failure in &errors {
            self.terminal_error_handler(failure);
        }
    }

    #[cfg(unix)]
    pub(super) async fn shutdown_from_signal(&self) {
        if self.is_shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        self.save_compaction_queue().await;
        self.remove_external_editor_draft();
        self.runtime
            .clone()
            .dispose()
            .await
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        self.theme_controller.borrow_mut().disable_auto_sync();
        self.ui.terminal().borrow_mut().drain_input(1000, 50);
        self.stop()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        std::process::exit(0);
    }

    #[cfg(unix)]
    pub(super) async fn restart_from_signal(&self) {
        self.save_compaction_queue().await;
        self.remove_external_editor_draft();
        self.theme_controller.borrow_mut().disable_auto_sync();
        let notice = JsString::from("Pi restarted on SIGHUP. Continue the session.");
        let result = self.runtime.clone().restart(Some(&notice), true).await;
        // `void this.restartProcess(...)`: a rejection is an uncaught exception.
        if let Err(error) = result {
            crate::utils::uncaught::throw_callback_uncaught(error);
        }
    }
}
