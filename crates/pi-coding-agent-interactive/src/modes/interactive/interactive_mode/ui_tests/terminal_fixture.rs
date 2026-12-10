use super::*;

type TerminalLifecycleObserver = Rc<dyn Fn(&'static str) -> Result<(), CallbackError>>;

pub(in super::super) struct CaptureTerminal {
    pub(super) rows: usize,
    pub(super) columns: usize,
    pub(super) writes: Vec<JsString>,
    pub(super) titles: Vec<JsString>,
    pub(super) events: Vec<TerminalEvent>,
    pub(super) progress: Vec<bool>,
    pub(super) start_error: Option<TerminalRawModeError>,
    pub(super) lifecycle_observer: Option<TerminalLifecycleObserver>,
}

impl CaptureTerminal {
    pub(in super::super) fn send_input(&mut self, data: &str) {
        self.events.push(TerminalEvent::Input(JsString::from(data.to_owned())));
    }

    pub(super) fn send_read(&mut self, bytes: &[u8]) {
        use pi_tui::stdin_buffer::{StdinBuffer, StdinBufferEvent};

        let mut buffer = StdinBuffer::new();
        self.events
            .extend(buffer.process_bytes(bytes).into_iter().map(|event| match event {
                StdinBufferEvent::Data(sequence) => TerminalEvent::Input(sequence),
                StdinBufferEvent::Paste(_) => panic!("expected key input"),
            }));
        assert!(buffer.buffer().is_empty(), "expected complete key sequences");
    }

    pub(in super::super) fn output(&self) -> JsString {
        pi_tui::utils::strip_terminal_sequences(JsString::join(&self.writes, ""))
    }
}

impl Terminal for CaptureTerminal {
    fn start(&mut self) -> Result<(), CallbackError> {
        if let Some(observer) = &self.lifecycle_observer {
            observer("start")?;
        }
        match &self.start_error {
            Some(error) => Err(error.clone().into()),
            None => Ok(()),
        }
    }
    fn stop(&mut self) -> Result<(), CallbackError> {
        if let Some(observer) = &self.lifecycle_observer {
            observer("stop")?;
        }
        Ok(())
    }
    fn drain_input(&mut self, _max_ms: u64, _idle_ms: u64) {}
    fn write(&mut self, data: &JsString) {
        self.writes.push(data.clone());
    }
    fn columns(&self) -> usize {
        self.columns
    }
    fn rows(&self) -> usize {
        self.rows
    }
    fn kitty_protocol_active(&self) -> bool {
        false
    }
    fn move_by(&mut self, _lines: isize) {}
    fn hide_cursor(&mut self) {}
    fn show_cursor(&mut self) {}
    fn clear_line(&mut self) {}
    fn clear_from_cursor(&mut self) {}
    fn clear_screen(&mut self) {}
    fn set_title(&mut self, title: &JsString) {
        self.titles.push(title.clone());
    }
    fn set_progress(&mut self, active: bool) {
        self.progress.push(active);
    }
    fn poll_events(&mut self) -> Vec<TerminalEvent> {
        std::mem::take(&mut self.events)
    }
}

pub(super) fn completed_fixture_response(text: &str) -> pi_ai::providers::faux::FauxResponseStep {
    faux_assistant_message(
        vec![
            faux_text(text),
            pi_ai::providers::faux::faux_tool_call(
                "end_turn",
                pi_js_compat::js_json::JsObject::from_iter([("reason".into(), JsValue::String(text.into()))]),
                Some(format!("end-{text}")),
            ),
        ],
        Default::default(),
    )
    .into()
}
