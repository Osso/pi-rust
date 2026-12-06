//! Ported from `packages/tui/src/tui.ts`.
//!
//! The frozen `Container` and `TUI` are represented by [`TuiBase`] and
//! [`TuiRenderer`], with [`RendererApi`] as an internal lifecycle seam. Components
//! are `Rc<RefCell<dyn Component>>` handles, which preserves the object identity
//! the source relies on for focus, overlays, fixed cells, and render regions.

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
use crate::terminal_image::{delete_kitty_image, get_capabilities, is_image_line, set_cell_dimensions};
use crate::utils::{extract_segments, normalize_terminal_output, slice_by_column, slice_with_width, visible_width};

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

    /// Optional frozen component lifecycle hook.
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

/// Container of child components.
#[derive(Default)]
pub struct Container {
    children: Vec<ComponentRef>,
}

type ListenerHandles<T> = RefCell<HashMap<usize, Weak<T>>>;

// Insertion IDs order live dispatch; unsubscribe handles retain callback identity.
fn register_listener<T: ?Sized>(
    listeners: &RefCell<Vec<(usize, Rc<T>)>>,
    handles: &ListenerHandles<T>,
    next_id: &Cell<usize>,
    listener: Rc<T>,
) -> usize {
    let mut listeners = listeners.borrow_mut();
    if let Some((id, _)) = listeners
        .iter()
        .find(|(_, registered)| Rc::ptr_eq(registered, &listener))
    {
        return *id;
    }
    let id = next_id.get();
    next_id.set(id + 1);
    handles.borrow_mut().insert(id, Rc::downgrade(&listener));
    listeners.push((id, listener));
    id
}

fn remove_listener<T: ?Sized>(listeners: &RefCell<Vec<(usize, Rc<T>)>>, handles: &ListenerHandles<T>, id: usize) {
    let Some(listener) = handles.borrow().get(&id).and_then(Weak::upgrade) else {
        return;
    };
    listeners
        .borrow_mut()
        .retain(|(_, registered)| !Rc::ptr_eq(registered, &listener));
}

fn next_listener<T: ?Sized>(
    listeners: &RefCell<Vec<(usize, Rc<T>)>>,
    previous_id: Option<usize>,
) -> Option<(usize, Rc<T>)> {
    listeners
        .borrow()
        .iter()
        .find(|(id, _)| previous_id.is_none_or(|previous| *id > previous))
        .cloned()
}

impl Container {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_children(children: Vec<ComponentRef>) -> Self {
        Self { children }
    }

    pub fn add_child(&mut self, component: ComponentRef) {
        self.children.push(component);
    }

    /// Insert a child at `index`, clamped to the current length.
    pub fn insert_child(&mut self, index: usize, component: ComponentRef) {
        let index = index.min(self.children.len());
        self.children.insert(index, component);
    }

    pub fn remove_child(&mut self, component: &ComponentRef) {
        if let Some(index) = self.children.iter().position(|child| same_component(child, component)) {
            self.children.remove(index);
        }
    }

    pub fn clear(&mut self) {
        self.children.clear();
    }

    pub fn children(&self) -> &[ComponentRef] {
        &self.children
    }

    pub fn render_children(&mut self, width: usize) -> Vec<JsString> {
        let mut lines = Vec::new();
        for child in &self.children {
            lines.extend(child.borrow_mut().render(width));
        }
        lines
    }

    pub fn invalidate_children(&mut self) {
        for child in &self.children {
            child.borrow_mut().invalidate();
        }
    }
}

impl Component for Container {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.render_children(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.invalidate_children();
    }

    fn as_container(&self) -> Option<&Container> {
        Some(self)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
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

impl SizeValue {
    /// Parse a percentage string like `"50%"`. Absolute numbers are constructed directly.
    pub fn parse_percent(value: &str) -> Option<Self> {
        let body = value.strip_suffix('%')?;
        let parsed = parse_decimal(body)?;
        Some(SizeValue::Percent(parsed))
    }
}

fn parse_decimal(value: &str) -> Option<f64> {
    if value.is_empty() {
        return None;
    }
    let mut dots = 0;
    for character in value.chars() {
        if character == '.' {
            dots += 1;
            if dots > 1 {
                return None;
            }
        } else if !character.is_ascii_digit() {
            return None;
        }
    }
    if value.starts_with('.') || value.ends_with('.') {
        return None;
    }
    value.parse().ok()
}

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

#[derive(Debug, Default)]
pub(crate) struct FixedCellState {
    pub(crate) row: Option<i64>,
    pub(crate) col: Option<i64>,
    pub(crate) value: JsString,
    pub(crate) disposed: bool,
}

/// Handle for updating one terminal cell without re-rendering the tree.
#[derive(Clone)]
pub struct FixedCell {
    pub(crate) state: Rc<RefCell<FixedCellState>>,
    pub(crate) writer: FixedCellWriter,
}

#[derive(Clone)]
pub(crate) enum FixedCellWriter {
    Immediate(Weak<TuiRenderer>),
}

impl FixedCell {
    pub fn place(&self, row: i64, col: i64) {
        let mut state = self.state.borrow_mut();
        if state.disposed {
            return;
        }
        state.row = Some(row);
        state.col = Some(col);
    }

    pub fn clear(&self) {
        let mut state = self.state.borrow_mut();
        state.row = None;
        state.col = None;
    }

    pub fn update(&self, value: impl Into<JsString>) -> bool {
        let value = value.into();
        {
            let mut state = self.state.borrow_mut();
            if state.disposed {
                return false;
            }
            state.value = value.clone();
        }
        match &self.writer {
            FixedCellWriter::Immediate(renderer) => match renderer.upgrade() {
                Some(renderer) => renderer.write_fixed_cell(&self.state),
                None => false,
            },
        }
    }

    pub fn dispose(&self) {
        let mut state = self.state.borrow_mut();
        state.disposed = true;
        let state_ptr = Rc::as_ptr(&self.state);
        drop(state);
        let owner = match &self.writer {
            FixedCellWriter::Immediate(renderer) => renderer.upgrade().map(|renderer| renderer.base.clone()),
        };
        if let Some(base) = owner {
            base.unregister_fixed_cell(&self.state);
        }
        let _ = state_ptr;
    }
}

#[derive(Default)]
pub(crate) struct RenderRegionState {
    pub(crate) component: Option<ComponentRef>,
    pub(crate) rect: Option<RenderRegionRect>,
    pub(crate) flow_layout: Option<FlowRenderRegionLayout>,
    pub(crate) generation: Option<u64>,
    pub(crate) components: Vec<ComponentRef>,
    pub(crate) disposed: bool,
}

pub(crate) type RenderRegionStateRef = Rc<RefCell<RenderRegionState>>;

/// Full-width region whose contents can be rewritten without a root render.
pub struct RenderRegion {
    pub(crate) state: RenderRegionStateRef,
    pub(crate) writer: RegionWriter,
}

pub(crate) enum RegionWriter {
    Immediate(Weak<TuiRenderer>),
}

impl RenderRegion {
    pub fn place(&self, rect: RenderRegionRect) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.place_render_region(&self.state, rect);
                }
            }
        }
    }

    pub fn clear(&self) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.clear_render_region(&self.state);
                }
            }
        }
    }

    /// Attempt a partial update without scheduling a root render on failure.
    pub fn try_render(&self) -> Result<bool, CallbackError> {
        match &self.writer {
            RegionWriter::Immediate(renderer) => match renderer.upgrade() {
                Some(renderer) => renderer.try_render_region(&self.state),
                None => Ok(false),
            },
        }
    }

    pub fn request_render(&self) -> Result<bool, CallbackError> {
        match &self.writer {
            RegionWriter::Immediate(renderer) => match renderer.upgrade() {
                Some(renderer) => renderer.request_render_region(&self.state),
                None => Ok(false),
            },
        }
    }

    pub fn dispose(&self) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.dispose_render_region(&self.state);
                }
            }
        }
    }
}

/// Flow render region with viewport-relative bottom tracking.
pub struct FlowRenderRegion {
    pub(crate) state: RenderRegionStateRef,
    pub(crate) writer: RegionWriter,
}

impl FlowRenderRegion {
    pub fn place(&self, layout: FlowRenderRegionLayout) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.place_flow_render_region(&self.state, layout);
                }
            }
        }
    }

    pub fn clear(&self) {
        RenderRegion {
            state: Rc::clone(&self.state),
            writer: match &self.writer {
                RegionWriter::Immediate(renderer) => RegionWriter::Immediate(renderer.clone()),
            },
        }
        .clear();
    }

    pub fn request_render(&self) -> Result<bool, CallbackError> {
        RenderRegion {
            state: Rc::clone(&self.state),
            writer: match &self.writer {
                RegionWriter::Immediate(renderer) => RegionWriter::Immediate(renderer.clone()),
            },
        }
        .request_render()
    }

    pub fn dispose(&self) {
        RenderRegion {
            state: Rc::clone(&self.state),
            writer: match &self.writer {
                RegionWriter::Immediate(renderer) => RegionWriter::Immediate(renderer.clone()),
            },
        }
        .dispose();
    }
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

    fn renderer(&self) -> Option<Rc<dyn RendererApi>> {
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

    fn is_termux_session(&self) -> bool {
        self.inner
            .termux_session
            .get()
            .unwrap_or_else(|| pi_js_compat::process_env::get("TERMUX_VERSION").is_some_and(|value| !value.is_empty()))
    }

    fn debug_redraw(&self) -> bool {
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

    fn request_immediate_render(&self) {
        self.cancel_render_timer();
        self.inner.render_requested.set(true);
        if self.inner.immediate_render_scheduled.get() {
            return;
        }
        self.inner.immediate_render_scheduled.set(true);
    }

    fn cancel_render_timer(&self) {
        self.inner.render_timer_scheduled.set(false);
    }

    fn schedule_render(&self) {
        if self.inner.stopped.get() || self.inner.render_timer_scheduled.get() || !self.inner.render_requested.get() {
            return;
        }
        self.inner.render_timer_scheduled.set(true);
    }

    fn render_pending_state(&self) -> Result<(), CallbackError> {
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

    fn render_generation(&self) -> u64 {
        self.inner.render_generation.get()
    }

    fn advance_render_generation(&self) -> u64 {
        self.inner.render_generation.set(self.inner.render_generation.get() + 1);
        self.inner.render_generation.get()
    }

    fn is_rendering(&self) -> bool {
        self.inner.rendering.get()
    }

    fn set_rendering(&self, rendering: bool) {
        self.inner.rendering.set(rendering);
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.inner.stopped.get()
    }

    fn is_render_requested(&self) -> bool {
        self.inner.render_requested.get()
    }

    pub(crate) fn increment_full_redraws(&self) {
        self.inner.full_redraw_count.set(self.inner.full_redraw_count.get() + 1);
    }

    fn log_directory(&self) -> &PathBuf {
        &self.inner.log_directory
    }

    fn fixed_cells(&self) -> Vec<Rc<RefCell<FixedCellState>>> {
        self.inner.fixed_cells.borrow().clone()
    }

    pub(crate) fn register_fixed_cell(&self, state: Rc<RefCell<FixedCellState>>) {
        self.inner.fixed_cells.borrow_mut().push(state);
    }

    fn unregister_fixed_cell(&self, state: &Rc<RefCell<FixedCellState>>) {
        let pointer = Rc::as_ptr(state);
        self.inner
            .fixed_cells
            .borrow_mut()
            .retain(|candidate| Rc::as_ptr(candidate) != pointer);
    }

    fn region_state_for(&self, component: &ComponentRef) -> Option<RenderRegionStateRef> {
        let id = component_id(component);
        self.inner
            .component_render_regions
            .borrow()
            .iter()
            .find(|(candidate, _)| *candidate == id)
            .map(|(_, state)| Rc::clone(state))
    }

    fn set_region_state(&self, component: &ComponentRef, state: RenderRegionStateRef) {
        let id = component_id(component);
        let mut regions = self.inner.component_render_regions.borrow_mut();
        if let Some((_, existing)) = regions.iter_mut().find(|(candidate, _)| *candidate == id) {
            *existing = state;
        } else {
            regions.push((id, state));
        }
    }

    fn remove_region_state(&self, component: &ComponentRef, state: &RenderRegionStateRef) {
        let id = component_id(component);
        let pointer = Rc::as_ptr(state);
        self.inner
            .component_render_regions
            .borrow_mut()
            .retain(|(candidate, candidate_state)| *candidate != id || Rc::as_ptr(candidate_state) != pointer);
    }

    fn region_states(&self) -> Vec<RenderRegionStateRef> {
        let mut states: Vec<RenderRegionStateRef> = Vec::new();
        for (_, state) in self.inner.component_render_regions.borrow().iter() {
            if !states.iter().any(|existing| Rc::ptr_eq(existing, state)) {
                states.push(Rc::clone(state));
            }
        }
        states
    }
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
    if is_image_line(base_line) {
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
                .map(|compositor| compositor.children())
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

/// Shared TUI surface.
pub trait TuiExt: RendererApi + Sized {
    fn base(&self) -> &TuiBase;

    fn terminal(&self) -> Rc<RefCell<dyn Terminal>> {
        self.base().terminal()
    }

    fn full_redraws(&self) -> usize {
        self.base().full_redraws()
    }

    fn add_child(&self, component: ComponentRef) {
        self.base().add_child(component);
    }

    fn remove_child(&self, component: &ComponentRef) {
        self.base().remove_child(component);
    }

    fn clear(&self) {
        self.base().clear_children();
    }

    fn invalidate(&self) {
        self.base().invalidate_all();
    }

    fn get_show_hardware_cursor(&self) -> bool {
        self.base().get_show_hardware_cursor()
    }

    fn set_show_hardware_cursor(&self, enabled: bool) {
        self.base().set_show_hardware_cursor(enabled);
    }

    fn get_clear_on_shrink(&self) -> bool {
        self.base().get_clear_on_shrink()
    }

    fn set_clear_on_shrink(&self, enabled: bool) {
        self.base().set_clear_on_shrink(enabled);
    }

    fn set_termux_session(&self, enabled: bool) {
        self.base().set_termux_session(enabled);
    }

    fn set_debug_redraw(&self, enabled: bool) {
        self.base().set_debug_redraw(enabled);
    }

    fn get_focused_component(&self) -> Option<ComponentRef> {
        self.base().get_focused_component()
    }

    fn set_on_debug(&self, handler: Rc<dyn Fn()>) {
        self.base().set_on_debug(handler);
    }

    fn set_focus(&self, component: Option<ComponentRef>) {
        self.base().set_focus(component);
    }

    fn show_overlay(&self, component: ComponentRef, options: Option<OverlayOptions>) -> OverlayHandle {
        self.base().show_overlay(component, options)
    }

    fn hide_overlay(&self) {
        self.base().hide_overlay();
    }

    fn has_overlay(&self) -> bool {
        self.base().has_overlay()
    }

    fn start(&self) -> Result<(), CallbackError> {
        self.base().start()
    }

    fn stop(&self) -> Result<(), CallbackError> {
        self.base().stop()
    }

    fn render_now(&self, force: bool) -> Result<(), CallbackError> {
        self.base().render_now(force)
    }

    fn request_render(&self, force: bool) {
        self.base().request_render(force);
    }

    fn flush_pending(&self) -> Result<(), CallbackError> {
        self.base().flush_pending()
    }

    fn process_events(&self) {
        self.base().process_events();
    }

    fn add_input_listener(&self, listener: TuiInputListener) -> usize {
        self.base().add_input_listener(listener)
    }

    fn remove_input_listener(&self, id: usize) {
        self.base().remove_input_listener(id);
    }

    fn on_terminal_color_scheme_change(&self, listener: ColorSchemeListener) -> usize {
        self.base().on_terminal_color_scheme_change(listener)
    }

    fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
        self.base().set_terminal_color_scheme_notifications(enabled);
    }

    fn query_terminal_background_color(&self, timeout: Duration) -> TerminalBackgroundQuery {
        self.base().query_terminal_background_color(timeout)
    }

    fn query_terminal_color_scheme(&self, timeout: Duration) -> TerminalColorSchemeQuery {
        self.base().query_terminal_color_scheme(timeout)
    }
}

/// TUI renderer used by fixed cells and render regions (`TUI` in the source).
pub struct TuiRenderer {
    base: TuiBase,
    frame: RefCell<RenderFrameState>,
    cached_cursor_position: Cell<Option<CursorPosition>>,
    viewport_render_requested: Cell<bool>,
}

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
        let state = Rc::new(RefCell::new(RenderRegionState {
            component: Some(component),
            ..RenderRegionState::default()
        }));
        FlowRenderRegion {
            state,
            writer: RegionWriter::Immediate(Rc::downgrade(self)),
        }
    }

    pub fn request_component_render(&self, component: &ComponentRef) -> Result<bool, CallbackError> {
        match self.base.region_state_for(component) {
            Some(state) => self.request_render_region(&state),
            None => {
                self.base.request_render(false);
                Ok(false)
            }
        }
    }

    fn place_render_region(&self, state: &RenderRegionStateRef, rect: RenderRegionRect) {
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

    fn place_flow_render_region(&self, state: &RenderRegionStateRef, layout: FlowRenderRegionLayout) {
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

    fn clear_render_region(&self, state: &RenderRegionStateRef) {
        self.unmap_render_region_components(state);
        let mut state = state.borrow_mut();
        state.rect = None;
        state.flow_layout = None;
        state.generation = None;
    }

    fn dispose_render_region(&self, state: &RenderRegionStateRef) {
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

    fn request_render_region(&self, state: &RenderRegionStateRef) -> Result<bool, CallbackError> {
        if self.try_render_region(state)? {
            return Ok(true);
        }
        self.base.request_render(false);
        Ok(false)
    }

    fn try_render_region(&self, state: &RenderRegionStateRef) -> Result<bool, CallbackError> {
        let flow = state.borrow().flow_layout;
        match flow {
            Some(_) => self.write_flow_render_region(state),
            None => Ok(self.write_render_region(state)),
        }
    }

    fn write_fixed_cell(&self, state: &Rc<RefCell<FixedCellState>>) -> bool {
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
            crate::tui::CommitFrame {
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
            if frame.previous_lines.iter().skip(start).any(is_image_line) {
                return None;
            }
        }
        let component = state.borrow().component.clone()?;
        let rendered_lines = component.borrow_mut().render(rect.width);
        if rendered_lines.len() < rect.height {
            return None;
        }
        let tail_lines = self.prepare_flow_render_region_lines(&rendered_lines, rect.width)?;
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
        self.base.apply_line_resets(&mut gap_lines);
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
        let row = self.shift_flow_row(cursor_position.row as i64, layout, height_delta, bottom_delta)?;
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
                self.shift_render_region_rect(rect, layout, height_delta, bottom_delta)?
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
        &self,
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
            let shifted = self.shift_flow_row(row, layout, height_delta, bottom_delta)?;
            updates.push(FixedCellPlacementUpdate { state, row: shifted });
        }
        Some(updates)
    }

    fn shift_flow_row(
        &self,
        row: i64,
        layout: FlowRenderRegionLayout,
        height_delta: i64,
        bottom_delta: i64,
    ) -> Option<i64> {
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

    fn prepare_flow_render_region_lines(&self, lines: &[JsString], width: usize) -> Option<Vec<JsString>> {
        if lines
            .iter()
            .any(|line| line.contains(CURSOR_MARKER) || is_image_line(line) || visible_width(line) > width)
        {
            return None;
        }
        let mut lines = lines.to_vec();
        self.base.apply_line_resets(&mut lines);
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
        if previous_lines.iter().any(is_image_line) {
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
        if lines
            .iter()
            .any(|line| line.contains(CURSOR_MARKER) || is_image_line(line) || visible_width(line) > rect.width)
        {
            return None;
        }
        let mut lines = self.apply_fixed_cells_to_region(lines, rect.row);
        self.base.apply_line_resets(&mut lines);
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
        self.base.advance_render_generation();
        self.base.set_rendering(true);
        let mut new_lines = self.base.render_children(width);
        self.base.set_rendering(false);
        new_lines = self.base.apply_fixed_cells(&new_lines);
        if self.base.has_overlay_entries() {
            new_lines = self.base.composite_overlays(new_lines, width, height);
        }
        let cursor_pos = self.base.extract_cursor_position(&mut new_lines, height);
        self.base.apply_line_resets(&mut new_lines);
        if commit_rendered_frame(
            &self.base,
            &self.frame,
            crate::tui::CommitFrame {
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
