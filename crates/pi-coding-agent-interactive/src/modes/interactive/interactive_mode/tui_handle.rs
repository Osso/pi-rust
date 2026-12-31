//! Interactive TUI handle, renderer and shared component adapters.

use super::*;

/// Active terminal renderer (`createInteractiveTui`).
pub enum Renderer {
    Main(Rc<TUI>),
}

impl Renderer {
    /// Clones the renderer handle so callers never hold the `RefCell` borrow
    /// across a call that can re-enter the mode (for example input handlers
    /// that switch TUI mode).
    fn clone_ref(&self) -> Self {
        match self {
            Self::Main(tui) => Self::Main(Rc::clone(tui)),
        }
    }

    pub fn terminal(&self) -> Rc<RefCell<dyn Terminal>> {
        match self {
            Self::Main(tui) => TuiExt::terminal(tui.as_ref()),
        }
    }

    pub fn start(&self) -> Result<(), CallbackError> {
        match self {
            Self::Main(tui) => TuiExt::start(tui.as_ref()),
        }
    }

    pub fn stop(&self) -> Result<(), CallbackError> {
        match self {
            Self::Main(tui) => TuiExt::stop(tui.as_ref()),
        }
    }
}

/// `InteractiveTuiOptions`.
pub struct InteractiveTuiOptions {
    pub show_hardware_cursor: bool,
    pub log_directory: JsString,
    pub terminal: Option<Rc<RefCell<dyn Terminal>>>,
}

/// Composition root for selecting the interactive terminal renderer.
pub fn create_interactive_tui(options: InteractiveTuiOptions) -> Renderer {
    let terminal = options
        .terminal
        .unwrap_or_else(|| Rc::new(RefCell::new(ProcessTerminal::new())));
    Renderer::Main(TUI::with_options(
        terminal,
        Some(options.show_hardware_cursor),
        Some(PathBuf::from(encode_node_utf8(&options.log_directory))),
    ))
}

/// Stable TUI handle shared by the mode and its components.
pub struct InteractiveTuiHandle {
    renderer: RefCell<Renderer>,
}

impl ModelSelectorUi for InteractiveTuiHandle {
    fn request_render(&self) {
        InteractiveTuiHandle::request_render(self);
    }
}

impl InteractiveTuiHandle {
    /// Clone the active renderer out of the cell so dispatching input or
    /// rendering cannot re-enter the `RefCell` borrow.
    pub(super) fn renderer(&self) -> Renderer {
        match &*self.renderer.borrow() {
            Renderer::Main(tui) => Renderer::Main(Rc::clone(tui)),
        }
    }

    pub fn new(renderer: Renderer) -> Rc<Self> {
        Rc::new(Self {
            renderer: RefCell::new(renderer),
        })
    }

    pub fn terminal(&self) -> Rc<RefCell<dyn Terminal>> {
        self.renderer.borrow().clone_ref().terminal()
    }

    pub fn add_child(&self, child: ComponentRef) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::add_child(tui.as_ref(), child),
        }
    }

    pub fn clear(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::clear(tui.as_ref()),
        }
    }

    pub fn set_focus(&self, component: Option<ComponentRef>) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::set_focus(tui.as_ref(), component),
        }
    }

    pub fn get_focused_component(&self) -> Option<ComponentRef> {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::get_focused_component(tui.as_ref()),
        }
    }

    pub fn request_render(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::request_render(tui.as_ref(), false),
        }
    }

    pub(super) fn request_scrollback_update(&self) {
        match self.renderer() {
            Renderer::Main(tui) => tui.request_scrollback_update(),
        }
    }

    pub fn request_component_render(&self, component: &ComponentRef) -> Result<bool, CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => tui.request_component_render(component),
        }
    }

    pub fn render_now(&self) -> Result<(), CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::render_now(tui.as_ref(), true),
        }
    }

    /// Invalidate the live tree before the next render, not from an input callback.
    pub fn invalidate(&self) {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().request_invalidation(),
        }
    }

    pub fn start(&self) -> Result<(), CallbackError> {
        self.renderer.borrow().clone_ref().start()
    }

    pub fn stop(&self) -> Result<(), CallbackError> {
        self.renderer.borrow().clone_ref().stop()
    }

    pub fn flush_pending(&self) -> Result<(), CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::flush_pending(tui.as_ref()),
        }
    }

    pub fn process_events(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::process_events(tui.as_ref()),
        }
    }

    pub(super) async fn process_events_with_async(&self, after_event: impl AsyncFnMut() -> bool) {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().process_events_with_async(after_event).await,
        }
    }

    /// Waits for terminal input or a resize; forever when the terminal does not report them.
    pub(super) async fn wait_for_input(&self) {
        let signal = match self.renderer() {
            Renderer::Main(tui) => tui.base().terminal().borrow().input_signal(),
        };
        match signal {
            Some(signal) => signal.notified().await,
            None => std::future::pending().await,
        }
    }

    pub(super) fn has_pending_render(&self) -> bool {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().has_pending_render(),
        }
    }

    pub(super) fn flush_pending_renders(&self) -> Result<(), CallbackError> {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().flush_pending_renders(),
        }
    }

    pub fn get_show_hardware_cursor(&self) -> bool {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::get_show_hardware_cursor(tui.as_ref()),
        }
    }

    pub fn get_clear_on_shrink(&self) -> bool {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::get_clear_on_shrink(tui.as_ref()),
        }
    }

    pub fn set_show_hardware_cursor(&self, enabled: bool) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::set_show_hardware_cursor(tui.as_ref(), enabled),
        }
    }

    pub fn set_clear_on_shrink(&self, enabled: bool) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::set_clear_on_shrink(tui.as_ref(), enabled),
        }
    }

    pub fn request_render_force(&self) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::request_render(tui.as_ref(), true),
        }
    }

    pub fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::set_terminal_color_scheme_notifications(tui.as_ref(), enabled),
        }
    }

    pub fn on_terminal_color_scheme_change(
        &self,
        listener: Rc<dyn Fn(pi_tui::terminal_colors::TerminalColorScheme)>,
    ) -> usize {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => TuiExt::on_terminal_color_scheme_change(tui.as_ref(), listener),
        }
    }

    pub fn remove_terminal_color_scheme_listener(&self, id: usize) {
        let renderer = self.renderer.borrow().clone_ref();
        match &renderer {
            Renderer::Main(tui) => tui.base().remove_terminal_color_scheme_listener(id),
        }
    }

    pub fn query_terminal_background_color(
        &self,
        timeout: Duration,
    ) -> Option<Option<pi_tui::terminal_colors::RgbColor>> {
        let renderer = self.renderer.borrow().clone_ref();
        let query = match &renderer {
            Renderer::Main(tui) => TuiExt::query_terminal_background_color(tui.as_ref(), timeout),
        };
        self.wait_for_terminal_query(|| query.result())
    }

    pub fn query_terminal_color_scheme(
        &self,
        timeout: Duration,
    ) -> Option<Option<pi_tui::terminal_colors::TerminalColorScheme>> {
        let renderer = self.renderer.borrow().clone_ref();
        let query = match &renderer {
            Renderer::Main(tui) => TuiExt::query_terminal_color_scheme(tui.as_ref(), timeout),
        };
        self.wait_for_terminal_query(|| query.result())
    }

    fn wait_for_terminal_query<T>(&self, result: impl Fn() -> Option<T>) -> Option<T> {
        loop {
            self.process_events();
            if let Some(value) = result() {
                return Some(value);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn show_overlay(&self, component: ComponentRef, options: Option<OverlayOptions>) -> OverlayHandle {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::show_overlay(tui.as_ref(), component, options),
        }
    }

    pub fn hide_overlay(&self) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::hide_overlay(tui.as_ref()),
        }
    }

    pub fn has_overlay_entries(&self) -> bool {
        match self.renderer() {
            Renderer::Main(tui) => tui.base().has_overlay_entries(),
        }
    }

    pub fn add_input_listener(&self, listener: Rc<dyn Fn(&JsString) -> TuiInputListenerResult>) -> usize {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::add_input_listener(tui.as_ref(), listener),
        }
    }

    pub fn remove_input_listener(&self, id: usize) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::remove_input_listener(tui.as_ref(), id),
        }
    }

    pub fn set_on_debug(&self, handler: Rc<dyn Fn()>) {
        match self.renderer() {
            Renderer::Main(tui) => TuiExt::set_on_debug(tui.as_ref(), handler),
        }
    }

    pub fn create_flow_render_region(&self, component: ComponentRef) -> Option<FlowRenderRegion> {
        match self.renderer() {
            Renderer::Main(tui) => Some(TUI::create_flow_render_region(&tui, component)),
        }
    }

    pub fn create_render_region(&self, component: ComponentRef) -> Option<RenderRegion> {
        match self.renderer() {
            Renderer::Main(tui) => Some(TUI::create_render_region(&tui, component)),
        }
    }
}

/// Local host wrapper because `EditorHost` cannot be implemented for `Rc<T>`.
pub struct InteractiveTuiHost(pub Rc<InteractiveTuiHandle>);

impl pi_tui::components::editor::EditorHost for InteractiveTuiHost {
    fn terminal_rows(&self) -> usize {
        self.0.terminal().borrow().rows()
    }

    fn request_render(&self) {
        InteractiveTuiHandle::request_render(self.0.as_ref());
    }

    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        match &*self.0.renderer.borrow() {
            Renderer::Main(tui) => Rc::new(TUI::create_fixed_cell(tui)),
        }
    }
}

impl ExtensionEditorHost for InteractiveTuiHost {
    fn suspend(&self) -> Result<(), CallbackError> {
        self.0.stop()
    }

    fn resume(&self) -> Result<(), CallbackError> {
        self.0.start()
    }

    fn request_forced_render(&self) {
        match &*self.0.renderer.borrow() {
            Renderer::Main(tui) => TuiExt::request_render(tui.as_ref(), true),
        }
    }
}

/// `TUI` surface consumed by the interactive theme controller.
pub(super) struct InteractiveThemeUi(pub(super) Rc<InteractiveTuiHandle>);

impl crate::modes::interactive::theme::ThemeUi for InteractiveThemeUi {
    fn invalidate(&self) {
        self.0.invalidate();
    }

    fn request_render(&self) {
        self.0.request_render();
    }

    fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
        self.0.set_terminal_color_scheme_notifications(enabled);
    }

    fn on_terminal_color_scheme_change(
        &self,
        listener: Rc<dyn Fn(crate::modes::interactive::theme::TerminalTheme)>,
    ) -> usize {
        self.0.on_terminal_color_scheme_change(Rc::new(move |scheme| {
            let theme = match scheme {
                pi_tui::terminal_colors::TerminalColorScheme::Dark => {
                    crate::modes::interactive::theme::TerminalTheme::Dark
                }
                pi_tui::terminal_colors::TerminalColorScheme::Light => {
                    crate::modes::interactive::theme::TerminalTheme::Light
                }
            };
            listener(theme);
        }))
    }

    fn query_terminal_background_color(
        &self,
        timeout: Duration,
    ) -> Result<Option<pi_tui::terminal_colors::RgbColor>, crate::modes::interactive::theme::ThemeQueryError> {
        Ok(self.0.query_terminal_background_color(timeout).flatten())
    }

    fn query_terminal_color_scheme(
        &self,
        timeout: Duration,
    ) -> Option<
        Result<
            Option<crate::modes::interactive::theme::TerminalTheme>,
            crate::modes::interactive::theme::ThemeQueryError,
        >,
    > {
        Some(Ok(self.0.query_terminal_color_scheme(timeout).flatten().map(
            |scheme| match scheme {
                pi_tui::terminal_colors::TerminalColorScheme::Dark => {
                    crate::modes::interactive::theme::TerminalTheme::Dark
                }
                pi_tui::terminal_colors::TerminalColorScheme::Light => {
                    crate::modes::interactive::theme::TerminalTheme::Light
                }
            },
        )))
    }
}

/// Component adapter so the mode can hold a typed container and mount it.
pub struct SharedContainer(pub Rc<RefCell<Container>>);

impl SharedContainer {
    pub fn create() -> (Rc<RefCell<Container>>, ComponentRef) {
        let container = Rc::new(RefCell::new(Container::new()));
        let component = component(SharedContainer(Rc::clone(&container)));
        (container, component)
    }
}

impl Component for SharedContainer {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.0.borrow_mut().invalidate();
    }

    fn render_region_children(&self) -> Option<Vec<ComponentRef>> {
        Some(self.0.borrow().children().to_vec())
    }
}

/// Adapter mounting the login dialog while the auth bridge mutates it.
pub struct SharedLoginDialog(pub Rc<RefCell<LoginDialogComponent>>);

impl Component for SharedLoginDialog {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0
            .try_borrow_mut()
            .map(|mut dialog| dialog.render(width))
            .unwrap_or_default()
    }

    fn handle_input(&mut self, data: &JsString) {
        if let Ok(mut dialog) = self.0.try_borrow_mut() {
            dialog.handle_input(data);
        }
    }

    fn invalidate(&mut self) {
        if let Ok(mut dialog) = self.0.try_borrow_mut() {
            dialog.invalidate();
        }
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Focusable for SharedLoginDialog {
    fn focused(&self) -> bool {
        self.0.try_borrow().is_ok_and(|dialog| dialog.focused())
    }

    fn set_focused(&mut self, focused: bool) {
        if let Ok(mut dialog) = self.0.try_borrow_mut() {
            dialog.set_focused(focused);
        }
    }
}

/// Adapter mounting the share loader while the command mutates it.
pub struct SharedBorderedLoader(pub Rc<RefCell<BorderedLoader>>);

impl Component for SharedBorderedLoader {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0
            .try_borrow_mut()
            .map(|mut loader| loader.render(width))
            .unwrap_or_default()
    }

    fn handle_input(&mut self, data: &JsString) {
        let on_abort = self.0.borrow().abort_for_input(data);
        if let Some(on_abort) = on_abort {
            on_abort();
        }
    }

    fn invalidate(&mut self) {
        if let Ok(mut loader) = self.0.try_borrow_mut() {
            loader.invalidate();
        }
    }
}

/// Adapter mounting the session selector while its async loads mutate it.
pub struct SharedSessionSelector(pub Rc<tokio::sync::Mutex<SessionSelectorComponent>>);

impl Component for SharedSessionSelector {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0
            .try_lock()
            .map(|mut selector| selector.render(width))
            .unwrap_or_default()
    }

    fn handle_input(&mut self, data: &JsString) {
        if let Ok(mut selector) = self.0.try_lock() {
            selector.handle_input(data);
        }
    }

    fn wants_input(&self) -> bool {
        self.0.try_lock().map_or(true, |selector| selector.wants_input())
    }

    fn invalidate(&mut self) {
        if let Ok(mut selector) = self.0.try_lock() {
            selector.invalidate();
        }
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Focusable for SharedSessionSelector {
    fn focused(&self) -> bool {
        self.0.try_lock().is_ok_and(|selector| selector.focused())
    }

    fn set_focused(&mut self, focused: bool) {
        if let Ok(mut selector) = self.0.try_lock() {
            selector.set_focused(focused);
        }
    }
}

/// Adapter mounting the current editor through the component contract.
pub struct AnyEditorHandle(pub Rc<RefCell<dyn EditorComponent>>);

impl Component for AnyEditorHandle {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        let input = self.0.borrow_mut().handle_input_deferred(data);
        input.run(|resume| resume(&mut *self.0.borrow_mut()));
    }

    fn wants_input(&self) -> bool {
        true
    }

    fn invalidate(&mut self) {
        self.0.borrow_mut().invalidate();
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        self.0.borrow_mut().as_focusable_mut()?;
        Some(self)
    }
}

impl Focusable for AnyEditorHandle {
    fn focused(&self) -> bool {
        self.0
            .borrow_mut()
            .as_focusable_mut()
            .is_some_and(|editor| editor.focused())
    }

    fn set_focused(&mut self, focused: bool) {
        if let Some(editor) = self.0.borrow_mut().as_focusable_mut() {
            editor.set_focused(focused);
        }
    }
}
