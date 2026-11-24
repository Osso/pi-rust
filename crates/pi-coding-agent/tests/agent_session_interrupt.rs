use super::*;
use pi_js_compat::js_json::JsString;
use std::sync::Mutex;
use tokio::sync::Notify;

fn set_interrupt_responses(
    fixture: &Fixture,
    started: Arc<Notify>,
    captured: Arc<Mutex<Vec<pi_ai::types::UserContent>>>,
) {
    let first_started = Arc::clone(&started);
    let second_captured = Arc::clone(&captured);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let started = Arc::clone(&first_started);
                Box::pin(async move {
                    let signal = options
                        .expect("initial request options")
                        .stream
                        .request
                        .signal
                        .expect("initial request abort signal");
                    started.notify_one();
                    signal.wait().await;
                    Ok(faux_assistant_message(
                        "aborted response",
                        FauxAssistantMessageOptions {
                            stop_reason: Some(pi_ai::types::StopReason::Aborted),
                            ..Default::default()
                        },
                    ))
                })
            },
        )),
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |context: Context, _options, _state, _model| {
                let captured = Arc::clone(&second_captured);
                Box::pin(async move {
                    let user_content = context
                        .messages
                        .iter()
                        .rev()
                        .find_map(|message| match message {
                            pi_ai::types::Message::User(user) => Some(user.content.clone()),
                            _ => None,
                        })
                        .expect("replacement user message");
                    captured.lock().unwrap().push(user_content);
                    Ok(faux_assistant_message(
                        "replacement response",
                        FauxAssistantMessageOptions::default(),
                    ))
                })
            },
        )),
    ]);
}

async fn start_blocked_prompt(
    fixture: &Fixture,
    started: &Notify,
) -> tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>> {
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("initial request", PromptOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("initial provider request starts");
    prompt
}

fn image_block(image: pi_ai::types::ImageContent) -> pi_ai::types::TextOrImageContent {
    pi_ai::types::TextOrImageContent::Image(image)
}

#[tokio::test]
async fn interrupt_preserves_an_image_only_follow_up_when_text_is_empty() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;
    let image = pi_ai::types::ImageContent::new("AQID", "image/png");
    fixture
        .session
        .follow_up("", std::slice::from_ref(&image))
        .await
        .expect("queue image follow-up");

    fixture
        .session
        .interrupt(&JsString::default(), pi_ai::types::InputSource::Interactive)
        .await
        .expect("interrupt and submit queued image");
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert_eq!(
        *captured.lock().unwrap(),
        vec![pi_ai::types::UserContent::Blocks(vec![
            pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new("")),
            image_block(image),
        ])]
    );
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn interrupt_without_user_input_aborts_without_replacement_prompt() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;

    fixture
        .session
        .interrupt(&JsString::default(), pi_ai::types::InputSource::Interactive)
        .await
        .expect("abort without queued input");
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert!(captured.lock().unwrap().is_empty());
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn interrupt_releases_reservation_when_replacement_prompt_fails() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;
    fixture
        .session
        .follow_up("Queued before failure", &[])
        .await
        .expect("queue follow-up");
    let mut model = fixture.session.model();
    model.provider = "unconfigured-interrupt".to_owned();
    fixture.session.agent().set_model(model);

    assert!(
        fixture
            .session
            .interrupt(&JsString::default(), pi_ai::types::InputSource::Interactive)
            .await
            .is_err()
    );
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert!(captured.lock().unwrap().is_empty());
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn interrupt_combines_queued_text_images_and_explicit_text_in_order() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;
    let images = [
        pi_ai::types::ImageContent::new("AQID", "image/png"),
        pi_ai::types::ImageContent::new("BAUG", "image/png"),
    ];
    fixture
        .session
        .steer("  Describe both images  ", &images)
        .await
        .expect("queue steering text and images");
    fixture
        .session
        .agent()
        .follow_up(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "discarded assistant queue entry",
            FauxAssistantMessageOptions::default(),
        ))));
    fixture
        .session
        .follow_up("Include their colors", &[])
        .await
        .expect("queue follow-up text");
    fixture
        .session
        .follow_up("   ", &[])
        .await
        .expect("queue whitespace-only follow-up");

    fixture
        .session
        .interrupt(
            &JsString::from("  Include their labels  "),
            pi_ai::types::InputSource::Interactive,
        )
        .await
        .expect("interrupt and submit combined input");
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert_eq!(
        *captured.lock().unwrap(),
        vec![pi_ai::types::UserContent::Blocks(vec![
            pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                "Describe both images  \n\nInclude their colors\n\n  Include their labels",
            )),
            image_block(images[0].clone()),
            image_block(images[1].clone()),
        ])]
    );
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}
