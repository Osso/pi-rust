//! [`TuiBase`] and [`TuiRenderer`] share [`RendererApi`] for lifecycle operations.
//! Components are `Rc<RefCell<dyn Component>>` handles, preserving object identity
//! for focus, overlays, fixed cells, and render regions.

mod base;
mod regions;
mod renderer;
pub use regions::{FixedCell, FlowRenderRegion, RenderRegion};
pub(crate) use regions::{FixedCellState, FixedCellWriter, RegionWriter, RenderRegionState, RenderRegionStateRef};

mod surface;
pub use surface::TuiExt;

mod container;
pub use container::Container;
use container::{ListenerHandles, next_listener, register_listener, remove_listener};

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::JsString;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use crate::keys::{is_key_release, is_key_repeat, matches_key};
use crate::root_compositor::RootCompositor;
use crate::scrollback::viewport_top_after_offscreen_change;
use crate::terminal::{Terminal, TerminalEvent};
use crate::terminal_colors::{
    RgbColor, TerminalColorScheme, is_osc11_background_color_response, parse_osc11_background_color,
    parse_terminal_color_scheme_report,
};
use crate::terminal_image::{
    delete_kitty_image, get_capabilities, has_image_sequence, set_cell_dimensions, units_contain_escape_sequence,
};
use crate::utils::{
    extract_segments, normalize_terminal_output, normalize_terminal_units_into, slice_by_column, slice_with_width,
    visible_width,
};

mod event_processing;
mod frame_commit;
mod input_focus;
mod kitty_images;
mod overlay_compositing;
mod overlays;

pub(crate) use frame_commit::*;
use kitty_images::*;

const TERMINAL_FOCUS_IN: &str = "\x1b[I";
const TERMINAL_FOCUS_OUT: &str = "\x1b[O";
const KITTY_SEQUENCE_PREFIX: &str = "\x1b_G";
const SEGMENT_RESET: &str = "\x1b[0m\x1b]8;;\x07";

/// Cursor position marker emitted by focused components.
pub const CURSOR_MARKER: &str = "\x1b_pi:c\x07";

/// Handle to a component owned by a container or the TUI.
pub type ComponentRef = Rc<RefCell<dyn Component>>;

/// Create a shareable component handle.
pub fn component<T: Component + 'static>(value: T) -> ComponentRef {
    Rc::new(RefCell::new(value))
}

pub(crate) fn component_id(component: &ComponentRef) -> usize {
    Rc::as_ptr(component) as *const () as usize
}
fn same_component(left: &ComponentRef, right: &ComponentRef) -> bool {
    Rc::ptr_eq(left, right)
}

/// Component interface: render to lines and optionally handle input.
pub trait Component {
    fn render(&mut self, width: usize) -> Vec<JsString>;

    fn handle_input(&mut self, _data: &JsString) {}

    /// Whether the component implements input handling. Containers override this
    /// to `false`, matching the source's `handleInput?` presence check.
    fn wants_input(&self) -> bool {
        true
    }

    fn wants_key_release(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {}

    /// Optional component lifecycle hook.
    fn dispose(&mut self) {}

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        None
    }

    fn as_container(&self) -> Option<&Container> {
        None
    }

    /// Child components a render region maps for `requestComponentRender`;
    /// shared-handle adapters that cannot lend `&Container` override this.
    fn render_region_children(&self) -> Option<Vec<ComponentRef>> {
        self.as_container().map(|container| container.children().to_vec())
    }

    /// Downcast hook for callers holding a trait-object component handle.
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }
}

/// Components that can receive focus and display a hardware cursor.
pub trait Focusable {
    fn focused(&self) -> bool;
    fn set_focused(&mut self, focused: bool);
}

fn set_component_focused_now(component: &ComponentRef, focused: bool) -> bool {
    match component.try_borrow_mut() {
        Ok(mut component) => {
            if let Some(focusable) = component.as_focusable_mut() {
                focusable.set_focused(focused);
            }
            true
        }
        Err(_) => false,
    }
}

fn component_is_focusable(component: &ComponentRef) -> bool {
    component.borrow_mut().as_focusable_mut().is_some()
}

/// Type guard matching `isFocusable`.
pub fn is_focusable(component: Option<&ComponentRef>) -> bool {
    component.is_some_and(component_is_focusable)
}

/// Raw terminal input listener (`TuiInputListener`).
pub type TuiInputListener = Rc<dyn Fn(&JsString) -> TuiInputListenerResult>;
type ColorSchemeListener = Rc<dyn Fn(TerminalColorScheme)>;

/// Input listener result: optional consumption and optional data rewrite.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TuiInputListenerResult {
    pub consume: bool,
    pub data: Option<JsString>,
}

/// Overlay anchor positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAnchor {
    Center,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    TopCenter,
    BottomCenter,
    LeftCenter,
    RightCenter,
}

/// Absolute number or percentage string value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeValue {
    Absolute(f64),
    Percent(f64),
}

impl SizeValue {}

/// Margin configuration for overlays.
#[derive(Debug, Clone, Copy, Default)]
pub struct OverlayMargin {
    pub top: Option<i64>,
    pub right: Option<i64>,
    pub bottom: Option<i64>,
    pub left: Option<i64>,
}

/// Overlay positioning and sizing options.
#[derive(Clone, Default)]
pub struct OverlayOptions {
    pub width: Option<SizeValue>,
    pub min_width: Option<i64>,
    pub max_height: Option<SizeValue>,
    pub anchor: Option<OverlayAnchor>,
    pub offset_x: Option<i64>,
    pub offset_y: Option<i64>,
    pub row: Option<SizeValue>,
    pub col: Option<SizeValue>,
    pub margin: Option<OverlayMargin>,
    pub visible: Option<Rc<dyn Fn(usize, usize) -> bool>>,
    pub non_capturing: bool,
}

impl std::fmt::Debug for OverlayOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OverlayOptions")
            .field("width", &self.width)
            .field("min_width", &self.min_width)
            .field("max_height", &self.max_height)
            .field("anchor", &self.anchor)
            .field("offset_x", &self.offset_x)
            .field("offset_y", &self.offset_y)
            .field("row", &self.row)
            .field("col", &self.col)
            .field("margin", &self.margin)
            .field("visible", &self.visible.is_some())
            .field("non_capturing", &self.non_capturing)
            .finish()
    }
}

/// Rect used by render regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderRegionRect {
    pub row: i64,
    pub col: i64,
    pub width: usize,
    pub height: usize,
}

/// Flow render region layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlowRenderRegionLayout {
    pub rect: RenderRegionRect,
    pub flow_end_row: i64,
    pub bottom_row: i64,
    pub bottom_height: i64,
    pub viewport_height: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct CursorPosition {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone)]
struct OverlayEntry {
    component: ComponentRef,
    options: Option<OverlayOptions>,
    pre_focus: Option<ComponentRef>,
    hidden: bool,
    focus_order: u64,
}

type OverlayEntryRef = Rc<RefCell<OverlayEntry>>;

#[derive(Clone)]
enum OverlayBlockedFocusResume {
    RestoreOverlay,
    FocusTarget(Option<ComponentRef>),
}

#[derive(Clone)]
enum OverlayFocusRestoreState {
    Inactive,
    Eligible {
        overlay: OverlayEntryRef,
    },
    Blocked {
        overlay: OverlayEntryRef,
        blocked_by: ComponentRef,
        resume: OverlayBlockedFocusResume,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayFocusRestorePolicy {
    Clear,
    Preserve,
}

struct Osc11QueryState {
    settled: bool,
    result: Option<Option<RgbColor>>,
    deadline: Instant,
}

/// Pending OSC 11 background-color query.
#[derive(Clone)]
pub struct TerminalBackgroundQuery {
    state: Rc<RefCell<Osc11QueryState>>,
}

impl TerminalBackgroundQuery {
    pub fn is_settled(&self) -> bool {
        self.state.borrow().settled
    }

    /// `Some(color)` once settled; the inner value is `None` on timeout.
    pub fn result(&self) -> Option<Option<RgbColor>> {
        let state = self.state.borrow();
        state.settled.then_some(state.result.flatten())
    }
}

struct ColorSchemeQueryState {
    settled: bool,
    result: Option<TerminalColorScheme>,
    deadline: Instant,
    listener_id: Option<usize>,
}

/// Pending color-scheme query.
#[derive(Clone)]
pub struct TerminalColorSchemeQuery {
    state: Rc<RefCell<ColorSchemeQueryState>>,
}

impl TerminalColorSchemeQuery {
    pub fn is_settled(&self) -> bool {
        self.state.borrow().settled
    }

    pub fn result(&self) -> Option<Option<TerminalColorScheme>> {
        let state = self.state.borrow();
        state.settled.then_some(state.result)
    }
}

/// Renderer hooks used by the shared TUI core.
pub trait RendererApi {
    fn do_render(&self) -> Result<(), CallbackError>;
    fn reset_render_state(&self);
    fn mark_viewport_repaint_if_same_size(&self) {}
    fn before_terminal_start(&self) {}
    fn before_terminal_stop(&self);
    fn after_terminal_stop(&self) {}
    /// Stop output around `Terminal::stop`, published for cross-thread crashes.
    fn terminal_stop_output(&self) -> (JsString, JsString) {
        (JsString::default(), JsString::default())
    }
}

struct TuiBaseInner {
    terminal: Rc<RefCell<dyn Terminal>>,
    self_weak: std::cell::OnceCell<Weak<TuiBaseInner>>,
    renderer: RefCell<Option<Weak<dyn RendererApi>>>,
    children: RefCell<Vec<ComponentRef>>,
    focused_component: RefCell<Option<ComponentRef>>,
    deferred_focus_updates: RefCell<Vec<(ComponentRef, bool)>>,
    input_listeners: RefCell<Vec<(usize, TuiInputListener)>>,
    input_listener_handles: ListenerHandles<dyn Fn(&JsString) -> TuiInputListenerResult>,
    next_listener_id: Cell<usize>,
    on_debug: RefCell<Option<Rc<dyn Fn()>>>,
    invalidate_requested: Cell<bool>,
    render_requested: Cell<bool>,
    force_render_requested: Cell<bool>,
    /// Where the last frame left the terminal cursor; `None` after any other cursor change.
    placed_cursor: Cell<Option<PlacedCursor>>,
    immediate_render_scheduled: Cell<bool>,
    render_timer_scheduled: Cell<bool>,
    show_hardware_cursor: Cell<bool>,
    clear_on_shrink: Cell<bool>,
    termux_session: Cell<Option<bool>>,
    debug_redraw: Cell<Option<bool>>,
    full_redraw_count: Cell<usize>,
    stopped: Cell<bool>,
    pending_osc11_queries: RefCell<VecDeque<Rc<RefCell<Osc11QueryState>>>>,
    pending_osc11_replies: Cell<usize>,
    pending_color_scheme_queries: RefCell<Vec<Rc<RefCell<ColorSchemeQueryState>>>>,
    terminal_color_scheme_listeners: RefCell<Vec<(usize, ColorSchemeListener)>>,
    terminal_color_scheme_listener_handles: ListenerHandles<dyn Fn(TerminalColorScheme)>,
    terminal_color_scheme_notifications_enabled: Cell<bool>,
    log_directory: PathBuf,
    focus_order_counter: Cell<u64>,
    overlay_stack: RefCell<Vec<OverlayEntryRef>>,
    overlay_focus_restore: RefCell<OverlayFocusRestoreState>,
    fixed_cells: RefCell<Vec<Rc<RefCell<FixedCellState>>>>,
    render_generation: Cell<u64>,
    rendering: Cell<bool>,
    component_render_regions: RefCell<Vec<(usize, RenderRegionStateRef)>>,
}

/// Shared TUI core. Cheap to clone; all clones refer to the same state.
#[derive(Clone)]
pub struct TuiBase {
    inner: Rc<TuiBaseInner>,
}

struct OverlayLayout {
    width: usize,
    row: i64,
    col: i64,
    max_height: usize,
}

fn parse_size_value(value: Option<SizeValue>, reference_size: usize) -> Option<f64> {
    match value? {
        SizeValue::Absolute(value) => Some(value),
        SizeValue::Percent(percent) => Some((reference_size as f64 * percent / 100.0).floor()),
    }
}

fn resolve_anchor_row(anchor: OverlayAnchor, height: i64, avail_height: i64, margin_top: i64) -> i64 {
    match anchor {
        OverlayAnchor::TopLeft | OverlayAnchor::TopCenter | OverlayAnchor::TopRight => margin_top,
        OverlayAnchor::BottomLeft | OverlayAnchor::BottomCenter | OverlayAnchor::BottomRight => {
            margin_top + avail_height - height
        }
        OverlayAnchor::LeftCenter | OverlayAnchor::Center | OverlayAnchor::RightCenter => {
            margin_top + (avail_height - height).div_euclid(2)
        }
    }
}

fn resolve_anchor_col(anchor: OverlayAnchor, width: i64, avail_width: i64, margin_left: i64) -> i64 {
    match anchor {
        OverlayAnchor::TopLeft | OverlayAnchor::LeftCenter | OverlayAnchor::BottomLeft => margin_left,
        OverlayAnchor::TopRight | OverlayAnchor::RightCenter | OverlayAnchor::BottomRight => {
            margin_left + avail_width - width
        }
        OverlayAnchor::TopCenter | OverlayAnchor::Center | OverlayAnchor::BottomCenter => {
            margin_left + (avail_width - width).div_euclid(2)
        }
    }
}

/// Handle returned by [`TuiBase::show_overlay`].
#[derive(Clone)]
pub struct OverlayHandle {
    base: TuiBase,
    entry: OverlayEntryRef,
}

impl OverlayHandle {
    pub fn hide(&self) {
        self.base.remove_overlay(&self.entry);
    }

    pub fn set_hidden(&self, hidden: bool) {
        self.base.set_overlay_hidden(&self.entry, hidden);
    }

    pub fn is_hidden(&self) -> bool {
        self.entry.borrow().hidden
    }

    pub fn focus(&self) {
        self.base.focus_overlay(&self.entry);
    }

    /// Release focus without an explicit target.
    pub fn unfocus(&self) {
        self.base.unfocus_overlay(&self.entry, None);
    }

    /// Release focus to an explicit target (`None` clears focus).
    pub fn unfocus_to(&self, target: Option<ComponentRef>) {
        self.base.unfocus_overlay(&self.entry, Some(target));
    }

    pub fn is_focused(&self) -> bool {
        self.base.is_overlay_focused(&self.entry)
    }
}

/// Composite overlay content into a terminal line at a fixed column.
pub fn composite_tui_line(
    base_line: &JsString,
    overlay_line: &JsString,
    start_col: usize,
    overlay_width: usize,
    total_width: usize,
) -> JsString {
    if has_image_sequence(base_line.units()) {
        return base_line.clone();
    }
    let after_start = start_col + overlay_width;
    let base = extract_segments(
        base_line,
        start_col,
        after_start,
        total_width.saturating_sub(after_start),
        true,
    );
    let overlay = slice_with_width(overlay_line, 0, overlay_width, true);
    let before_pad = start_col.saturating_sub(base.before_width);
    let overlay_pad = overlay_width.saturating_sub(overlay.width);
    let actual_before_width = start_col.max(base.before_width);
    let actual_overlay_width = overlay_width.max(overlay.width);
    let after_target = total_width
        .saturating_sub(actual_before_width)
        .saturating_sub(actual_overlay_width);
    let after_pad = after_target.saturating_sub(base.after_width);
    let result = base.before
        + " ".repeat(before_pad)
        + SEGMENT_RESET
        + overlay.text
        + " ".repeat(overlay_pad)
        + SEGMENT_RESET
        + base.after
        + " ".repeat(after_pad);
    if visible_width(&result) <= total_width {
        result
    } else {
        slice_by_column(&result, 0, total_width, true)
    }
}

fn contains_component(root: &ComponentRef, target: &ComponentRef) -> bool {
    if same_component(root, target) {
        return true;
    }
    let children = {
        let mut root = root.borrow_mut();
        // Shared-handle adapters expose their children only through `render_region_children`.
        if let Some(children) = root.render_region_children() {
            Some(children)
        } else {
            root.as_any_mut()
                .and_then(|component| component.downcast_ref::<RootCompositor>())
                .map(super::root_compositor::RootCompositor::children)
        }
    };
    children.is_some_and(|children| children.iter().any(|child| contains_component(child, target)))
}

fn environment_flag(name: &str) -> bool {
    pi_js_compat::process_env::get(name).is_some_and(|value| value == "1")
}

fn default_log_directory() -> PathBuf {
    let home = pi_js_compat::process_env::get("HOME")
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .expect("the terminal home directory must resolve");
    home.join(".pi").join("agent")
}

fn find_upward_viewport_top_after_shrink(
    previous_line_count: usize,
    next_line_count: usize,
    height: usize,
    current_viewport_top: i64,
) -> Option<i64> {
    if next_line_count >= previous_line_count {
        return None;
    }
    let next_viewport_top = (next_line_count as i64 - height as i64).max(0);
    (next_viewport_top < current_viewport_top).then_some(next_viewport_top)
}

/// TUI renderer used by fixed cells and render regions (`TUI` in the source).
pub struct TuiRenderer {
    base: TuiBase,
    frame: RefCell<RenderFrameState>,
    cached_cursor_position: Cell<Option<CursorPosition>>,
    viewport_render_requested: Cell<bool>,
    scrollback_update_requested: Cell<bool>,
}

/// Renders children with fixed cells and overlays; extracts the cursor marker and applies
/// line resets.
fn compose_frame(base: &TuiBase, width: usize, height: usize) -> (Vec<JsString>, Option<CursorPosition>) {
    base.advance_render_generation();
    base.set_rendering(true);
    let mut new_lines = base.render_children(width);
    base.set_rendering(false);
    new_lines = base.apply_fixed_cells(new_lines);
    if base.has_overlay_entries() {
        new_lines = base.composite_overlays(new_lines, width, height);
    }
    let cursor_pos = TuiBase::extract_cursor_position(&mut new_lines, height);
    TuiBase::apply_line_resets(&mut new_lines);
    (new_lines, cursor_pos)
}

impl RendererApi for TuiRenderer {
    fn mark_viewport_repaint_if_same_size(&self) {
        let terminal = self.base.terminal();
        let (width, height) = {
            let terminal = terminal.borrow();
            (terminal.columns() as i64, terminal.rows() as i64)
        };
        let frame = self.frame.borrow();
        if frame.previous_width == width && frame.previous_height == height {
            self.viewport_render_requested.set(true);
        }
    }

    fn do_render(&self) -> Result<(), CallbackError> {
        if self.base.is_stopped() {
            return Ok(());
        }
        let repaint_viewport = self.viewport_render_requested.replace(false);
        let width = self.base.terminal().borrow().columns();
        let height = self.base.terminal().borrow().rows();
        let (new_lines, cursor_pos) = compose_frame(&self.base, width, height);
        if commit_rendered_frame(
            &self.base,
            &self.frame,
            &crate::tui::CommitFrame {
                variant: CommitVariant {
                    check_upward_shrink: true,
                    check_deleted_viewport: false,
                },
                new_lines: &new_lines,
                cursor_pos,
                width,
                height,
                allow_full_render: true,
                repaint_viewport,
                update_scrollback: self.scrollback_update_requested.replace(false),
            },
        )? {
            self.cached_cursor_position.set(cursor_pos);
        }
        Ok(())
    }

    fn reset_render_state(&self) {
        self.frame.borrow_mut().reset_for_renderer();
        self.cached_cursor_position.set(None);
    }

    fn before_terminal_stop(&self) {
        let sequence = frame_stop_sequence(&self.frame.borrow());
        self.base.terminal().borrow_mut().write(&sequence);
    }

    fn terminal_stop_output(&self) -> (JsString, JsString) {
        (frame_stop_sequence(&self.frame.borrow()), JsString::default())
    }
}

impl TuiExt for TuiRenderer {
    fn base(&self) -> &TuiBase {
        &self.base
    }
}

pub(crate) fn frame_stop_sequence(frame: &RenderFrameState) -> JsString {
    if frame.previous_lines.is_empty() {
        return JsString::default();
    }
    let mut sequence = JsString::default();
    let line_diff = frame.previous_lines.len() as i64 - frame.hardware_cursor_row;
    if line_diff > 0 {
        sequence.push_str(format!("\x1b[{line_diff}B"));
    } else if line_diff < 0 {
        sequence.push_str(format!("\x1b[{}A", -line_diff));
    }
    sequence.push_str("\r\n");
    sequence
}

struct FlowRenderFrame {
    lines: Vec<JsString>,
    rect: RenderRegionRect,
    bottom_row: i64,
    height_delta: i64,
    bottom_delta: i64,
}

struct FlowRenderStateUpdates {
    placements: Vec<RenderRegionPlacementUpdate>,
    fixed_cells: Vec<FixedCellPlacementUpdate>,
    cursor_position: Option<CursorPosition>,
}

struct RenderRegionPlacementUpdate {
    state: RenderRegionStateRef,
    rect: RenderRegionRect,
    flow_layout: Option<FlowRenderRegionLayout>,
}

struct FixedCellPlacementUpdate {
    state: Rc<RefCell<FixedCellState>>,
    row: i64,
}

impl Component for TuiRenderer {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.base.render_children(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.base.invalidate_all();
    }
}

#[cfg(test)]
mod mounted_component_tests {
    use super::*;

    /// Shared-handle adapter that exposes its children only through `render_region_children`.
    struct SharedChildren(Rc<RefCell<Container>>);

    impl Component for SharedChildren {
        fn render(&mut self, width: usize) -> Vec<JsString> {
            self.0.borrow_mut().render(width)
        }

        fn render_region_children(&self) -> Option<Vec<ComponentRef>> {
            Some(self.0.borrow().children().to_vec())
        }
    }

    #[test]
    fn children_of_shared_container_adapters_count_as_mounted() {
        let control = component(crate::components::spacer::Spacer::new(1));
        let shared = Rc::new(RefCell::new(Container::new()));
        shared.borrow_mut().add_child(Rc::clone(&control));
        let root = component(SharedChildren(shared));
        assert!(contains_component(&root, &control));
    }
}
