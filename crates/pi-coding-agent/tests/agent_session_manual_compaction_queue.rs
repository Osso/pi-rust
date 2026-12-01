use super::*;
use pi_coding_agent::core::extensions::types::{CompactionEvent, CompactionEventResult, ExtensionContext};
use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};

#[tokio::test]
async fn manual_compaction_preserves_a_queued_follow_up_for_the_resumed_turn() {
    let thinking_started = Arc::new(tokio::sync::Notify::new());
    let release_thinking = Arc::new(tokio::sync::Notify::new());
    let factory = manual_compaction_summary_factory();
    let fixture = fixture_with_timeout_extension_settings(
        factory,
        json!({"retry":{"enabled":false},"compaction":{"keepRecentMessages":1}}),
    )
    .await;
    let response_started = Arc::clone(&thinking_started);
    let response_release = Arc::clone(&release_thinking);
    let interrupted_response = pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
        let started = Arc::clone(&response_started);
        let release = Arc::clone(&response_release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(faux_assistant_message("Interrupted thinking", Default::default()))
        })
    }));
    fixture.faux.set_responses(vec![
        completed_text_response("Earlier work complete"),
        interrupted_response,
        completed_text_response("Resumed work"),
        completed_text_response("Totals reported"),
    ]);

    fixture
        .session
        .prompt("Earlier work", PromptOptions::default())
        .await
        .expect("initial turn succeeds");
    let running_session = fixture.session.clone();
    let running = tokio::spawn(async move {
        running_session
            .prompt("Continue working", PromptOptions::default())
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), thinking_started.notified())
        .await
        .expect("continuation request starts");
    fixture
        .session
        .follow_up("Report the totals", Some(&[]))
        .await
        .expect("queue follow-up during the active request");
    assert_eq!(fixture.session.get_follow_up_messages(), vec!["Report the totals"]);

    let compaction_session = fixture.session.clone();
    let compacting = tokio::spawn(async move { compaction_session.compact(None).await });
    release_thinking.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        compacting
            .await
            .expect("compaction task")
            .expect("manual compaction succeeds");
        running.await.expect("prompt task").expect("resumed prompt succeeds");
    })
    .await
    .expect("manual compaction and resumed prompt settle");
    fixture.session.wait_for_idle().await;

    let queued_text = JsString::from("Report the totals");
    let delivered_count = fixture
        .session
        .messages()
        .into_iter()
        .filter_map(|message| {
            let AgentMessage::User(user) = message else {
                return None;
            };
            let contains_text = match &user.content {
                pi_ai::types::UserContent::Text(text) => text == &queued_text,
                pi_ai::types::UserContent::Blocks(blocks) => blocks.iter().any(
                    |block| matches!(block, pi_ai::types::TextOrImageContent::Text(text) if text.text == queued_text),
                ),
            };
            contains_text.then_some(())
        })
        .count();
    assert_eq!(delivered_count, 1);
    assert!(fixture.session.get_follow_up_messages().is_empty());
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Totals reported".into())
    );
    assert_eq!(fixture.faux.get_pending_response_count(), 0);
    fixture.session.dispose();
}

fn manual_compaction_summary_factory() -> ExtensionFactory {
    Arc::new(|api| {
        api.on_compaction(|event: CompactionEvent, _context: ExtensionContext| {
            Box::pin(async move {
                Ok(Some(CompactionEventResult {
                    cancel: None,
                    compaction: Some(
                        serde_json::from_value(json!({
                            "summary": "Earlier work summarized",
                            "firstKeptEntryId": event.preparation.first_kept_entry_id,
                            "tokensBefore": event.preparation.tokens_before,
                        }))
                        .expect("valid compaction result"),
                    ),
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .expect("register compaction handler");
        Box::pin(async { Ok(()) })
    })
}
