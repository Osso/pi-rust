use super::*;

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
