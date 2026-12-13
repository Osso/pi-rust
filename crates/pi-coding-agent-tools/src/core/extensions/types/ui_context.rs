//! Extension UI context: dialogs, widgets, overlays and editor hooks.

use super::*;

/// `AbortSignal` replacement for dialog dismissal.
#[derive(Debug, Clone, Default)]
pub struct ExtensionUiDialogOptions {
    pub signal: Option<AbortSignal>,
    /// Timeout in milliseconds.
    pub timeout: Option<f64>,
    pub secret: Option<bool>,
    pub blocking: Option<bool>,
    pub tool_call_id: Option<JsString>,
    pub review: Option<ExtensionUiQuestionReview>,
    pub escalated: Option<Arc<tokio::sync::Notify>>,
}

/// Indicates that the same question was also submitted to the Supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtensionUiQuestionReview {
    Supervisor,
}

/// The original JSON question object, forwarded without rebuilding its fields.
pub type ExtensionUiQuestion = JsValue;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionUiQuestionsResult {
    pub answers: JsObject,
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::core::session_control_db::QuestionAnswerImage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WidgetPlacement {
    AboveEditor,
    BelowEditor,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionWidgetOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<WidgetPlacement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalInputResult {
    pub consume: Option<bool>,
    pub data: Option<JsString>,
}

/// UI-thread component returned by a thread-safe extension factory.
///
/// Only factories cross [`ExtensionUiContext`]'s thread boundary. Their outputs
/// stay on the UI thread and may own `Rc`-based `pi-tui` editors, matching
/// `question.ts:73–89` and `questionnaire.ts:110–130`.
/// `render` takes `&self`; implementors use interior mutability.
pub trait ExtensionUiComponent {
    /// Optional source `width` property used by `custom({ overlay: true })`.
    fn width(&self) -> Option<pi_tui::tui::SizeValue> {
        None
    }

    /// `None` means the source component has no `focused` property.
    fn focused(&self) -> Option<bool> {
        None
    }

    fn set_focused(&self, _focused: bool) {}

    fn render(&self, width: usize) -> Vec<JsString>;

    /// Stable native identity for `TUI.requestComponentRender(component)`.
    fn render_identity(&self) -> usize {
        std::ptr::from_ref(self).cast::<()>() as usize
    }

    fn handle_input(&self, _data: &JsString) {}

    fn invalidate(&self) {}

    fn wants_input(&self) -> bool {
        true
    }

    /// `Component.wantsKeyRelease` (`packages/tui/src/tui.ts:47,1156`).
    fn wants_key_release(&self) -> bool {
        false
    }

    fn dispose(&self) {}

    /// UI-local `custom` onHandle bridge (`interactive-mode.ts:3518–3520`).
    /// Called once by `custom` immediately after mounting, not by raw
    /// `show_overlay`. Unlike the shared
    /// options callback, this hook may retain the handle in `Rc` state.
    fn on_overlay_handle(&self, _handle: Rc<dyn ExtensionUiOverlayHandle>) {}
}

/// Backend behind the [`ExtensionUiTui`] handle passed to factories.
pub trait ExtensionUiTuiBackend: Send + Sync {
    fn read_clipboard_image(&self) -> Result<pi_ai::types::ImageContent, JsString> {
        Err("No image in clipboard".into())
    }
    /// `TUI.fullRedraws`, available only on the owning renderer's UI thread.
    fn full_redraws(&self) -> Option<usize> {
        None
    }
    /// Called on the owning UI thread, like the editor factory itself.
    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell>;
    fn request_render(&self);
    fn request_component_render(&self, component_identity: usize);
    fn request_render_force(&self);
    fn stop(&self) -> Result<(), CallbackError>;
    fn start(&self) -> Result<(), CallbackError>;
    fn terminal_rows(&self) -> usize;
    fn terminal_columns(&self) -> usize;
    /// UI-thread operation; source `tui.ts:439,770–862`.
    fn show_overlay(
        &self,
        component: Box<dyn ExtensionUiComponent>,
        options: Option<ExtensionUiOverlayOptions>,
    ) -> Rc<dyn ExtensionUiOverlayHandle>;
}

/// Thread-safe `TUI` handle passed to extension factories.
#[derive(Clone)]
pub struct ExtensionUiTui {
    backend: Arc<dyn ExtensionUiTuiBackend>,
}

impl ExtensionUiTui {
    pub fn new(backend: Arc<dyn ExtensionUiTuiBackend>) -> Self {
        Self { backend }
    }

    pub fn read_clipboard_image(&self) -> Result<pi_ai::types::ImageContent, JsString> {
        self.backend.read_clipboard_image()
    }

    pub fn full_redraws(&self) -> Option<usize> {
        self.backend.full_redraws()
    }

    pub fn request_render(&self) {
        self.backend.request_render();
    }

    pub fn request_component_render(&self, component_identity: usize) {
        self.backend.request_component_render(component_identity);
    }

    /// Mount a nested overlay on the owning UI thread (`tui.ts:439,770–862`).
    pub fn show_overlay(
        &self,
        component: Box<dyn ExtensionUiComponent>,
        options: Option<ExtensionUiOverlayOptions>,
    ) -> Rc<dyn ExtensionUiOverlayHandle> {
        self.backend.show_overlay(component, options)
    }

    /// `TUI.requestRender(true)` (`packages/tui/src/tui.ts:998`).
    pub fn request_render_force(&self) {
        self.backend.request_render_force();
    }

    /// Synchronously release the terminal (`packages/tui/src/tui.ts:972`).
    /// Like component factories, lifecycle calls require the owning UI thread.
    pub fn stop(&self) -> Result<(), CallbackError> {
        self.backend.stop()
    }

    /// Reacquire the terminal (`packages/tui/src/tui.ts:912`).
    pub fn start(&self) -> Result<(), CallbackError> {
        self.backend.start()
    }

    pub fn terminal_rows(&self) -> usize {
        self.backend.terminal_rows()
    }

    pub fn terminal_columns(&self) -> usize {
        self.backend.terminal_columns()
    }

    pub fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        self.backend.create_fixed_cell()
    }
}

impl pi_tui::components::editor::EditorHost for ExtensionUiTui {
    fn terminal_rows(&self) -> usize {
        self.terminal_rows()
    }

    fn request_render(&self) {
        self.request_render();
    }

    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        self.create_fixed_cell()
    }
}

/// Theme source passed to extension components.
#[derive(Clone)]
pub enum ExtensionUiTheme {
    /// Read the active theme on the owning UI thread.
    Active,
    /// Use a theme supplied explicitly by the host.
    Fixed(Arc<Theme>),
}

impl ExtensionUiTheme {
    /// Read the palette for the current render.
    pub fn read(&self) -> Arc<Theme> {
        match self {
            Self::Active => current_theme(),
            Self::Fixed(theme) => Arc::clone(theme),
        }
    }
}

impl From<Arc<Theme>> for ExtensionUiTheme {
    fn from(theme: Arc<Theme>) -> Self {
        Self::Fixed(theme)
    }
}

/// Arguments passed to `setWidget`/`setHeader`/`custom` component factories.
#[derive(Clone)]
pub struct ExtensionUiFactoryContext {
    pub tui: ExtensionUiTui,
    pub theme: ExtensionUiTheme,
    pub keybindings: crate::core::keybindings::KeybindingsManager,
}

/// Arguments passed to `setFooter`/`setDefaultFooter` component factories.
#[derive(Clone)]
pub struct ExtensionUiFooterContext {
    pub tui: ExtensionUiTui,
    pub theme: ExtensionUiTheme,
    pub footer_data: FooterDataProvider,
}

/// Component factory used by `setWidget` and `custom`.
pub type ExtensionUiComponentFactory =
    Arc<dyn Fn(ExtensionUiFactoryContext) -> Box<dyn ExtensionUiComponent> + Send + Sync>;

/// Optional source `setExpanded` function; retained on the UI owner, never sent across threads.
pub type HeaderExpansionHandler = Rc<dyn Fn(bool) -> Result<(), pi_ai::request::CallbackError>>;

/// Header registration with optional expansion control.
pub struct ExtensionUiHeader {
    pub component: Box<dyn ExtensionUiComponent>,
    pub set_expanded: Option<HeaderExpansionHandler>,
}

pub type ExtensionUiHeaderFactory =
    Arc<dyn Fn(ExtensionUiFactoryContext) -> Result<ExtensionUiHeader, pi_ai::request::CallbackError> + Send + Sync>;

/// Component factory used by `setFooter` and `setDefaultFooter`.
pub type ExtensionUiFooterFactory =
    Arc<dyn Fn(ExtensionUiFooterContext) -> Box<dyn ExtensionUiComponent> + Send + Sync>;

/// `addAutocompleteProvider` wrapper: wraps the active provider on the TUI thread.
pub type ExtensionAutocompleteProviderFactory = Arc<
    dyn Fn(Rc<dyn pi_tui::autocomplete::AutocompleteProvider>) -> Rc<dyn pi_tui::autocomplete::AutocompleteProvider>
        + Send
        + Sync,
>;

/// `setEditorComponent` factory: builds an editor on the TUI thread.
pub type ExtensionEditorFactory = Arc<
    dyn Fn(
            ExtensionUiTui,
            pi_tui::components::editor::EditorTheme,
            crate::core::keybindings::KeybindingsManager,
        ) -> Rc<RefCell<dyn pi_tui::EditorComponent>>
        + Send
        + Sync,
>;

/// UI-local `done` callback (`interactive-mode.ts:3486–3505`).
/// Factory closures cross threads; their created callbacks/components do not.
#[derive(Clone)]
pub struct ExtensionUiDone(Rc<dyn Fn(Option<JsValue>)>);

impl ExtensionUiDone {
    pub fn new(callback: Rc<dyn Fn(Option<JsValue>)>) -> Self {
        Self(callback)
    }

    pub fn call(&self, value: Option<JsValue>) {
        (self.0)(value);
    }
}

/// UI-local factory continuation; only its factory closure crosses threads.
/// Outer errors model synchronous throws; future errors model Promise rejection.
pub type ExtensionUiCustomResult =
    Result<futures_util::future::LocalBoxFuture<'static, Result<Box<dyn ExtensionUiComponent>, JsString>>, JsString>;

/// Custom-UI factories may finish immediately or await UI-local work.
pub type ExtensionUiCustomFactory =
    Arc<dyn Fn(ExtensionUiFactoryContext, ExtensionUiDone) -> ExtensionUiCustomResult + Send + Sync>;

/// Return an already constructed component through the common future path.
pub fn ready_custom_component(component: Box<dyn ExtensionUiComponent>) -> ExtensionUiCustomResult {
    Ok(Box::pin(std::future::ready(Ok(component))))
}

/// UI-thread overlay handle passed to `custom`'s `onHandle` callback.
pub trait ExtensionUiOverlayHandle {
    fn hide(&self);
    fn set_hidden(&self, hidden: bool);
    fn is_hidden(&self) -> bool;
    fn focus(&self);
    fn unfocus(&self);
    /// Source `tui.ts:828–858`: explicit target; `None` clears focus.
    fn unfocus_to(&self, target: Option<pi_tui::tui::ComponentRef>);
    /// Source `tui.ts:861`: whether this overlay's component currently owns focus.
    fn is_focused(&self) -> bool;
}

/// Overlay positioning/sizing options accepted by `custom`.
///
/// Mirrors `OverlayOptions`; `visible` uses a `Send + Sync` callback so the
/// options can cross the extension boundary.
#[derive(Clone, Default)]
pub struct ExtensionUiOverlayOptions {
    pub width: Option<pi_tui::tui::SizeValue>,
    pub min_width: Option<i64>,
    pub max_height: Option<pi_tui::tui::SizeValue>,
    pub anchor: Option<pi_tui::tui::OverlayAnchor>,
    pub offset_x: Option<i64>,
    pub offset_y: Option<i64>,
    pub row: Option<pi_tui::tui::SizeValue>,
    pub col: Option<pi_tui::tui::SizeValue>,
    pub margin: Option<pi_tui::tui::OverlayMargin>,
    pub visible: Option<Arc<dyn Fn(usize, usize) -> bool + Send + Sync>>,
    pub non_capturing: bool,
}

impl From<ExtensionUiOverlayOptions> for pi_tui::tui::OverlayOptions {
    fn from(options: ExtensionUiOverlayOptions) -> Self {
        Self {
            width: options.width,
            min_width: options.min_width,
            max_height: options.max_height,
            anchor: options.anchor,
            offset_x: options.offset_x,
            offset_y: options.offset_y,
            row: options.row,
            col: options.col,
            margin: options.margin,
            visible: options
                .visible
                .map(|visible| Rc::new(move |w, h| visible(w, h)) as Rc<dyn Fn(usize, usize) -> bool>),
            non_capturing: options.non_capturing,
        }
    }
}

/// `custom` options: overlay mode, dynamic overlay options, and handle callback.
#[derive(Clone, Default)]
pub struct ExtensionUiCustomOptions {
    pub overlay: Option<bool>,
    pub overlay_options: Option<Arc<dyn Fn() -> ExtensionUiOverlayOptions + Send + Sync>>,
    pub on_handle: Option<ExtensionUiOnHandle>,
    /// Close an inline custom dialog on the UI owner without a local result.
    pub inline_dismissal: Option<AbortSignal>,
}

/// `onHandle` callback receiving the overlay handle.
pub type ExtensionUiOnHandle = Arc<dyn Fn(Rc<dyn ExtensionUiOverlayHandle>) + Send + Sync>;

pub type TerminalInputHandler = Arc<dyn Fn(&JsString) -> Option<TerminalInputResult> + Send + Sync>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingIndicatorOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<JsString>>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub interval_ms: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyType {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeInfo {
    pub name: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeSetResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsString>,
}

/// UI surface exposed to extensions. Defaults match the source `noOpUIContext`;
/// the interactive and RPC modes override the methods they support.
pub trait ExtensionUiContext: Send + Sync {
    fn select<'a>(
        &'a self,
        _title: &JsString,
        _options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        Box::pin(async { Ok(None) })
    }

    fn confirm<'a>(
        &'a self,
        _title: &JsString,
        _message: &JsString,
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<bool, CallbackError>> {
        Box::pin(async { Ok(false) })
    }

    fn input<'a>(
        &'a self,
        _title: &JsString,
        _placeholder: Option<&JsString>,
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        Box::pin(async { Ok(None) })
    }

    fn notify(&self, _message: &JsString, _notify_type: Option<NotifyType>) -> Result<(), CallbackError> {
        Ok(())
    }

    fn request_render(&self) {}

    fn on_terminal_input(&self, _handler: TerminalInputHandler) -> Box<dyn Fn() + Send + Sync> {
        Box::new(|| {})
    }

    fn set_status(&self, _key: &JsString, _text: Option<ExtensionStatus>) -> Result<(), CallbackError> {
        Ok(())
    }

    fn set_working_message(&self, _message: Option<&JsString>) {}

    fn set_working_visible(&self, _visible: bool) {}

    fn set_working_indicator(&self, _options: Option<&WorkingIndicatorOptions>) {}

    fn set_hidden_thinking_label(&self, _label: Option<&JsString>) {}

    /// String-array widget overload. The component-factory overload is
    /// [`ExtensionUiContext::set_widget_component`].
    fn set_widget(
        &self,
        _key: &JsString,
        _content: Option<&[JsString]>,
        _options: Option<&ExtensionWidgetOptions>,
    ) -> Result<(), CallbackError> {
        Ok(())
    }

    /// Component-factory `setWidget` overload.
    fn set_widget_component(
        &self,
        _key: &JsString,
        _content: Option<ExtensionUiComponentFactory>,
        _options: Option<&ExtensionWidgetOptions>,
    ) {
    }

    /// Set a custom footer component, or `None` to restore the built-in footer.
    fn set_footer(&self, _factory: Option<ExtensionUiFooterFactory>) {}

    /// Set the default footer component. Custom footers override it.
    fn set_default_footer(&self, _factory: Option<ExtensionUiFooterFactory>) {}

    /// Set a custom header component, or `None` to restore the built-in header.
    fn set_header(&self, _factory: Option<ExtensionUiHeaderFactory>) -> Result<(), pi_ai::request::CallbackError> {
        Ok(())
    }

    /// Show a custom component with keyboard focus and return the `done` value.
    fn custom<'a>(
        &'a self,
        _factory: ExtensionUiCustomFactory,
        _options: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        Box::pin(async { Ok(None) })
    }

    fn set_title(&self, _title: &JsString) -> Result<(), CallbackError> {
        Ok(())
    }

    fn paste_to_editor(&self, _text: &JsString) -> Result<(), CallbackError> {
        Ok(())
    }

    fn set_editor_text(&self, _text: &JsString) -> Result<(), CallbackError> {
        Ok(())
    }

    fn get_editor_text(&self) -> Result<JsString, CallbackError> {
        Ok(JsString::default())
    }

    fn editor<'a>(
        &'a self,
        _title: &JsString,
        _prefill: Option<&JsString>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        Box::pin(async { Ok(None) })
    }

    /// Whether this UI exposes the optional source `questions` dialog method.
    fn supports_questions(&self) -> bool {
        false
    }

    fn questions<'a>(
        &'a self,
        _questions: &'a [ExtensionUiQuestion],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<ExtensionUiQuestionsResult, CallbackError>> {
        Box::pin(async {
            Ok(ExtensionUiQuestionsResult {
                answers: JsObject::new(),
                cancelled: true,
                images: Vec::new(),
            })
        })
    }

    fn get_all_themes(&self) -> Vec<ThemeInfo> {
        Vec::new()
    }

    /// Load a theme by name without switching to it.
    fn get_theme(&self, _name: &JsString) -> Option<Arc<Theme>> {
        None
    }

    fn set_theme(&self, _theme: &JsString) -> ThemeSetResult {
        ThemeSetResult {
            success: false,
            error: Some("UI not available".into()),
        }
    }

    /// `setTheme(theme: Theme)`: install an in-memory theme object.
    fn set_theme_object(&self, _theme: Arc<Theme>) -> ThemeSetResult {
        ThemeSetResult {
            success: false,
            error: Some("UI not available".into()),
        }
    }

    fn get_tools_expanded(&self) -> bool {
        false
    }

    fn set_tools_expanded(&self, _expanded: bool) {}

    /// Wrap the active autocomplete provider (`addAutocompleteProvider`).
    fn add_autocomplete_provider(&self, _factory: ExtensionAutocompleteProviderFactory) {}

    /// Install a custom editor component, or `None` to restore the default.
    fn set_editor_component(&self, _factory: Option<ExtensionEditorFactory>) {}

    fn get_editor_component(&self) -> Option<ExtensionEditorFactory> {
        None
    }

    fn theme(&self) -> Result<Arc<Theme>, CallbackError> {
        crate::modes::interactive::theme::try_current_theme()
            .map_err(|error| CallbackError::from_error(error.message(), error))
    }
}

/// `BeforeProviderRequestEventResult` (`unknown` in the source): the handler
/// returns the replacement payload.
pub type BeforeProviderRequestEventResult = Value;

/// `AutocompleteProviderFactory`: wraps the current provider.
///
/// The source factory is `(current: AutocompleteProvider) => AutocompleteProvider`;
/// Rust hands the shared trait object through.
pub type AutocompleteProviderFactory = Arc<
    dyn Fn(Rc<dyn pi_tui::autocomplete::AutocompleteProvider>) -> Rc<dyn pi_tui::autocomplete::AutocompleteProvider>
        + Send
        + Sync,
>;

/// `EditorFactory`: builds a custom editor component.
///
/// The source returns `EditorComponent`; Rust returns a shared trait object.
pub type EditorFactory = Arc<
    dyn Fn(
            ExtensionUiTui,
            pi_tui::components::editor::EditorTheme,
            crate::core::keybindings::KeybindingsManager,
        ) -> Rc<RefCell<dyn pi_tui::EditorComponent>>
        + Send
        + Sync,
>;

/// `SessionMutationTarget`: the session a multi-agent selection points at.
///
/// The resolver can hand out a live handle through this trait.
pub trait SessionMutationTarget: Send + Sync {
    fn model(&self) -> Option<Model>;
    fn thinking_level(&self) -> pi_agent_core::harness::types::ThinkingLevel;
    /// Applies the model; the command context reports success separately.
    fn set_model(&self, model: Model) -> BoxFuture<'static, Result<bool, HandlerError>>;
    fn set_thinking_level(&self, level: pi_agent_core::harness::types::ThinkingLevel) -> Result<(), HandlerError>;
}

/// A live viewed-session target for model/thinking cycling, registry access, and scoped models.
pub trait ViewedSessionMutationTarget: SessionMutationTarget {
    fn cycle_model(
        &self,
        direction: crate::core::agent_session::CycleDirection,
    ) -> BoxFuture<'static, Result<Option<crate::core::agent_session::ModelCycleResult>, HandlerError>>;
    /// Cycles thinking on this session; `None` means the model does not support it.
    fn cycle_thinking_level(&self) -> Result<Option<pi_agent_core::harness::types::ThinkingLevel>, HandlerError>;
    /// Source `setModel(model, "set", thinkingLevel)` applies effort in the same model selection.
    fn set_model_with_thinking_level(
        &self,
        model: Model,
        thinking_level: Option<pi_agent_core::harness::types::ThinkingLevel>,
    ) -> BoxFuture<'static, Result<bool, HandlerError>>;
    fn model_registry(&self) -> Arc<crate::core::model_registry::ModelRegistry>;
    fn scoped_models(&self) -> Vec<crate::core::model_resolver::ScopedModel>;
}

/// The source `noOpUIContext`.
pub struct NoOpUiContext;

impl ExtensionUiContext for NoOpUiContext {}
