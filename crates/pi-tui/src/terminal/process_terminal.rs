//! `ProcessTerminal`: the real terminal over stdin/stdout.

use super::*;

mod keyboard_negotiation;

/// Real terminal over stdin/stdout.
pub struct ProcessTerminal {
    output: Box<dyn Write>,
    crash_restore: TerminalRestore,
    was_raw: Option<Termios>,
    input_handler: Option<Receiver<Vec<u8>>>,
    read_errors: Option<Receiver<std::io::Error>>,
    pending_errors: Vec<TerminalIoError>,
    /// Closing it stops the reader thread.
    reader_stop: Option<std::io::PipeWriter>,
    input_signal: Arc<tokio::sync::Notify>,
    reader_thread: Option<std::thread::JoinHandle<()>>,
    kitty_protocol_active: bool,
    modify_other_keys_active: bool,
    keyboard_protocol_pushed: bool,
    keyboard_protocol_negotiation_buffer: JsString,
    keyboard_protocol_flush_deadline: Option<Instant>,
    stdin_buffer: Option<StdinBuffer>,
    stdin_utf8_buffer: Vec<u8>,
    pending_events: Vec<TerminalEvent>,
    last_size: Option<(u16, u16)>,
    #[cfg(unix)]
    resize_signal: Option<ResizeSignalListener>,
    progress_active: bool,
    progress_last_keepalive: Instant,
    clock_now: Instant,
    write_log_path: Option<PathBuf>,
}

impl ProcessTerminal {
    pub fn new() -> Self {
        Self::with_output(Box::new(std::io::stdout()))
    }

    /// Construct a terminal with a caller-supplied output sink (tests, embeddings).
    pub fn with_output(output: Box<dyn Write>) -> Self {
        Self {
            output,
            crash_restore: TerminalRestore::default(),
            was_raw: None,
            input_handler: None,
            read_errors: None,
            pending_errors: Vec::new(),
            reader_stop: None,
            input_signal: Arc::default(),
            reader_thread: None,
            kitty_protocol_active: false,
            modify_other_keys_active: false,
            keyboard_protocol_pushed: false,
            keyboard_protocol_negotiation_buffer: JsString::default(),
            keyboard_protocol_flush_deadline: None,
            stdin_buffer: None,
            stdin_utf8_buffer: Vec::new(),
            pending_events: Vec::new(),
            last_size: None,
            #[cfg(unix)]
            resize_signal: None,
            progress_active: false,
            progress_last_keepalive: Instant::now(),
            clock_now: Instant::now(),
            write_log_path: write_log_path(),
        }
    }

    fn publish_terminal_restore(&self) {
        let mut state = self
            .crash_restore
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.termios = self.was_raw.clone();
        state.terminal_bytes = self.stop_sequences().into();
    }

    fn stop_sequences(&self) -> String {
        let progress = if self.progress_active {
            TERMINAL_PROGRESS_CLEAR_SEQUENCE
        } else {
            ""
        };
        let kitty = if self.keyboard_protocol_pushed || self.kitty_protocol_active {
            "\x1b[<u"
        } else {
            ""
        };
        let modify = if self.modify_other_keys_active {
            "\x1b[>4;0m"
        } else {
            ""
        };
        format!("{progress}{BRACKETED_PASTE_DISABLE}{kitty}{modify}")
    }

    pub fn modify_other_keys_active(&self) -> bool {
        self.modify_other_keys_active
    }

    /// Feed raw input through the same path as the stdin reader thread.
    ///
    /// Public so tests and embedders can drive the terminal without a real TTY.
    pub fn feed_stdin(&mut self, data: impl Into<JsString>) {
        self.feed_stdin_at(data, Instant::now());
    }

    /// Process buffered input/timers as of `now`.
    pub fn poll_at(&mut self, now: Instant) -> Vec<TerminalEvent> {
        self.clock_now = now;
        self.flush_keyboard_protocol_buffer_if_due(now);
        if let Some(buffer) = self.stdin_buffer.as_mut() {
            let events = buffer.poll(now);
            self.dispatch_stdin_events(events);
        }
        std::mem::take(&mut self.pending_events)
    }

    /// Begin Kitty keyboard protocol negotiation without starting raw mode.
    pub fn begin_keyboard_protocol_negotiation(&mut self) {
        self.query_and_enable_kitty_protocol();
    }

    /// Feed input with an explicit clock, for deterministic timer tests.
    pub fn feed_stdin_at(&mut self, data: impl Into<JsString>, now: Instant) {
        self.clock_now = now;
        if let Some(buffer) = self.stdin_buffer.as_mut() {
            let events = buffer.process(data);
            self.dispatch_stdin_events(events);
        }
        let events = self.poll_at(now);
        self.pending_events.extend(events);
    }

    fn query_and_enable_kitty_protocol(&mut self) {
        self.setup_stdin_buffer();
        self.keyboard_protocol_pushed = true;
        self.clear_keyboard_protocol_negotiation_buffer();
        let query = kitty_keyboard_protocol_query();
        self.publish_terminal_restore();
        self.write(&query);
    }

    fn setup_stdin_buffer(&mut self) {
        self.stdin_buffer = Some(StdinBuffer::with_options(StdinBufferOptions {
            timeout: Duration::from_millis(10),
        }));
    }

    fn dispatch_stdin_events(&mut self, events: Vec<StdinBufferEvent>) {
        for event in events {
            match event {
                StdinBufferEvent::Data(sequence) => self.handle_data_sequence(&sequence),
                StdinBufferEvent::Paste(content) => {
                    self.forward_input_sequence(&(JsString::from("\x1b[200~") + content + "\x1b[201~"));
                }
            }
        }
    }

    #[cfg(unix)]
    fn start_stdin_reader(&mut self) -> std::io::Result<()> {
        let (sender, receiver) = channel::<Vec<u8>>();
        let (error_sender, error_receiver) = channel::<std::io::Error>();
        let (thread_stop, stop) = std::io::pipe()?;
        let input_signal = Arc::clone(&self.input_signal);
        self.reader_thread = Some(std::thread::spawn(move || {
            read_stdin_chunks(sender, error_sender, &thread_stop, &input_signal);
        }));
        self.input_handler = Some(receiver);
        self.read_errors = Some(error_receiver);
        self.reader_stop = Some(stop);
        Ok(())
    }

    fn collect_read_errors(&mut self) {
        let Some(receiver) = self.read_errors.as_ref() else {
            return;
        };
        for error in receiver.try_iter() {
            self.pending_errors.push(TerminalIoError { syscall: "read", error });
        }
    }

    fn drain_stdin_channel(&mut self) -> bool {
        let Some(receiver) = self.input_handler.as_ref() else {
            return false;
        };
        let chunks: Vec<Vec<u8>> = receiver.try_iter().collect();
        let received = !chunks.is_empty();
        for chunk in chunks {
            let text = decode_stdin_chunk(&mut self.stdin_utf8_buffer, &chunk);
            if text.is_empty() {
                continue;
            }
            if let Some(buffer) = self.stdin_buffer.as_mut() {
                let events = buffer.process(&text);
                self.dispatch_stdin_events(events);
            }
        }
        received
    }

    fn append_write_log(&self, data: &str) {
        let Some(path) = self.write_log_path.as_deref() else {
            return;
        };
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(data.as_bytes());
        }
    }

    fn refresh_progress_keepalive(&mut self) {
        if !self.progress_active {
            return;
        }
        if self.progress_last_keepalive.elapsed() >= TERMINAL_PROGRESS_KEEPALIVE {
            self.progress_last_keepalive = Instant::now();
            self.write(TERMINAL_PROGRESS_ACTIVE_SEQUENCE);
        }
    }

    fn check_resize(&mut self) {
        let size = terminal_size();
        let changed = size != self.last_size;
        if changed {
            self.last_size = size;
        }
        if changed && size.is_some() {
            self.pending_events.push(TerminalEvent::Resize);
        }
        #[cfg(unix)]
        if let Some(listener) = &self.resize_signal {
            for _ in 0..listener.take_pending() {
                self.pending_events.push(TerminalEvent::Resize);
            }
        }
    }
}

impl Default for ProcessTerminal {
    fn default() -> Self {
        Self::new()
    }
}

enum KeyboardProtocolRead {
    None,
    Pending,
    Sequence(Option<KeyboardProtocolNegotiationSequence>),
}

impl Terminal for ProcessTerminal {
    #[cfg(unix)]
    fn start(&mut self) -> Result<(), CallbackError> {
        let resize_signal = Some(
            ResizeSignalListener::start(Arc::clone(&self.input_signal)).map_err(|error| {
                CallbackError::from_error("Failed to listen for terminal resize signals".into(), error)
            })?,
        );
        self.was_raw = if rustix::termios::isatty(std::io::stdin()) {
            Some(open_stdin_raw()?)
        } else {
            None
        };
        self.publish_terminal_restore();
        self.write(BRACKETED_PASTE_ENABLE);
        self.last_size = terminal_size();
        self.resize_signal = resize_signal;
        self.pending_events.push(TerminalEvent::Resize);
        self.start_stdin_reader()
            .map_err(|error| CallbackError::from_error("Failed to start the terminal input reader".into(), error))?;
        self.query_and_enable_kitty_protocol();
        Ok(())
    }

    /// Interactive terminal mode needs Unix termios; non-Unix builds serve headless workers only.
    #[cfg(not(unix))]
    fn start(&mut self) -> Result<(), CallbackError> {
        let cause = format!("interactive terminal mode is not supported on {}", std::env::consts::OS);
        Err(TerminalRawModeError::new(true, cause).into())
    }

    fn crash_restore(&self) -> Option<TerminalRestore> {
        Some(self.crash_restore.clone())
    }

    fn stop(&mut self) -> Result<(), CallbackError> {
        self.write(self.stop_sequences());
        #[cfg(unix)]
        {
            self.resize_signal = None;
        }
        self.progress_active = false;
        self.clear_keyboard_protocol_negotiation_buffer();
        self.keyboard_protocol_pushed = false;
        self.kitty_protocol_active = false;
        crate::keys::set_kitty_protocol_active(false);
        self.modify_other_keys_active = false;
        if let Some(buffer) = self.stdin_buffer.as_mut() {
            buffer.destroy();
        }
        self.stdin_buffer = None;
        self.stdin_utf8_buffer.clear();
        self.reader_stop = None;
        if let Some(thread) = self.reader_thread.take() {
            thread.join().expect("stdin reader must stop before restart");
        }
        self.input_handler = None;
        self.read_errors = None;
        if let Some(termios) = self.was_raw.take() {
            restore_stdin_mode(&termios)?;
        }
        self.publish_terminal_restore();
        Ok(())
    }

    fn drain_input(&mut self, max_ms: u64, idle_ms: u64) {
        let should_disable_kitty = self.keyboard_protocol_pushed || self.kitty_protocol_active;
        self.clear_keyboard_protocol_negotiation_buffer();
        if should_disable_kitty {
            self.write("\x1b[<u");
            self.keyboard_protocol_pushed = false;
            self.kitty_protocol_active = false;
            crate::keys::set_kitty_protocol_active(false);
        }
        self.disable_modify_other_keys();
        self.publish_terminal_restore();

        let end = Instant::now() + Duration::from_millis(max_ms);
        let idle = Duration::from_millis(idle_ms);
        let mut last_data = Instant::now();
        loop {
            let now = Instant::now();
            if now >= end {
                break;
            }
            if self.drain_stdin_channel() {
                last_data = now;
            }
            self.poll_at(now);
            if now.duration_since(last_data) >= idle {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn write(&mut self, data: &JsString) {
        ProcessTerminal::write(self, data);
    }

    fn columns(&self) -> usize {
        resolve_columns(terminal_size().map(|(columns, _)| columns), environment("COLUMNS"))
    }

    fn rows(&self) -> usize {
        resolve_rows(terminal_size().map(|(_, rows)| rows), environment("LINES"))
    }

    fn kitty_protocol_active(&self) -> bool {
        self.kitty_protocol_active
    }

    fn move_by(&mut self, lines: isize) {
        if lines > 0 {
            let sequence = format!("\x1b[{lines}B");
            self.write(&sequence);
        } else if lines < 0 {
            let sequence = format!("\x1b[{}A", -lines);
            self.write(&sequence);
        }
    }

    fn hide_cursor(&mut self) {
        self.write("\x1b[?25l");
    }

    fn show_cursor(&mut self) {
        self.write("\x1b[?25h");
    }

    fn clear_line(&mut self) {
        self.write("\x1b[K");
    }

    fn clear_from_cursor(&mut self) {
        self.write("\x1b[J");
    }

    fn clear_screen(&mut self) {
        self.write("\x1b[2J\x1b[H");
    }

    fn set_title(&mut self, title: &JsString) {
        self.write(JsString::from("\x1b]0;") + title + "\x07");
    }

    fn set_progress(&mut self, active: bool) {
        if active {
            self.write(TERMINAL_PROGRESS_ACTIVE_SEQUENCE);
            self.progress_active = true;
            self.progress_last_keepalive = Instant::now();
        } else {
            self.progress_active = false;
            self.write(TERMINAL_PROGRESS_CLEAR_SEQUENCE);
        }
        self.publish_terminal_restore();
    }

    fn input_signal(&self) -> Option<Arc<tokio::sync::Notify>> {
        Some(Arc::clone(&self.input_signal))
    }

    fn poll_events(&mut self) -> Vec<TerminalEvent> {
        self.drain_stdin_channel();
        self.collect_read_errors();
        let now = Instant::now();
        let mut events = self.poll_at(now);
        self.check_resize();
        self.refresh_progress_keepalive();
        events.append(&mut self.pending_events);
        events
    }

    fn take_errors(&mut self) -> Vec<TerminalIoError> {
        std::mem::take(&mut self.pending_errors)
    }
}

impl ProcessTerminal {
    pub fn write(&mut self, data: impl Into<JsString>) {
        let data = encode_node_utf8(&data.into());
        let recovery = self.crash_restore.clone();
        let _writing = recovery.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(error) = self.output.write_all(data.as_bytes()) {
            self.pending_errors.push(TerminalIoError {
                syscall: "write",
                error,
            });
        }
        if let Err(error) = self.output.flush() {
            self.pending_errors.push(TerminalIoError {
                syscall: "write",
                error,
            });
        }
        self.append_write_log(&data);
    }
}
