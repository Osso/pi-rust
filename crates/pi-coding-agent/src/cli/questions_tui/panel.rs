//! Adapter that hosts the ask-questions answer panel as a TUI component and routes its render and result events back to the app.

use super::*;

pub(super) struct QuestionPanelComponent {
    pub(super) panel: QuestionPanel,
}

impl Component for QuestionPanelComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        ExtensionUiComponent::render(&self.panel, width)
    }

    fn handle_input(&mut self, data: &JsString) {
        ExtensionUiComponent::handle_input(&self.panel, data);
    }

    fn wants_input(&self) -> bool {
        ExtensionUiComponent::wants_input(&self.panel)
    }

    fn wants_key_release(&self) -> bool {
        ExtensionUiComponent::wants_key_release(&self.panel)
    }

    fn invalidate(&mut self) {
        ExtensionUiComponent::invalidate(&self.panel);
    }

    fn dispose(&mut self) {
        ExtensionUiComponent::dispose(&self.panel);
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Focusable for QuestionPanelComponent {
    fn focused(&self) -> bool {
        ExtensionUiComponent::focused(&self.panel).unwrap_or(false)
    }

    fn set_focused(&mut self, focused: bool) {
        ExtensionUiComponent::set_focused(&self.panel, focused);
    }
}

pub(super) struct QuestionPanelBackend {
    pub(super) sender: Sender<QuestionsEvent>,
    pub(super) clipboard_reader: fn() -> Result<pi_ai::types::ImageContent, JsString>,
}

impl ExtensionUiTuiBackend for QuestionPanelBackend {
    fn read_clipboard_image(&self) -> Result<pi_ai::types::ImageContent, JsString> {
        (self.clipboard_reader)()
    }

    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        panic!("question panel does not create editor fixed cells")
    }

    fn request_render(&self) {
        let _ = self.sender.send(QuestionsEvent::Render);
    }

    fn request_component_render(&self, _component_identity: usize) {
        self.request_render();
    }

    fn request_render_force(&self) {
        self.request_render();
    }

    fn stop(&self) -> Result<(), CallbackError> {
        Ok(())
    }

    fn start(&self) -> Result<(), CallbackError> {
        Ok(())
    }

    fn terminal_rows(&self) -> usize {
        0
    }

    fn terminal_columns(&self) -> usize {
        0
    }

    fn show_overlay(
        &self,
        _component: Box<dyn crate::core::extensions::types::ExtensionUiComponent>,
        _options: Option<crate::core::extensions::types::ExtensionUiOverlayOptions>,
    ) -> Rc<dyn crate::core::extensions::types::ExtensionUiOverlayHandle> {
        panic!("question panel does not create overlays")
    }
}
