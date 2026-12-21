use super::*;
use pi_ai::providers::faux::FauxResponseStep;
use pi_ai::request::{BoxFuture, CallbackError};
use pi_coding_agent::core::extensions::types::{ExtensionUiQuestion, ExtensionUiQuestionsResult, LoadExtensionsResult};
use pi_coding_agent::core::tools::ask_questions::NAME;
use tokio::sync::Notify;

const QUESTION: &str = "Which option should I use?";
const ANSWER: &str = "Use the first option";
const SUMMARY: &str = "Earlier conversation summary";

#[derive(Default)]
struct QuestionUi {
    opened: Notify,
    answer: Notify,
}

impl ExtensionUiContext for QuestionUi {
    fn supports_questions(&self) -> bool {
        true
    }

    fn questions<'a>(
        &'a self,
        _questions: &'a [ExtensionUiQuestion],
        _options: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<ExtensionUiQuestionsResult, CallbackError>> {
        Box::pin(async {
            self.opened.notify_one();
            self.answer.notified().await;
            Ok(ExtensionUiQuestionsResult {
                answers: [(QUESTION.into(), JsValue::String(ANSWER.into()))].into(),
                cancelled: false,
                images: Vec::new(),
            })
        })
    }
}

async fn question_compaction_fixture(generated: Arc<Notify>, settings: serde_json::Value) -> Fixture {
    let runtime = extension_support::runtime();
    let extension = extension_support::extension(&runtime, "/tmp", "/tmp/question-compaction.rs", move |api| {
        api.on_background_compaction_end(move |_event, _context| {
            let generated = generated.clone();
            let finish: BoxFuture<'static, _> = Box::pin(async move {
                generated.notify_one();
                Ok(None)
            });
            finish
        })
        .unwrap();
    })
    .await;
    fixture_with_multi_agent(
        serde_json::from_value(settings).unwrap(),
        Vec::new(),
        Some(vec![NAME.to_owned()]),
        None,
        FixtureOverrides {
            persist_session: true,
            context_window: Some(2_000_000.0),
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await
}

fn gated_summary(release: Arc<Notify>) -> FauxResponseStep {
    FauxResponseStep::Factory(Arc::new(move |_context, _options, _state, _model| {
        let release = release.clone();
        Box::pin(async move {
            release.notified().await;
            Ok(faux_assistant_message(SUMMARY, Default::default()))
        })
    }))
}

#[tokio::test]
async fn question_wait_prepares_one_compaction_only_when_blocking() {
    for (blocking, enabled, idle) in [
        (false, true, true),
        (true, true, false),
        (true, false, true),
        (true, true, true),
    ] {
        let should_generate = blocking && enabled && idle;
        let settings = json!({"compaction": {
            "enabled": enabled, "idle": idle, "keepRecentMessages": 2,
            "backgroundStartTokens": 350_000, "thresholdTokens": 500_000
        }});
        let generated = Arc::new(Notify::new());
        let fixture = question_compaction_fixture(generated.clone(), settings).await;
        let ui = Arc::new(QuestionUi::default());
        fixture
            .session
            .bind_extensions(ExtensionBindings {
                ui_context: Some(ui.clone()),
                mode: Some(ExtensionMode::Rpc),
                ..Default::default()
            })
            .await
            .unwrap();
        fixture
            .faux
            .set_responses(vec![completed_text_response("Earlier reply")]);
        fixture
            .session
            .prompt("x".repeat(410_000), Default::default())
            .await
            .unwrap();

        let mut responses = vec![tool_call_response(
            NAME,
            json!({"blocking": blocking, "questions": [{"question": QUESTION}]}),
            if blocking {
                "blocking-question"
            } else {
                "nonblocking-question"
            },
        )];
        let release = Arc::new(Notify::new());
        if should_generate {
            responses.push(gated_summary(release.clone()));
        }
        responses.push(completed_text_response("Final reply"));
        fixture.faux.set_responses(responses);
        let session = fixture.session.clone();
        let prompt = tokio::spawn(async move { session.prompt("Ask a question", Default::default()).await });
        wait_for_idle_test_event(&ui.opened).await;
        release.notify_one();

        if should_generate {
            tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, generated.notified())
                .await
                .expect("generate a summary while the blocking question waits");
            assert!(!prompt.is_finished());
            assert_eq!(fixture.faux.state().lock().unwrap().call_count, 3);
            assert_eq!(
                idle_compaction_count(&fixture),
                0,
                "must not install during the tool call"
            );
        }
        if blocking {
            ui.answer.notify_one();
        }
        tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, prompt)
            .await
            .expect("finish the prompt")
            .unwrap()
            .unwrap();

        if should_generate {
            fixture.session.compact_before_stop(None).await.unwrap();
        }
        assert_saved_question(&fixture, blocking, should_generate);
        if !blocking {
            ui.answer.notify_one();
        }
        fixture.session.dispose();
    }
}

fn assert_saved_question(fixture: &Fixture, blocking: bool, should_generate: bool) {
    let path = fixture.session.session_file().expect("session file");
    let branch = SessionManager::open(&path, None, None).unwrap().get_branch(None);
    let (question_index, result) = branch
        .iter()
        .enumerate()
        .find_map(|(index, entry)| {
            let entry = entry.as_message()?;
            let result = entry.message.as_tool_result()?;
            (result.tool_name == NAME).then(|| (index, result.clone()))
        })
        .expect("saved tool result");
    assert!(!result.is_error);
    let details = result.details.expect("question result details");
    if blocking {
        assert_eq!(details["answers"][QUESTION], JsValue::String(ANSWER.into()));
    } else {
        assert_eq!(details["queued"], JsValue::Bool(true));
    }

    let summaries: Vec<_> = branch
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| entry.as_compaction().map(|entry| (index, entry.summary.clone())))
        .collect();
    assert_eq!(summaries.len(), usize::from(should_generate));
    if should_generate {
        assert!(summaries[0].0 > question_index, "persist the answer before the summary");
        assert_eq!(summaries[0].1, SUMMARY);
    }
    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        if should_generate { 4 } else { 3 }
    );
}
