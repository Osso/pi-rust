use super::*;

/// Shared, thread-safe counters used by the extension UI bridge.
pub struct UiShared {
    pub(super) owner_thread: std::thread::ThreadId,
    #[cfg(test)]
    pub(super) question_clipboard_image: std::sync::Mutex<Option<pi_ai::types::ImageContent>>,
    pub(super) rows: std::sync::atomic::AtomicUsize,
    pub(super) columns: std::sync::atomic::AtomicUsize,
}

impl UiShared {
    pub(super) fn new() -> Self {
        Self {
            owner_thread: std::thread::current().id(),
            #[cfg(test)]
            question_clipboard_image: std::sync::Mutex::new(None),
            rows: std::sync::atomic::AtomicUsize::new(24),
            columns: std::sync::atomic::AtomicUsize::new(80),
        }
    }
}

pub(super) struct PendingClipboardTempFileCleanup {
    pub(super) session: AgentSession,
    pub(super) subscription_id: u64,
    pub(super) text: JsString,
}

/// Requests crossing from extension threads into the TUI thread.
pub(super) enum UiRequest {
    LifecycleTransition(pi_ai::request::BoxFuture<'static, ()>),
    RendererCompletion(pi_ai::request::BoxFuture<'static, ()>),
    CallOnOwner(Box<dyn FnOnce(&InteractiveMode) + Send>),
    BashOutput(JsString),
    ClipboardTempFilesSettled(u64),
    Select {
        title: JsString,
        options: Vec<JsString>,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    },
    Confirm {
        title: JsString,
        message: JsString,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<bool>,
    },
    Input {
        title: JsString,
        placeholder: Option<JsString>,
        timeout: Option<f64>,
        secret: bool,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    },
    AbortExtensionDialog(Arc<()>),
    Editor {
        title: JsString,
        prefill: Option<JsString>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    },
    Notify {
        message: JsString,
        notify_type: Option<NotifyType>,
    },
    ShowExtensionError {
        extension_path: JsString,
        error: JsString,
        stack: Option<String>,
    },
    RequestRender,
    RequestComponentRender(usize),
    RequestRenderForce,
    SetWorkingMessage(Option<JsString>),
    SetWorkingVisible(bool),
    SetWorkingIndicator(Option<WorkingIndicatorOptions>),
    SetHiddenThinkingLabel(Option<JsString>),
    SetWidget {
        key: JsString,
        content: Option<Vec<JsString>>,
        placement: WidgetPlacement,
    },
    SetWidgetComponent {
        key: JsString,
        content: Option<ExtensionUiComponentFactory>,
        placement: WidgetPlacement,
    },
    SetTitle(JsString),
    SetFooter(Option<ExtensionUiFooterFactory>),
    SetDefaultFooter(Option<ExtensionUiFooterFactory>),
    Custom {
        factory: ExtensionUiCustomFactory,
        options: Option<ExtensionUiCustomOptions>,
        respond: tokio::sync::oneshot::Sender<Result<Option<JsValue>, CallbackError>>,
    },
    AddTerminalInput {
        handler: TerminalInputHandler,
        respond: std::sync::mpsc::Sender<usize>,
    },
    RemoveTerminalInput(usize),
    AddAutocompleteProvider(ExtensionAutocompleteProviderFactory),
    ShowApprovalSelector,
    ShowSandboxSelector,
    RuntimeNewSession {
        options: Option<crate::core::extensions::types::NewSessionOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeFork {
        entry_id: JsString,
        options: Option<crate::core::extensions::types::ForkOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeNavigateTree {
        entry_id: JsString,
        options: Option<crate::core::extensions::types::NavigateTreeOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeSwitchSession {
        path: JsString,
        options: Option<crate::core::extensions::types::SwitchSessionOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    },
    RuntimeReload {
        respond: tokio::sync::oneshot::Sender<()>,
    },
    RuntimeRestart {
        options: Option<crate::core::extensions::types::RestartOptions>,
        respond: tokio::sync::oneshot::Sender<Result<(), crate::core::extensions::types::HandlerError>>,
    },
    AbortAndRestoreQueued,
    ShutdownRequested,
}
