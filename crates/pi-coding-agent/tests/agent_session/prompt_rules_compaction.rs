use super::*;
use pi_ai::providers::faux::FauxResponseStep;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, NoTools, create_agent_session};
use std::path::Path;
use std::sync::Mutex;

const OLD_RULE: &str = "Use the original checklist.";
const NEW_RULE: &str = "Use the revised checklist.";

#[tokio::test]
async fn live_compaction_rereads_edited_rule() {
    let directory = tempfile::tempdir().expect("session directory");
    let rules_dir = directory.path().join("rules");
    std::fs::create_dir(&rules_dir).expect("create rules directory");
    let rule = rules_dir.join("checklist.md");
    std::fs::write(&rule, OLD_RULE).expect("write original rule");
    let faux = faux_provider(RegisterFauxProviderOptions {
        models: Some(vec![faux_model()]),
        ..Default::default()
    });
    let session = create_session_with_disk_rules(directory.path(), &faux).await;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded_requests = Arc::clone(&requests);
    let turn = FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
        recorded_requests
            .lock()
            .unwrap()
            .push(context.system_prompt.expect("provider system prompt"));
        Box::pin(async { Ok(faux_assistant_message("Done.", Default::default())) })
    }));
    faux.set_responses(vec![
        turn.clone(),
        turn.clone(),
        faux_assistant_message("Earlier work summarized.", Default::default()).into(),
        turn,
    ]);

    session.prompt("Start work", PromptOptions::default()).await.unwrap();
    std::fs::write(&rule, NEW_RULE).expect("edit rule while session is open");
    session.prompt("Continue work", PromptOptions::default()).await.unwrap();
    {
        let requests = requests.lock().unwrap();
        let [initial, before_compaction] = requests.as_slice() else {
            panic!("expected two requests before compaction, got {}", requests.len());
        };
        assert!(initial.contains(OLD_RULE));
        assert!(!initial.contains(NEW_RULE));
        assert_eq!(
            before_compaction, initial,
            "editing a rule must not refresh the prompt yet"
        );
    }
    let session_file = session.session_file().expect("transcript file");
    assert_eq!(read_saved_rules(&session_file), OLD_RULE);

    session.compact(None).await.expect("compact the same session");
    session.prompt("Resume work", PromptOptions::default()).await.unwrap();
    let requests = requests.lock().unwrap();
    let [_, _, after_compaction] = requests.as_slice() else {
        panic!(
            "expected one turn request after compaction, got {} total",
            requests.len()
        );
    };
    assert!(
        after_compaction.contains(NEW_RULE),
        "first request must use the edited rule"
    );
    assert!(
        !after_compaction.contains(OLD_RULE),
        "first request must omit the old rule"
    );
    assert_eq!(read_saved_rules(&session_file), NEW_RULE);
    session.dispose();
}

async fn create_session_with_disk_rules(directory: &Path, faux: &FauxProviderHandle) -> AgentSession {
    let cwd = JsString::from(directory.to_str().expect("UTF-8 directory"));
    let session_dir = JsString::from(directory.join("sessions").display().to_string());
    let settings = serde_json::from_value(json!({
        "compaction": {"enabled": true, "idle": false, "keepRecentMessages": 2},
        "retry": {"enabled": false}
    }))
    .expect("settings");
    create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(model_registry(faux).await),
        model: Some(faux.get_model(None).expect("faux model")),
        no_tools: Some(NoTools::All),
        no_skills: true,
        session_manager: Some(SessionManager::create(&cwd, Some(&session_dir), None).expect("persisted session")),
        settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(
            settings,
            SettingsManagerCreateOptions::default(),
        )))),
        ..Default::default()
    })
    .await
    .expect("session with the default resource loader")
    .session
}

fn read_saved_rules(session_file: &JsString) -> JsString {
    let saved = SessionManager::open_read_only(session_file, None).expect("read transcript");
    let basis = saved
        .branch_from_leaf(None)
        .map(|entry| entry.object())
        .find(|entry| {
            entry
                .get("customType")
                .and_then(JsValue::as_string)
                .is_some_and(|kind| kind == "system_prompt_basis")
        })
        .expect("latest saved system prompt basis");
    basis
        .get("data")
        .and_then(|data| data.get("rulesContent"))
        .and_then(JsValue::as_string)
        .expect("rules in the saved basis")
        .clone()
}
