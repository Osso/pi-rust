use super::*;

#[tokio::test(flavor = "current_thread")]
async fn child_view_returns_to_main_on_terminal_update() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let (mode, terminal, faux, temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Parent finished", Default::default()))
                    })
                },
            ))]);
            let session = mode.session();
            let prompt = tokio::task::spawn_local(async move {
                session.prompt("parent transcript only", PromptOptions::default()).await
            });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("main response should start");
            pump(&mode, &mut events, &terminal, |output| {
                mode.session().is_streaming() && output.contains("parent transcript only")
            })
            .await;
            mode.apply_extension_ui_request(UiRequest::SetWorkingMessage(Some("parent working".into())))
                .unwrap();
            let footer =
                || pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(status_text(&mode).contains("parent working"));

            for lifecycle in [
                AgentLifecycle::Completed,
                AgentLifecycle::Failed,
                AgentLifecycle::Aborted,
            ] {
                let (path, _) = write_child_session(temp.path(), &js_path(temp.path()), &["child transcript only"]);
                let child_id = spawn_agent(&store, "Child", Some(1), Some(&path), None);
                mode.poll_multi_agent_updates();
                assert!(mode.select_agent_view(&child_id).unwrap());
                assert!(chat_text(&mode).contains("child transcript only"));
                assert!(footer().contains("faux-2"));
                assert!(status_text(&mode).contains("Working..."));
                assert!(!status_text(&mode).contains("parent working"));

                let mut child = store.get_agent(&child_id).expect("live child");
                child.lifecycle = lifecycle;
                child.revision += 1;
                store.publish_terminal_outbox_snapshot(&child).unwrap();
                assert_eq!(store.get_selected_agent_id(), None);
                mode.poll_multi_agent_updates();

                let chat = chat_text(&mode);
                assert!(
                    chat.contains("parent transcript only"),
                    "{lifecycle:?}: {:?}",
                    chat.to_utf8()
                );
                assert!(!chat.contains("child transcript only"));
                assert!(footer().contains("faux-1"));
                assert!(!footer().contains("faux-2"));
                assert!(status_text(&mode).contains("parent working"));
                assert!(!status_text(&mode).contains("Working..."));
                assert!(mode.child_view.borrow().is_none());
            }

            release.notify_one();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Parent finished")
            })
            .await;
            tokio::time::timeout(Duration::from_secs(5), prompt)
                .await
                .expect("main response should settle")
                .expect("prompt task")
                .expect("prompt result");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn child_transcript_view_leaves_legacy_jsonl_unchanged() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let (mode, _terminal, _faux, temp) = build_mode_with_store(Arc::clone(&store)).await;
            let path = temp.path().join("legacy-child.jsonl");
            let timestamp = "2026-06-27T00:00:00.000Z";
            let header = serde_json::json!({
                "type": "session", "version": 2, "id": "00000000-0000-7000-8000-000000000001",
                "timestamp": timestamp, "cwd": temp.path(),
            });
            let entry = |id: &str, parent_id: Option<&str>, text: &str| {
                serde_json::json!({
                    "type": "message", "id": id, "parentId": parent_id, "timestamp": timestamp,
                    "message": {"role": "user", "content": text, "timestamp": 0},
                })
            };
            let original = format!("{header}\n{}\n", entry("abcdef12", None, "legacy child prompt"));
            std::fs::write(&path, &original).expect("write legacy child transcript");
            spawn_agent(&store, "Child", Some(1), Some(&js_path(&path)), None);
            let _events = start(&mode).await;

            assert!(mode.select_agent_slot(1).unwrap());
            let chat = chat_text(&mode);
            assert!(chat.contains("legacy child prompt"), "{chat:?}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                original,
                "opening the view rewrote the transcript"
            );

            let updated = format!(
                "{original}{}\n",
                entry("abcdef13", Some("abcdef12"), "updated child prompt")
            );
            std::fs::write(&path, &updated).expect("update legacy child transcript");
            mode.reload_selected_agent_transcript().unwrap();
            let chat = chat_text(&mode);
            assert!(chat.contains("updated child prompt"), "{chat:?}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                updated,
                "reloading the view rewrote the transcript"
            );

            let messages =
                read_child_transcript(&js_path(&path), &js_path(temp.path())).expect("read child transcript");
            assert_eq!(messages.len(), 2);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                updated,
                "reading child messages rewrote the transcript"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn child_transcript_view_resolves_archived_jsonl() {
    use crate::core::session_archive_storage::{archive_session_file, restore_archived_session_file};

    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().expect("temp dir");
            let (path, session_dir) =
                write_child_session(temp.path(), &js_path(temp.path()), &["archived child prompt"]);
            let archived = archive_session_file(&path).expect("archive child transcript");
            let plain_file = encode_node_utf8(&path);
            let archive_file = encode_node_utf8(&archived);
            let original = std::fs::read(&archive_file).expect("archived bytes");
            let store = test_store();
            spawn_agent(&store, "Child", Some(1), Some(&path), None);
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start(&mode).await;

            assert!(mode.select_agent_slot(1).unwrap());
            let chat = chat_text(&mode);
            assert!(chat.contains("archived child prompt"), "{chat:?}");
            assert_eq!(
                read_child_transcript(&path, &session_dir)
                    .expect("read archived child")
                    .len(),
                2
            );
            assert!(!Path::new(&plain_file).exists());
            assert_eq!(std::fs::read(&archive_file).unwrap(), original);

            assert!(mode.select_agent_view(&"main".into()).unwrap());
            assert_eq!(
                restore_archived_session_file(&archived).expect("restore child for update"),
                path
            );
            assert!(mode.select_agent_slot(1).unwrap());
            let mut manager = SessionManager::open(&path, Some(&session_dir), None).expect("open child for update");
            manager
                .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text("newly archived child prompt".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                }))
                .expect("append child message");
            manager.persist_for_recovery().expect("persist child");
            drop(manager);
            assert_eq!(archive_session_file(&path).expect("archive updated child"), archived);
            let updated = std::fs::read(&archive_file).expect("updated archive bytes");

            mode.reload_selected_agent_transcript().unwrap();
            let chat = chat_text(&mode);
            assert!(chat.contains("newly archived child prompt"), "{chat:?}");
            assert!(!Path::new(&plain_file).exists());
            assert_eq!(std::fs::read(&archive_file).unwrap(), updated);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn child_transcript_reloads_after_a_watched_file_change() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let temp = tempfile::tempdir().expect("temp dir");
            let cwd = temp.path().join("repo");
            std::fs::create_dir_all(&cwd).expect("cwd");
            let (path, session_dir) = write_child_session(temp.path(), &js_path(&cwd), &["first child message"]);
            let store = test_store();
            spawn_agent(&store, "Child", Some(1), Some(&path), None);
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start(&mode).await;
            assert!(mode.select_agent_slot(1).unwrap());
            assert!(chat_text(&mode).contains("first child message"));

            let mut manager = SessionManager::open(&JsString::from(&path), Some(&JsString::from(&session_dir)), None)
                .expect("open child");
            manager
                .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text("second child message".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                }))
                .expect("append child message");
            manager.persist_for_recovery().expect("persist child");

            let mut rendered = JsString::default();
            for _ in 0..400 {
                mode.poll_child_view_events();
                rendered = chat_text(&mode);
                if rendered.contains("second child message") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(rendered.contains("second child message"), "{rendered:?}");
        })
        .await;
}
