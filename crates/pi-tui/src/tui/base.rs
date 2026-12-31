use super::*;

impl TuiBase {
    pub(crate) fn new(
        terminal: Rc<RefCell<dyn Terminal>>,
        show_hardware_cursor: Option<bool>,
        log_directory: Option<PathBuf>,
    ) -> Self {
        let inner = Rc::new(TuiBaseInner {
            terminal,
            self_weak: std::cell::OnceCell::new(),
            renderer: RefCell::new(None),
            children: RefCell::new(Vec::new()),
            focused_component: RefCell::new(None),
            deferred_focus_updates: RefCell::new(Vec::new()),
            input_listeners: RefCell::new(Vec::new()),
            input_listener_handles: RefCell::new(HashMap::new()),
            next_listener_id: Cell::new(0),
            on_debug: RefCell::new(None),
            invalidate_requested: Cell::new(false),
            render_requested: Cell::new(false),
            force_render_requested: Cell::new(false),
            placed_cursor: Cell::new(None),
            immediate_render_scheduled: Cell::new(false),
            render_timer_scheduled: Cell::new(false),
            show_hardware_cursor: Cell::new(
                show_hardware_cursor.unwrap_or_else(|| environment_flag("PI_HARDWARE_CURSOR")),
            ),
            clear_on_shrink: Cell::new(environment_flag("PI_CLEAR_ON_SHRINK")),
            termux_session: Cell::new(None),
            debug_redraw: Cell::new(None),
            full_redraw_count: Cell::new(0),
            stopped: Cell::new(false),
            pending_osc11_queries: RefCell::new(VecDeque::new()),
            pending_osc11_replies: Cell::new(0),
            pending_color_scheme_queries: RefCell::new(Vec::new()),
            terminal_color_scheme_listeners: RefCell::new(Vec::new()),
            terminal_color_scheme_listener_handles: RefCell::new(HashMap::new()),
            terminal_color_scheme_notifications_enabled: Cell::new(false),
            log_directory: log_directory.unwrap_or_else(default_log_directory),
            focus_order_counter: Cell::new(0),
            overlay_stack: RefCell::new(Vec::new()),
            overlay_focus_restore: RefCell::new(OverlayFocusRestoreState::Inactive),
            fixed_cells: RefCell::new(Vec::new()),
            render_generation: Cell::new(0),
            rendering: Cell::new(false),
            component_render_regions: RefCell::new(Vec::new()),
        });
        let _ = inner.self_weak.set(Rc::downgrade(&inner));
        Self { inner }
    }

    pub(crate) fn install_renderer(&self, renderer: Weak<dyn RendererApi>) {
        *self.inner.renderer.borrow_mut() = Some(renderer);
    }

    pub(super) fn renderer(&self) -> Option<Rc<dyn RendererApi>> {
        self.inner.renderer.borrow().as_ref().and_then(Weak::upgrade)
    }

    pub fn terminal(&self) -> Rc<RefCell<dyn Terminal>> {
        Rc::clone(&self.inner.terminal)
    }

    pub fn full_redraws(&self) -> usize {
        self.inner.full_redraw_count.get()
    }

    pub fn get_show_hardware_cursor(&self) -> bool {
        self.inner.show_hardware_cursor.get()
    }

    pub fn set_show_hardware_cursor(&self, enabled: bool) {
        if self.inner.show_hardware_cursor.get() == enabled {
            return;
        }
        self.inner.show_hardware_cursor.set(enabled);
        if !enabled {
            self.hide_terminal_cursor();
        }
        self.request_render(false);
    }

    pub(crate) fn placed_cursor(&self) -> Option<PlacedCursor> {
        self.inner.placed_cursor.get()
    }

    pub(crate) fn set_placed_cursor(&self, cursor: PlacedCursor) {
        self.inner.placed_cursor.set(Some(cursor));
    }

    pub fn get_clear_on_shrink(&self) -> bool {
        self.inner.clear_on_shrink.get()
    }

    pub fn set_clear_on_shrink(&self, enabled: bool) {
        self.inner.clear_on_shrink.set(enabled);
    }

    /// Explicit override for the source's `TERMUX_VERSION` environment check.
    pub fn set_termux_session(&self, enabled: bool) {
        self.inner.termux_session.set(Some(enabled));
    }

    /// Explicit override for the source's `PI_DEBUG_REDRAW` environment check.
    pub fn set_debug_redraw(&self, enabled: bool) {
        self.inner.debug_redraw.set(Some(enabled));
    }

    pub(super) fn is_termux_session(&self) -> bool {
        self.inner
            .termux_session
            .get()
            .unwrap_or_else(|| pi_js_compat::process_env::get("TERMUX_VERSION").is_some_and(|value| !value.is_empty()))
    }

    pub(super) fn debug_redraw(&self) -> bool {
        self.inner
            .debug_redraw
            .get()
            .unwrap_or_else(|| environment_flag("PI_DEBUG_REDRAW"))
    }

    pub fn get_focused_component(&self) -> Option<ComponentRef> {
        self.inner.focused_component.borrow().clone()
    }

    pub fn set_on_debug(&self, handler: Rc<dyn Fn()>) {
        *self.inner.on_debug.borrow_mut() = Some(handler);
    }

    pub fn add_child(&self, component: ComponentRef) {
        self.inner.children.borrow_mut().push(component);
    }

    pub fn remove_child(&self, component: &ComponentRef) {
        let mut children = self.inner.children.borrow_mut();
        if let Some(index) = children.iter().position(|child| same_component(child, component)) {
            children.remove(index);
        }
    }

    pub fn clear_children(&self) {
        self.inner.children.borrow_mut().clear();
    }

    pub fn children(&self) -> Vec<ComponentRef> {
        self.inner.children.borrow().clone()
    }

    pub fn has_overlay_entries(&self) -> bool {
        !self.inner.overlay_stack.borrow().is_empty()
    }

    pub fn has_overlay(&self) -> bool {
        self.inner
            .overlay_stack
            .borrow()
            .iter()
            .any(|entry| self.is_overlay_visible(entry))
    }

    pub fn start(&self) -> Result<(), CallbackError> {
        self.inner.stopped.set(false);
        self.inner.placed_cursor.set(None);
        self.inner.render_requested.set(false);
        if let Some(renderer) = self.renderer() {
            renderer.before_terminal_start();
        }
        self.inner.terminal.borrow_mut().start()?;
        self.inner.terminal.borrow_mut().hide_cursor();
        if self.inner.terminal_color_scheme_notifications_enabled.get() {
            self.inner.terminal.borrow_mut().write(&JsString::from("\x1b[?2031h"));
        }
        self.query_cell_size();
        self.publish_terminal_restore();
        self.request_render(false);
        Ok(())
    }

    fn publish_terminal_restore(&self) {
        let Some(restore) = self.inner.terminal.borrow().crash_restore() else {
            return;
        };
        let mut before = JsString::default();
        if self.inner.terminal_color_scheme_notifications_enabled.get() {
            before.push_str("\x1b[?2031l");
        }
        let (renderer_before, after) = self
            .renderer()
            .map(|renderer| renderer.terminal_stop_output())
            .unwrap_or_default();
        before.push_str(&renderer_before);
        before.push_str("\x1b[?25h");
        restore.publish_tui(before, after);
    }

    pub fn stop(&self) -> Result<(), CallbackError> {
        self.inner.stopped.set(true);
        self.cancel_render_timer();
        self.inner.render_requested.set(false);
        self.inner.force_render_requested.set(true);
        if self.inner.terminal_color_scheme_notifications_enabled.get() {
            self.inner.terminal.borrow_mut().write(&JsString::from("\x1b[?2031l"));
        }
        if let Some(renderer) = self.renderer() {
            renderer.before_terminal_stop();
        }
        self.inner.terminal.borrow_mut().show_cursor();
        self.inner.terminal.borrow_mut().stop()?;
        if let Some(renderer) = self.renderer() {
            renderer.after_terminal_stop();
        }
        Ok(())
    }

    pub fn add_input_listener(&self, listener: TuiInputListener) -> usize {
        register_listener(
            &self.inner.input_listeners,
            &self.inner.input_listener_handles,
            &self.inner.next_listener_id,
            listener,
        )
    }

    pub fn remove_input_listener(&self, id: usize) {
        remove_listener(&self.inner.input_listeners, &self.inner.input_listener_handles, id);
    }

    pub fn on_terminal_color_scheme_change(&self, listener: ColorSchemeListener) -> usize {
        register_listener(
            &self.inner.terminal_color_scheme_listeners,
            &self.inner.terminal_color_scheme_listener_handles,
            &self.inner.next_listener_id,
            listener,
        )
    }

    pub fn remove_terminal_color_scheme_listener(&self, id: usize) {
        remove_listener(
            &self.inner.terminal_color_scheme_listeners,
            &self.inner.terminal_color_scheme_listener_handles,
            id,
        );
    }

    pub fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
        if self.inner.terminal_color_scheme_notifications_enabled.get() == enabled {
            return;
        }
        self.inner.terminal_color_scheme_notifications_enabled.set(enabled);
        if !self.inner.stopped.get() {
            self.inner.terminal.borrow_mut().write(&JsString::from(if enabled {
                "\x1b[?2031h"
            } else {
                "\x1b[?2031l"
            }));
        }
        self.publish_terminal_restore();
    }

    fn query_cell_size(&self) {
        if get_capabilities().images.is_none() {
            return;
        }
        self.inner.terminal.borrow_mut().write(&JsString::from("\x1b[16t"));
    }

    pub fn query_terminal_background_color(&self, timeout: Duration) -> TerminalBackgroundQuery {
        let state = Rc::new(RefCell::new(Osc11QueryState {
            settled: false,
            result: None,
            deadline: Instant::now() + timeout,
        }));
        self.inner
            .pending_osc11_queries
            .borrow_mut()
            .push_back(Rc::clone(&state));
        self.inner
            .pending_osc11_replies
            .set(self.inner.pending_osc11_replies.get() + 1);
        self.inner.terminal.borrow_mut().write(&JsString::from("\x1b]11;?\x07"));
        TerminalBackgroundQuery { state }
    }

    pub fn query_terminal_color_scheme(&self, timeout: Duration) -> TerminalColorSchemeQuery {
        let state = Rc::new(RefCell::new(ColorSchemeQueryState {
            settled: false,
            result: None,
            deadline: Instant::now() + timeout,
            listener_id: None,
        }));
        let state_clone = Rc::clone(&state);
        let listener_id = self.on_terminal_color_scheme_change(Rc::new(move |scheme| {
            let mut query = state_clone.borrow_mut();
            if query.settled {
                return;
            }
            query.settled = true;
            query.result = Some(scheme);
        }));
        state.borrow_mut().listener_id = Some(listener_id);
        self.inner
            .pending_color_scheme_queries
            .borrow_mut()
            .push(Rc::clone(&state));
        self.inner.terminal.borrow_mut().write(&JsString::from("\x1b[?996n"));
        TerminalColorSchemeQuery { state }
    }

    pub fn request_render(&self, force: bool) {
        self.inner
            .force_render_requested
            .set(self.inner.force_render_requested.get() || force);
        if force {
            self.request_immediate_render();
            return;
        }
        if self.inner.render_requested.get() {
            return;
        }
        self.inner.render_requested.set(true);
        self.schedule_render();
    }

    /// Whether a render waits for [`Self::flush_pending_renders`].
    pub fn has_pending_render(&self) -> bool {
        self.inner.render_requested.get()
    }

    pub(super) fn request_immediate_render(&self) {
        self.cancel_render_timer();
        self.inner.render_requested.set(true);
        if self.inner.immediate_render_scheduled.get() {
            return;
        }
        self.inner.immediate_render_scheduled.set(true);
    }

    pub(super) fn cancel_render_timer(&self) {
        self.inner.render_timer_scheduled.set(false);
    }

    pub(super) fn schedule_render(&self) {
        if self.inner.stopped.get() || self.inner.render_timer_scheduled.get() || !self.inner.render_requested.get() {
            return;
        }
        self.inner.render_timer_scheduled.set(true);
    }

    pub(super) fn render_pending_state(&self) -> Result<(), CallbackError> {
        if self.inner.stopped.get() || !self.inner.render_requested.get() {
            return Ok(());
        }
        if self.inner.force_render_requested.get() {
            if let Some(renderer) = self.renderer() {
                renderer.reset_render_state();
            }
            self.inner.force_render_requested.set(false);
        }
        self.inner.render_requested.set(false);
        self.render_frame()
    }

    pub fn render_now(&self, force: bool) -> Result<(), CallbackError> {
        if force && let Some(renderer) = self.renderer() {
            renderer.reset_render_state();
        }
        self.inner.render_requested.set(false);
        self.cancel_render_timer();
        self.render_frame()
    }

    fn render_frame(&self) -> Result<(), CallbackError> {
        if self.inner.invalidate_requested.replace(false) {
            self.invalidate_all();
        }
        if let Some(renderer) = self.renderer() {
            renderer.do_render()?;
        }
        self.publish_terminal_restore();
        Ok(())
    }

    /// Invalidate the tree before the next render, outside component input borrows.
    pub fn request_invalidation(&self) {
        self.inner.invalidate_requested.set(true);
        self.request_render(false);
    }

    pub fn invalidate_all(&self) {
        let children = self.children();
        for child in children {
            child.borrow_mut().invalidate();
        }
        self.invalidate_overlays();
    }

    pub(crate) fn invalidate_overlays(&self) {
        let overlays = self.inner.overlay_stack.borrow().clone();
        for overlay in overlays {
            let component = overlay.borrow().component.clone();
            component.borrow_mut().invalidate();
        }
    }

    pub(crate) fn render_children(&self, width: usize) -> Vec<JsString> {
        let children = self.children();
        let mut lines = Vec::new();
        for child in children {
            lines.extend(child.borrow_mut().render(width));
        }
        lines
    }

    pub(super) fn render_generation(&self) -> u64 {
        self.inner.render_generation.get()
    }

    pub(super) fn advance_render_generation(&self) -> u64 {
        self.inner.render_generation.set(self.inner.render_generation.get() + 1);
        self.inner.render_generation.get()
    }

    pub(super) fn is_rendering(&self) -> bool {
        self.inner.rendering.get()
    }

    pub(super) fn set_rendering(&self, rendering: bool) {
        self.inner.rendering.set(rendering);
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.inner.stopped.get()
    }

    pub(super) fn is_render_requested(&self) -> bool {
        self.inner.render_requested.get()
    }

    pub(crate) fn increment_full_redraws(&self) {
        self.inner.full_redraw_count.set(self.inner.full_redraw_count.get() + 1);
    }

    pub(super) fn log_directory(&self) -> &PathBuf {
        &self.inner.log_directory
    }

    pub(super) fn fixed_cells(&self) -> Vec<Rc<RefCell<FixedCellState>>> {
        self.inner.fixed_cells.borrow().clone()
    }

    pub(crate) fn register_fixed_cell(&self, state: Rc<RefCell<FixedCellState>>) {
        self.inner.fixed_cells.borrow_mut().push(state);
    }

    pub(super) fn unregister_fixed_cell(&self, state: &Rc<RefCell<FixedCellState>>) {
        let pointer = Rc::as_ptr(state);
        self.inner
            .fixed_cells
            .borrow_mut()
            .retain(|candidate| Rc::as_ptr(candidate) != pointer);
    }

    pub(super) fn region_state_for(&self, component: &ComponentRef) -> Option<RenderRegionStateRef> {
        let id = component_id(component);
        self.inner
            .component_render_regions
            .borrow()
            .iter()
            .find(|(candidate, _)| *candidate == id)
            .map(|(_, state)| Rc::clone(state))
    }

    pub(super) fn set_region_state(&self, component: &ComponentRef, state: RenderRegionStateRef) {
        let id = component_id(component);
        let mut regions = self.inner.component_render_regions.borrow_mut();
        if let Some((_, existing)) = regions.iter_mut().find(|(candidate, _)| *candidate == id) {
            *existing = state;
        } else {
            regions.push((id, state));
        }
    }

    pub(super) fn remove_region_state(&self, component: &ComponentRef, state: &RenderRegionStateRef) {
        let id = component_id(component);
        let pointer = Rc::as_ptr(state);
        self.inner
            .component_render_regions
            .borrow_mut()
            .retain(|(candidate, candidate_state)| *candidate != id || Rc::as_ptr(candidate_state) != pointer);
    }

    pub(super) fn region_states(&self) -> Vec<RenderRegionStateRef> {
        let mut states: Vec<RenderRegionStateRef> = Vec::new();
        for (_, state) in self.inner.component_render_regions.borrow().iter() {
            if !states.iter().any(|existing| Rc::ptr_eq(existing, state)) {
                states.push(Rc::clone(state));
            }
        }
        states
    }
}
