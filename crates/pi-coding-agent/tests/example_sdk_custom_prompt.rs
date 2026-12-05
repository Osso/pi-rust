#[path = "../examples/sdk/03_custom_prompt.rs"]
pub mod custom_prompt;
#[path = "support/sdk_output.rs"]
mod sdk_output;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "support/sdk_examples.rs"]
mod support;

#[tokio::test]
async fn sdk03_replaces_and_appends_prompts_with_ordered_disposal() {
    let (first_home, first, first_requests) = support::fixture().await;
    let (second_home, second, second_requests) = support::fixture().await;
    let first_cwd = first.cwd.clone().unwrap();
    let second_cwd = second.cwd.clone().unwrap();
    std::fs::write(
        first_home.path().join("agent/APPEND_SYSTEM.md"),
        "FIRST APPEND MUST DISAPPEAR",
    )
    .unwrap();
    std::fs::write(
        second_home.path().join("agent/APPEND_SYSTEM.md"),
        "SECOND APPEND MUST REMAIN",
    )
    .unwrap();
    let disposed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = disposed.clone();
    let first_seen = first_requests.clone();
    let second_seen = second_requests.clone();
    let output = sdk_output::Output::default();
    let output_seen = output.clone();
    let cleanup = pi_ai::session_resources::register_session_resource_cleanup(Box::new(move |session| {
        if let Some(id) = session {
            observed.lock().unwrap().push((
                id.to_owned(),
                first_seen.lock().unwrap().len(),
                second_seen.lock().unwrap().len(),
                output_seen.text(),
            ));
        }
        Ok(())
    }));
    let before = pi_js_compat::date::js_now_millis();
    custom_prompt::run([first, second], output.clone()).await.unwrap();
    let after = pi_js_compat::date::js_now_millis();
    cleanup.unregister();
    assert_eq!(
        output.text(),
        "=== Replace prompt ===\nHello!\n\n=== Modify prompt ===\nHello!\n"
    );
    let disposals = disposed.lock().unwrap();
    assert_eq!(disposals.len(), 2);
    assert_ne!(disposals[0].0, disposals[1].0);
    assert_eq!(
        (disposals[0].1, disposals[0].2, disposals[0].3.as_str()),
        (1, 0, "=== Replace prompt ===\nHello!\n\n")
    );
    assert_eq!(
        (disposals[1].1, disposals[1].2, disposals[1].3.as_str()),
        (
            1,
            1,
            "=== Replace prompt ===\nHello!\n\n=== Modify prompt ===\nHello!\n"
        )
    );
    let first_requests = first_requests.lock().unwrap();
    let second_requests = second_requests.lock().unwrap();
    assert_eq!((first_requests.len(), second_requests.len()), (1, 1));
    let first_context = &first_requests[0]["context"];
    let first_prompt = first_context["systemPrompt"].as_str().unwrap();
    assert_eq!(first_context["messages"][0]["content"][0]["text"], "What is 2 + 2?");
    assert!(first_prompt.starts_with("You are a helpful assistant that speaks like a pirate.\nAlways end responses with \"Arrr!\"\nCurrent date: "),"{first_prompt}");
    assert!(!first_prompt.contains("FIRST APPEND MUST DISAPPEAR"));
    assert_prompt_suffix(
        first_prompt,
        &pi_js_compat::js_json::encode_node_utf8(&first_cwd),
        [before, after],
    );
    let second_context = &second_requests[0]["context"];
    let second_prompt = second_context["systemPrompt"].as_str().unwrap();
    assert_eq!(
        second_context["messages"][0]["content"][0]["text"],
        "List 3 benefits of TypeScript."
    );
    assert!(second_prompt.contains("SECOND APPEND MUST REMAIN\n\n## Additional Instructions\n- Always be concise\n- Use bullet points when listing things"),"{second_prompt}");
    assert_prompt_suffix(
        second_prompt,
        &pi_js_compat::js_json::encode_node_utf8(&second_cwd),
        [before, after],
    );
}

fn assert_prompt_suffix(prompt: &str, cwd: &str, bounds: [f64; 2]) {
    let suffixes = bounds.map(|now| {
        let fields = pi_js_compat::date::local_date_fields(pi_js_compat::date::time_clip_millis(now).unwrap()).unwrap();
        format!(
            "\nCurrent date: {}-{:02}-{:02}\nCurrent working directory: {cwd}",
            fields.year,
            fields.month + 1,
            fields.day
        )
    });
    assert!(suffixes.iter().any(|suffix| prompt.ends_with(suffix)), "{prompt}");
}
