
use super::*;
#[tokio::test]
async fn native_extension_ui_bridge_roundtrips_source_units() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, extension, _temp) = super::ui_tests::bind_test_extension_context().await;
            let (sender, receiver) = std::sync::mpsc::channel();
            let context = InteractiveUiContext {
                id: mode.ui_id.get(),
                sender,
                shared: Arc::clone(&mode.ui_shared),
            };
            let key = JsString::from_utf16(vec![0xd800]);
            let text = JsString::from_utf16(vec![0xdc00]);
            context
                .set_status(&key, Some(ExtensionStatus::Text(text.clone())))
                .unwrap();
            let statuses = extension
                .footer_data()
                .unwrap()
                .unwrap()
                .get_extension_statuses()
                .unwrap();
            assert_eq!(statuses.get(&key), Some(&text));

            context
                .set_widget(&key, Some(std::slice::from_ref(&text)), None)
                .unwrap();
            match receiver.recv().unwrap() {
                UiRequest::SetWidget {
                    key: actual,
                    content: Some(lines),
                    ..
                } => {
                    assert_eq!(actual, key);
                    assert_eq!(lines, vec![text.clone()]);
                }
                _ => panic!("widget not delivered"),
            }
            context.set_title(&text).unwrap();
            match receiver.recv().unwrap() {
                UiRequest::SetTitle(value) => assert_eq!(value, text),
                _ => panic!("title not delivered"),
            }
            let selected = context.select(&key, std::slice::from_ref(&text), None);
            match receiver.recv().unwrap() {
                UiRequest::Select {
                    title,
                    options,
                    respond,
                    ..
                } => {
                    assert_eq!(title, key);
                    assert_eq!(options, vec![text.clone()]);
                    respond.send(Some(text.clone())).unwrap();
                }
                _ => panic!("selection not delivered"),
            }
            assert_eq!(selected.await.unwrap(), Some(text));
            mode.stop().unwrap();
        })
        .await;
}
