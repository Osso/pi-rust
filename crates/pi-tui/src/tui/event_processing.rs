use super::*;

impl TuiBase {
    /// Drain queued terminal events and dispatch them to listeners/components.
    pub fn process_events(&self) {
        self.process_events_with(|| true);
    }

    /// Apply caller actions after each dispatch, once the component borrow has ended.
    /// A false return stops dispatch of the remaining events when the caller closes its UI.
    pub fn process_events_with(&self, mut after_event: impl FnMut() -> bool) {
        for event in self.poll_terminal_events() {
            self.dispatch_terminal_event(event);
            if !after_event() {
                break;
            }
        }
        self.settle_terminal_queries();
    }

    /// The same per-event boundary for callers whose UI actions require async work.
    pub async fn process_events_with_async(&self, mut after_event: impl AsyncFnMut() -> bool) {
        for event in self.poll_terminal_events() {
            self.dispatch_terminal_event(event);
            if !after_event().await {
                break;
            }
        }
        self.settle_terminal_queries();
    }

    pub(super) fn poll_terminal_events(&self) -> Vec<TerminalEvent> {
        self.inner.terminal.borrow_mut().poll_events()
    }

    pub(super) fn dispatch_terminal_event(&self, event: TerminalEvent) {
        match event {
            TerminalEvent::Input(data) => self.handle_terminal_input(&data),
            TerminalEvent::Resize => {
                if let Some(renderer) = self.renderer() {
                    renderer.mark_viewport_repaint_if_same_size();
                }
                self.request_render(false);
            }
        }
    }

    /// Run all pending renders (the deterministic replacement for nextTick timers).
    pub fn flush_pending(&self) -> Result<(), CallbackError> {
        self.process_events();
        self.flush_pending_renders()
    }

    /// Run pending renders without polling for more terminal input.
    pub fn flush_pending_renders(&self) -> Result<(), CallbackError> {
        loop {
            if self.inner.immediate_render_scheduled.get() {
                self.inner.immediate_render_scheduled.set(false);
                if !self.inner.stopped.get() && self.inner.render_requested.get() {
                    self.cancel_render_timer();
                    self.render_pending_state()?;
                }
            } else if self.inner.render_timer_scheduled.get() {
                self.inner.render_timer_scheduled.set(false);
                self.render_pending_state()?;
                if self.inner.render_requested.get() {
                    self.schedule_render();
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn settle_terminal_queries(&self) {
        let now = Instant::now();
        for query in self.inner.pending_osc11_queries.borrow().iter() {
            let mut query = query.borrow_mut();
            if !query.settled && now >= query.deadline {
                query.settled = true;
                query.result = Some(None);
            }
        }
        let now = Instant::now();
        let expired: Vec<Rc<RefCell<ColorSchemeQueryState>>> = {
            let mut queries = self.inner.pending_color_scheme_queries.borrow_mut();
            let mut expired = Vec::new();
            let mut index = 0;
            while index < queries.len() {
                let is_expired = {
                    let query = queries[index].borrow();
                    !query.settled && now >= query.deadline
                };
                if is_expired {
                    expired.push(queries.remove(index));
                } else {
                    index += 1;
                }
            }
            expired
        };
        for query in expired {
            let listener_id = {
                let mut query = query.borrow_mut();
                query.settled = true;
                query.listener_id.take()
            };
            if let Some(listener_id) = listener_id {
                self.remove_terminal_color_scheme_listener(listener_id);
            }
        }
    }

    pub(super) fn prune_settled_color_scheme_queries(&self) {
        let settled: Vec<Rc<RefCell<ColorSchemeQueryState>>> = {
            let mut queries = self.inner.pending_color_scheme_queries.borrow_mut();
            let mut settled = Vec::new();
            let mut index = 0;
            while index < queries.len() {
                if queries[index].borrow().settled {
                    settled.push(queries.remove(index));
                } else {
                    index += 1;
                }
            }
            settled
        };
        for query in settled {
            let listener_id = query.borrow_mut().listener_id.take();
            if let Some(listener_id) = listener_id {
                self.remove_terminal_color_scheme_listener(listener_id);
            }
        }
    }

    pub(super) fn consume_osc11_background_response(&self, data: &JsString) -> bool {
        if self.inner.pending_osc11_replies.get() == 0 {
            return false;
        }
        if !is_osc11_background_color_response(data) {
            return false;
        }
        let rgb = parse_osc11_background_color(data);
        self.inner
            .pending_osc11_replies
            .set(self.inner.pending_osc11_replies.get() - 1);
        let query = self.inner.pending_osc11_queries.borrow_mut().pop_front();
        if let Some(query) = query {
            let mut query = query.borrow_mut();
            if !query.settled {
                query.settled = true;
                query.result = Some(rgb);
            }
        }
        true
    }

    pub(super) fn consume_terminal_color_scheme_report(&self, data: &JsString) -> bool {
        let Some(scheme) = parse_terminal_color_scheme_report(data) else {
            return false;
        };
        let mut previous_id = None;
        while let Some((id, listener)) = next_listener(&self.inner.terminal_color_scheme_listeners, previous_id) {
            previous_id = Some(id);
            listener(scheme);
        }
        self.prune_settled_color_scheme_queries();
        true
    }

    pub(super) fn consume_cell_size_response(&self, data: &JsString) -> bool {
        let Some(body) = data.strip_prefix("\x1b[6;").and_then(|rest| rest.strip_suffix('t')) else {
            return false;
        };
        let mut parts = body.split(';');
        let (Some(height), Some(width), None) = (parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        let parse_digits = |value: &JsString| {
            if value.is_empty() || !value.units().iter().all(|unit| (48..=57).contains(unit)) {
                return None;
            }
            crate::text_units::ascii_protocol(value)?.parse::<u32>().ok()
        };
        let (Some(height_px), Some(width_px)) = (parse_digits(&height), parse_digits(&width)) else {
            return false;
        };
        if height_px == 0 || width_px == 0 {
            return true;
        }
        set_cell_dimensions(crate::terminal_image::CellDimensions { width_px, height_px });
        self.invalidate_all();
        self.request_render(false);
        true
    }
}
