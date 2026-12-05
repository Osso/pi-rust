use pi_coding_agent::core::desktop_notification::{DesktopNotification, DesktopNotificationHandle, DesktopNotifier};
use pi_coding_agent::core::extensions::types::{ExtensionUiContext, NotifyType};
use pi_js_compat::abort::AbortReason;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;

struct RejectingNotification(CallbackError);
impl DesktopNotifier for RejectingNotification {
    fn notify(&self, _: &DesktopNotification) -> Result<Option<Box<dyn DesktopNotificationHandle>>, CallbackError> {
        Err(self.0.clone())
    }
}
impl DesktopNotificationHandle for RejectingNotification {
    fn close(&self) -> Result<(), CallbackError> {
        Err(self.0.clone())
    }
}

impl ExtensionUiContext for RejectingNotification {
    fn notify(&self, _: &JsString, _: Option<NotifyType>) -> Result<(), CallbackError> {
        Err(self.0.clone())
    }
}

struct ClosingNotification(CallbackError);
impl DesktopNotifier for ClosingNotification {
    fn notify(&self, _: &DesktopNotification) -> Result<Option<Box<dyn DesktopNotificationHandle>>, CallbackError> {
        Ok(Some(Box::new(RejectingNotification(self.0.clone()))))
    }
}

#[test]
fn question_notification_failures_do_not_cancel_panel_settlement() {
    use pi_coding_agent::core::tools::ask_questions::{close_ask_questions_notification, notify_ask_questions_waiting};
    let error = CallbackError::from_rejection(AbortReason::Value(JsValue::String(JsString::from_utf16(vec![0xd800]))));
    assert!(notify_ask_questions_waiting(&RejectingNotification(error.clone()), 1).is_none());
    let handle = notify_ask_questions_waiting(&ClosingNotification(error), 2);
    assert!(handle.is_some());
    close_ask_questions_notification(handle);
}

#[derive(Default)]
struct RecordingNotification(std::sync::Mutex<Option<DesktopNotification>>);
impl DesktopNotifier for RecordingNotification {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, CallbackError> {
        *self.0.lock().unwrap() = Some(notification.clone());
        Ok(None)
    }
}

#[test]
fn ask_questions_notification_uses_the_frozen_base_title() {
    use pi_coding_agent::core::tools::ask_questions::notify_ask_questions_waiting;
    let notifier = RecordingNotification::default();
    assert!(notify_ask_questions_waiting(&notifier, 1).is_none());
    assert_eq!(
        notifier.0.lock().unwrap().as_ref().unwrap().title,
        "Pi question needs input"
    );
}

#[test]
fn native_notification_boundaries_retain_typed_errors_and_arbitrary_throws() {
    let raw = JsString::from_utf16(vec![0xd800]);
    let reasons = [
        AbortReason::Error(
            NativeNodeError::new("TypeError", raw.clone()).with_property("code", JsValue::String("E_FIXTURE".into())),
        ),
        AbortReason::Value(JsValue::String(raw)),
        AbortReason::Value(JsValue::Null),
    ];
    for reason in reasons {
        let expected = CallbackError::from_rejection(reason);
        let host = RejectingNotification(expected.clone());
        let desktop: &dyn DesktopNotifier = &host;
        let handle: &dyn DesktopNotificationHandle = &host;
        let ui: &dyn ExtensionUiContext = &host;
        let notification = DesktopNotification {
            title: "fixture".into(),
            body: "fixture".into(),
            expire_time_ms: None,
            urgency: None,
        };
        let errors = [
            desktop.notify(&notification).err().expect("desktop rejection"),
            handle.close().expect_err("close rejection"),
            ui.notify(&"fixture".into(), None).expect_err("UI rejection"),
        ];
        for error in errors {
            assert_eq!(error.thrown_value(), expected.thrown_value());
        }
    }
}
