use super::*;

impl TuiRenderer {
    pub fn new(terminal: Rc<RefCell<dyn Terminal>>) -> Rc<Self> {
        Self::with_options(terminal, None, None)
    }

    pub fn with_options(
        terminal: Rc<RefCell<dyn Terminal>>,
        show_hardware_cursor: Option<bool>,
        log_directory: Option<PathBuf>,
    ) -> Rc<Self> {
        let base = TuiBase::new(terminal, show_hardware_cursor, log_directory);
        let renderer = Rc::new(Self {
            base,
            frame: RefCell::new(RenderFrameState::default()),
            cached_cursor_position: Cell::new(None),
            viewport_render_requested: Cell::new(false),
            scrollback_update_requested: Cell::new(false),
        });
        let trait_object: Rc<dyn RendererApi> = renderer.clone();
        renderer.base.install_renderer(Rc::downgrade(&trait_object));
        renderer
    }

    pub fn create_fixed_cell(self: &Rc<Self>) -> FixedCell {
        let state = Rc::new(RefCell::new(FixedCellState::default()));
        self.base.register_fixed_cell(Rc::clone(&state));
        FixedCell {
            state,
            writer: FixedCellWriter::Immediate(Rc::downgrade(self)),
        }
    }

    pub fn create_render_region(self: &Rc<Self>, component: ComponentRef) -> RenderRegion {
        let state = Rc::new(RefCell::new(RenderRegionState {
            component: Some(component),
            ..RenderRegionState::default()
        }));
        RenderRegion {
            state,
            writer: RegionWriter::Immediate(Rc::downgrade(self)),
        }
    }

    pub fn create_flow_render_region(self: &Rc<Self>, component: ComponentRef) -> FlowRenderRegion {
        let RenderRegion { state, writer } = self.create_render_region(component);
        FlowRenderRegion { state, writer }
    }

    /// Request a render that rebuilds terminal scrollback if its rows changed.
    pub fn request_scrollback_update(&self) {
        self.scrollback_update_requested.set(true);
        self.base.request_render(false);
    }

    pub fn request_component_render(&self, component: &ComponentRef) -> Result<bool, CallbackError> {
        if let Some(state) = self.base.region_state_for(component) {
            self.request_render_region(&state)
        } else {
            self.base.request_render(false);
            Ok(false)
        }
    }

    pub(super) fn place_render_region(&self, state: &RenderRegionStateRef, rect: RenderRegionRect) {
        if state.borrow().disposed {
            return;
        }
        self.unmap_render_region_components(state);
        {
            let mut state = state.borrow_mut();
            state.rect = Some(rect);
            state.flow_layout = None;
            state.generation = Some(self.base.render_generation());
        }
        let component = state.borrow().component.clone();
        if let Some(component) = component {
            self.map_render_region_components(state, &component);
        }
    }

    pub(super) fn place_flow_render_region(&self, state: &RenderRegionStateRef, layout: FlowRenderRegionLayout) {
        if state.borrow().disposed {
            return;
        }
        self.unmap_render_region_components(state);
        {
            let mut state = state.borrow_mut();
            state.rect = Some(layout.rect);
            state.flow_layout = Some(layout);
            state.generation = Some(self.base.render_generation());
        }
        let component = state.borrow().component.clone();
        if let Some(component) = component {
            self.map_render_region_components(state, &component);
        }
    }

    pub(super) fn clear_render_region(&self, state: &RenderRegionStateRef) {
        self.unmap_render_region_components(state);
        let mut state = state.borrow_mut();
        state.rect = None;
        state.flow_layout = None;
        state.generation = None;
    }

    pub(super) fn dispose_render_region(&self, state: &RenderRegionStateRef) {
        if state.borrow().disposed {
            return;
        }
        state.borrow_mut().disposed = true;
        self.clear_render_region(state);
    }

    fn map_render_region_components(&self, state: &RenderRegionStateRef, component: &ComponentRef) {
        state.borrow_mut().components.push(component.clone());
        self.base.set_region_state(component, Rc::clone(state));
        let children = component.borrow().render_region_children();
        if let Some(children) = children {
            for child in children {
                self.map_render_region_components(state, &child);
            }
        }
    }

    fn unmap_render_region_components(&self, state: &RenderRegionStateRef) {
        let components = std::mem::take(&mut state.borrow_mut().components);
        for component in components {
            self.base.remove_region_state(&component, state);
        }
    }

    pub(super) fn request_render_region(&self, state: &RenderRegionStateRef) -> Result<bool, CallbackError> {
        if self.try_render_region(state)? {
            return Ok(true);
        }
        self.base.request_render(false);
        Ok(false)
    }

    pub(super) fn try_render_region(&self, state: &RenderRegionStateRef) -> Result<bool, CallbackError> {
        let flow = state.borrow().flow_layout;
        match flow {
            Some(_) => self.write_flow_render_region(state),
            None => Ok(self.write_render_region(state)),
        }
    }

    pub(super) fn write_fixed_cell(&self, state: &Rc<RefCell<FixedCellState>>) -> bool {
        let snapshot = {
            let state = state.borrow();
            if state.disposed {
                return false;
            }
            (state.row, state.col, state.value.clone())
        };
        let (Some(row), Some(col), value) = snapshot else {
            return false;
        };
        if value.is_empty() {
            return false;
        }
        if self.base.is_stopped() || self.base.is_render_requested() || self.base.has_overlay() {
            return false;
        }
        let terminal_columns = self.base.terminal().borrow().columns();
        let terminal_rows = self.base.terminal().borrow().rows();
        {
            let frame = self.frame.borrow();
            if frame.previous_width != terminal_columns as i64 || frame.previous_height != terminal_rows as i64 {
                return false;
            }
            let Some(line) = frame.previous_lines.get(row as usize) else {
                return false;
            };
            let viewport_bottom = frame.previous_viewport_top + terminal_rows as i64;
            let is_visible = row >= frame.previous_viewport_top && row < viewport_bottom;
            if !is_visible {
                return false;
            }
            if col < 0 || col >= terminal_columns as i64 {
                return false;
            }
            let patched = patch_fixed_cell_line(line, col, &value, true);
            let cell = slice_with_width(&value, 0, 1, true);
            let Some(patched) = patched.filter(|_| cell.width == 1) else {
                return false;
            };
            drop(frame);
            self.write_fixed_cell_to_terminal(row, col, &cell.text);
            let mut frame = self.frame.borrow_mut();
            frame.previous_lines[row as usize] = patched;
        }
        true
    }

    fn write_fixed_cell_to_terminal(&self, row: i64, col: i64, value: &JsString) {
        let screen_row = row - self.frame.borrow().previous_viewport_top;
        let buffer = JsString::from(format!("\x1b[?2026h\x1b7\x1b[{};{}H", screen_row + 1, col + 1))
            + value
            + SEGMENT_RESET
            + "\x1b8\x1b[?2026l";
        self.base.terminal().borrow_mut().write(&buffer);
    }

    fn write_flow_render_region(&self, state: &RenderRegionStateRef) -> Result<bool, CallbackError> {
        let Some(layout) = self.get_writable_flow_render_region_layout(state) else {
            return Ok(false);
        };
        let Some(frame) = self.build_flow_render_frame(state, layout) else {
            return Ok(false);
        };
        let Some(updates) = self.plan_flow_render_state_updates(state, layout, &frame) else {
            return Ok(false);
        };
        let (width, height) = {
            let frame = self.frame.borrow();
            (frame.previous_width as usize, frame.previous_height as usize)
        };
        if !commit_rendered_frame(
            &self.base,
            &self.frame,
            &crate::tui::CommitFrame {
                variant: CommitVariant {
                    check_upward_shrink: false,
                    check_deleted_viewport: false,
                },
                new_lines: &frame.lines,
                cursor_pos: updates.cursor_position,
                width,
                height,
                allow_full_render: false,
                repaint_viewport: false,
                update_scrollback: false,
            },
        )? {
            return Ok(false);
        }
        self.apply_flow_render_state_updates(state, updates);
        Ok(true)
    }

    fn build_flow_render_frame(
        &self,
        state: &RenderRegionStateRef,
        layout: FlowRenderRegionLayout,
    ) -> Option<FlowRenderFrame> {
        let rect = layout.rect;
        {
            let frame = self.frame.borrow();
            let start = rect.row.max(0) as usize;
            if frame
                .previous_lines
                .iter()
                .skip(start)
                .any(|line| has_image_sequence(line.units()))
            {
                return None;
            }
        }
        let component = state.borrow().component.clone()?;
        let rendered_lines = component.borrow_mut().render(rect.width);
        if rendered_lines.len() < rect.height {
            return None;
        }
        let tail_lines = Self::prepare_flow_render_region_lines(&rendered_lines, rect.width)?;
        let height_delta = tail_lines.len() as i64 - rect.height as i64;
        let flow_end_row = layout.flow_end_row + height_delta;
        let bottom_row = flow_end_row.max(layout.viewport_height - layout.bottom_height);
        let lines = self.splice_flow_render_frame_lines(layout, &tail_lines, flow_end_row, bottom_row);
        Some(FlowRenderFrame {
            lines,
            rect: RenderRegionRect {
                height: tail_lines.len(),
                ..rect
            },
            bottom_row,
            height_delta,
            bottom_delta: bottom_row - layout.bottom_row,
        })
    }

    fn splice_flow_render_frame_lines(
        &self,
        layout: FlowRenderRegionLayout,
        tail_lines: &[JsString],
        flow_end_row: i64,
        bottom_row: i64,
    ) -> Vec<JsString> {
        let rect = layout.rect;
        let frame = self.frame.borrow();
        let start = rect.row.max(0) as usize;
        let tail_end = (rect.row + rect.height as i64).max(0) as usize;
        let flow_end = layout.flow_end_row.max(0) as usize;
        let bottom_start = layout.bottom_row.max(0) as usize;
        let mut result = Vec::new();
        result.extend_from_slice(&frame.previous_lines[..start.min(frame.previous_lines.len())]);
        result.extend_from_slice(tail_lines);
        result.extend_from_slice(
            &frame.previous_lines[tail_end.min(frame.previous_lines.len())..flow_end.min(frame.previous_lines.len())],
        );
        let mut gap_lines: Vec<JsString> = vec![JsString::default(); (bottom_row - flow_end_row).max(0) as usize];
        TuiBase::apply_line_resets(&mut gap_lines);
        result.extend(gap_lines);
        result.extend_from_slice(&frame.previous_lines[bottom_start.min(frame.previous_lines.len())..]);
        result
    }

    fn plan_flow_render_state_updates(
        &self,
        state: &RenderRegionStateRef,
        layout: FlowRenderRegionLayout,
        frame: &FlowRenderFrame,
    ) -> Option<FlowRenderStateUpdates> {
        let placements = self.plan_flow_render_region_placement_updates(state, layout, frame.rect, frame.bottom_row)?;
        let fixed_cells =
            self.plan_flow_fixed_cell_placement_updates(layout, frame.height_delta, frame.bottom_delta)?;
        let cursor_position = self.shift_flow_cursor_position(layout, frame.height_delta, frame.bottom_delta)?;
        Some(FlowRenderStateUpdates {
            placements,
            fixed_cells,
            cursor_position,
        })
    }

    fn shift_flow_cursor_position(
        &self,
        layout: FlowRenderRegionLayout,
        height_delta: i64,
        bottom_delta: i64,
    ) -> Option<Option<CursorPosition>> {
        let cursor_position = self.cached_cursor_position.get();
        let Some(cursor_position) = cursor_position else {
            return Some(None);
        };
        let row = Self::shift_flow_row(cursor_position.row as i64, layout, height_delta, bottom_delta)?;
        Some(Some(CursorPosition {
            row: row.max(0) as usize,
            ..cursor_position
        }))
    }

    fn apply_flow_render_state_updates(&self, state: &RenderRegionStateRef, updates: FlowRenderStateUpdates) {
        self.cached_cursor_position.set(updates.cursor_position);
        for update in updates.placements {
            let mut region = update.state.borrow_mut();
            region.rect = Some(update.rect);
            region.flow_layout = update.flow_layout;
        }
        for update in updates.fixed_cells {
            update.state.borrow_mut().row = Some(update.row);
        }
        self.unmap_render_region_components(state);
        let component = state.borrow().component.clone();
        if let Some(component) = component {
            self.map_render_region_components(state, &component);
        }
    }

    fn plan_flow_render_region_placement_updates(
        &self,
        current_state: &RenderRegionStateRef,
        layout: FlowRenderRegionLayout,
        next_rect: RenderRegionRect,
        next_bottom_row: i64,
    ) -> Option<Vec<RenderRegionPlacementUpdate>> {
        let height_delta = next_rect.height as i64 - layout.rect.height as i64;
        let bottom_delta = next_bottom_row - layout.bottom_row;
        let states = self.base.region_states();
        let mut updates = Vec::new();
        for state in states {
            let (rect, generation, flow_layout) = {
                let state = state.borrow();
                (state.rect, state.generation, state.flow_layout)
            };
            let Some(rect) = rect else {
                continue;
            };
            if generation != Some(self.base.render_generation()) {
                continue;
            }
            let shifted_rect = if Rc::ptr_eq(&state, current_state) {
                next_rect
            } else {
                Self::shift_render_region_rect(rect, layout, height_delta, bottom_delta)?
            };
            let shifted_flow_layout = flow_layout.map(|flow| FlowRenderRegionLayout {
                rect: shifted_rect,
                flow_end_row: flow.flow_end_row + height_delta,
                bottom_row: flow.bottom_row + bottom_delta,
                ..flow
            });
            updates.push(RenderRegionPlacementUpdate {
                state,
                rect: shifted_rect,
                flow_layout: shifted_flow_layout,
            });
        }
        Some(updates)
    }

    fn shift_render_region_rect(
        rect: RenderRegionRect,
        layout: FlowRenderRegionLayout,
        height_delta: i64,
        bottom_delta: i64,
    ) -> Option<RenderRegionRect> {
        let rect_bottom = rect.row + rect.height as i64;
        let tail_start = layout.rect.row;
        let tail_bottom = tail_start + layout.rect.height as i64;
        if rect_bottom <= tail_start {
            return Some(rect);
        }
        if rect.row >= tail_bottom && rect_bottom <= layout.flow_end_row {
            return Some(RenderRegionRect {
                row: rect.row + height_delta,
                ..rect
            });
        }
        let bottom_end = layout.bottom_row + layout.bottom_height;
        if rect.row >= layout.bottom_row && rect_bottom <= bottom_end {
            return Some(RenderRegionRect {
                row: rect.row + bottom_delta,
                ..rect
            });
        }
        None
    }

    fn plan_flow_fixed_cell_placement_updates(
        &self,
        layout: FlowRenderRegionLayout,
        height_delta: i64,
        bottom_delta: i64,
    ) -> Option<Vec<FixedCellPlacementUpdate>> {
        let mut updates = Vec::new();
        for state in self.base.fixed_cells() {
            let (disposed, row) = {
                let state = state.borrow();
                (state.disposed, state.row)
            };
            if disposed {
                continue;
            }
            let Some(row) = row else {
                continue;
            };
            let shifted = Self::shift_flow_row(row, layout, height_delta, bottom_delta)?;
            updates.push(FixedCellPlacementUpdate { state, row: shifted });
        }
        Some(updates)
    }

    fn shift_flow_row(row: i64, layout: FlowRenderRegionLayout, height_delta: i64, bottom_delta: i64) -> Option<i64> {
        let tail_start = layout.rect.row;
        let tail_bottom = tail_start + layout.rect.height as i64;
        if row < tail_start {
            return Some(row);
        }
        if row < tail_bottom {
            return None;
        }
        if row < layout.flow_end_row {
            return Some(row + height_delta);
        }
        if row < layout.bottom_row {
            return None;
        }
        if row < layout.bottom_row + layout.bottom_height {
            return Some(row + bottom_delta);
        }
        None
    }

    fn get_writable_flow_render_region_layout(&self, state: &RenderRegionStateRef) -> Option<FlowRenderRegionLayout> {
        let (layout, disposed, generation) = {
            let state = state.borrow();
            (state.flow_layout, state.disposed, state.generation)
        };
        let has_current_placement = layout.is_some() && !disposed && generation == Some(self.base.render_generation());
        if !has_current_placement || !self.can_write_render_region_now() {
            return None;
        }
        let layout = layout?;
        let rect = layout.rect;
        let previous_width = self.frame.borrow().previous_width;
        let is_full_width = rect.col == 0 && rect.width as i64 == previous_width;
        let terminal_rows = self.base.terminal().borrow().rows() as i64;
        if !is_full_width || layout.viewport_height != terminal_rows {
            return None;
        }
        let region_bottom = rect.row + rect.height as i64;
        let frame_end = layout.bottom_row + layout.bottom_height;
        let frame_length = self.frame.borrow().previous_lines.len() as i64;
        let has_valid_rows = rect.row >= 0
            && region_bottom <= layout.flow_end_row
            && layout.flow_end_row <= layout.bottom_row
            && layout.bottom_height >= 0
            && frame_end == frame_length;
        has_valid_rows.then_some(layout)
    }

    fn prepare_flow_render_region_lines(lines: &[JsString], width: usize) -> Option<Vec<JsString>> {
        if lines.iter().any(|line| {
            units_contain_escape_sequence(line.units(), CURSOR_MARKER)
                || has_image_sequence(line.units())
                || visible_width(line) > width
        }) {
            return None;
        }
        let mut lines = lines.to_vec();
        TuiBase::apply_line_resets(&mut lines);
        Some(lines)
    }

    fn write_render_region(&self, state: &RenderRegionStateRef) -> bool {
        let Some(rect) = self.get_writable_render_region_rect(state) else {
            return false;
        };
        let previous_lines: Vec<JsString> = {
            let frame = self.frame.borrow();
            let start = rect.row as usize;
            let end = (rect.row as usize + rect.height).min(frame.previous_lines.len());
            frame.previous_lines[start.min(end)..end].to_vec()
        };
        if previous_lines.iter().any(|line| has_image_sequence(line.units())) {
            return false;
        }
        let Some(component) = state.borrow().component.clone() else {
            return false;
        };
        let rendered_lines = component.borrow_mut().render(rect.width);
        if rendered_lines.len() != rect.height {
            return false;
        }
        let Some(next_lines) = self.prepare_render_region_lines(&rendered_lines, rect) else {
            return false;
        };
        self.write_render_region_lines(rect.row, &previous_lines, &next_lines);
        {
            let mut frame = self.frame.borrow_mut();
            frame
                .previous_lines
                .splice(rect.row as usize..rect.row as usize + rect.height, next_lines);
        }
        self.unmap_render_region_components(state);
        self.map_render_region_components(state, &component);
        true
    }

    fn can_write_render_region_now(&self) -> bool {
        let (previous_width, previous_height) = {
            let frame = self.frame.borrow();
            (frame.previous_width, frame.previous_height)
        };
        let terminal = self.base.terminal();
        let terminal_columns = terminal.borrow().columns() as i64;
        let terminal_rows = terminal.borrow().rows() as i64;
        let rendering_is_idle = !self.base.is_stopped() && !self.base.is_rendering();
        let frame_can_be_updated = !self.base.is_render_requested() && !self.base.has_overlay();
        let terminal_size_matches = previous_width == terminal_columns && previous_height == terminal_rows;
        rendering_is_idle && frame_can_be_updated && terminal_size_matches
    }

    fn get_writable_render_region_rect(&self, state: &RenderRegionStateRef) -> Option<RenderRegionRect> {
        let (rect, disposed, generation) = {
            let state = state.borrow();
            (state.rect, state.disposed, state.generation)
        };
        let has_current_placement = rect.is_some() && !disposed && generation == Some(self.base.render_generation());
        if !has_current_placement || !self.can_write_render_region_now() {
            return None;
        }
        let rect = rect?;
        let previous_width = self.frame.borrow().previous_width;
        if rect.col != 0 || rect.width as i64 != previous_width {
            return None;
        }
        let region_bottom = rect.row + rect.height as i64;
        let frame = self.frame.borrow();
        if rect.row < 0 || region_bottom > frame.previous_lines.len() as i64 {
            return None;
        }
        let terminal_rows = self.base.terminal().borrow().rows() as i64;
        let viewport_bottom = frame.previous_viewport_top + terminal_rows;
        if rect.row < frame.previous_viewport_top || region_bottom > viewport_bottom {
            return None;
        }
        Some(rect)
    }

    fn prepare_render_region_lines(&self, lines: &[JsString], rect: RenderRegionRect) -> Option<Vec<JsString>> {
        if lines.iter().any(|line| {
            units_contain_escape_sequence(line.units(), CURSOR_MARKER)
                || has_image_sequence(line.units())
                || visible_width(line) > rect.width
        }) {
            return None;
        }
        let mut lines = self.apply_fixed_cells_to_region(lines, rect.row);
        TuiBase::apply_line_resets(&mut lines);
        Some(lines)
    }

    fn apply_fixed_cells_to_region(&self, lines: &[JsString], start_row: i64) -> Vec<JsString> {
        let mut result = lines.to_vec();
        let cells = self.base.fixed_cells();
        if cells.is_empty() {
            return result;
        }
        for state in cells {
            let state = state.borrow();
            if state.disposed || state.value.is_empty() {
                continue;
            }
            let (Some(row), Some(col)) = (state.row, state.col) else {
                continue;
            };
            let line_index = row - start_row;
            if line_index < 0 || line_index as usize >= result.len() {
                continue;
            }
            let line_index = line_index as usize;
            if let Some(patched) = patch_fixed_cell_line(&result[line_index], col, &state.value, false) {
                result[line_index] = patched;
            }
        }
        result
    }

    fn write_render_region_lines(&self, start_row: i64, previous_lines: &[JsString], next_lines: &[JsString]) {
        let mut buffer = JsString::from("\x1b[?2026h\x1b7");
        let mut changed = false;
        let previous_viewport_top = self.frame.borrow().previous_viewport_top;
        for (index, next_line) in next_lines.iter().enumerate() {
            if previous_lines.get(index) == Some(next_line) {
                continue;
            }
            let screen_row = start_row + index as i64 - previous_viewport_top;
            buffer.push_str(JsString::from(format!("\x1b[{};1H\x1b[2K", screen_row + 1)) + next_line);
            changed = true;
        }
        if !changed {
            return;
        }
        buffer.push_str("\x1b8\x1b[?2026l");
        self.base.terminal().borrow_mut().write(&buffer);
    }
}
