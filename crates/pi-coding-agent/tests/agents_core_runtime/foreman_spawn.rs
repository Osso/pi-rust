use super::*;
use pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation;

const TYPES: [&str; 6] = [
    "browser",
    "explore",
    "implement",
    "verifier",
    "documentation-update",
    "reviewer",
];

#[tokio::test]
async fn foreman_spawns_all_profiles_as_ordinary_children_and_cannot_nest() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let handles = create_multi_agent_runtime_handles();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let id = super::foreman_lifecycle::start_foreman(&store, &handles, &ctx).await;
    let (_lead, lead) = test_context_with_store(&test, Some(store.clone()), Some(id.to_utf8().unwrap()), true).await;
    let gates = Arc::new(Mutex::new(Vec::new()));
    let factory = gated_children(gates.clone());
    let spawn = |params| {
        spawn_agent(spawn_runtime_input(
            store.clone(),
            lead.clone(),
            &handles,
            factory.clone(),
            params,
        ))
    };
    assert_profiles(&test, &store, &id, spawn).await;
    let end = pi_coding_agent::bundled_extensions::agents_core::child_report::create_foreman_end_turn_tool_definition();
    let waiting = (end.execute)(
        "wait".into(),
        json!({"reason":"Await results"}),
        None,
        None,
        Some(lead.clone()),
    )
    .await
    .unwrap();
    assert_eq!(waiting.terminate, Some(true));
    assert_refusals(spawn).await;
    assert_eq!(store.list_descendants(&id).len(), TYPES.len());
    for gate in gates.lock().unwrap().iter() {
        gate.notify_one();
    }
    let params = CancelAgentParams {
        agent_id: id,
        reason: None,
    };
    cancel_agent(&store, &handles, &params, &test.session_id).await.unwrap();
}

fn gated_children(gates: Arc<Mutex<Vec<Arc<tokio::sync::Notify>>>>) -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::new(move |input| {
        let mut session = FakeSession::new("done", Some(&input.agent.id.to_utf8().unwrap()));
        let gate = Arc::new(tokio::sync::Notify::new());
        gates.lock().unwrap().push(gate.clone());
        session.prompt_gate = Some(gate);
        Box::pin(async move { Ok(Arc::new(session) as Arc<dyn ChildAgentSession>) })
    })
}

type SpawnResult = Result<AgentToolResult, pi_coding_agent::core::extensions::types::HandlerError>;

async fn assert_profiles<F: Future<Output = SpawnResult>>(
    test: &TestDir,
    store: &Arc<MultiAgentStore>,
    id: &JsString,
    spawn: impl Fn(Value) -> F,
) {
    for name in TYPES {
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            spawn(json!({"agentType":name, "prompt":"work"})),
        )
        .await
        .expect("spawn must not wait for the child")
        .unwrap();
        let details = result.details.unwrap();
        assert_eq!(details["dispatched"], json!(true));
        let child_id = details["agent"]["id"].as_string().unwrap();
        let child = store.get_agent(child_id).unwrap();
        assert_eq!(child.agent_type, name);
        assert_eq!(child.parent_id.as_ref(), Some(id));
        assert!(!is_explore_consultation(&child));
        assert_ordinary_child_limits(test, store, child_id).await;
    }
}

async fn assert_refusals<F: Future<Output = SpawnResult>>(spawn: impl Fn(Value) -> F) {
    let nested = spawn(json!({"agentType":" foreman ", "prompt":"nest"}))
        .await
        .unwrap_err();
    assert_eq!(nested.message, "Foreman agents cannot spawn another foreman.");
    let spoof = spawn(json!({"agentType":"implement", "parentId":"main", "prompt":"work"}))
        .await
        .unwrap_err();
    assert_eq!(spoof.message, "Spawned children must belong to the requesting agent.");
    let model = spawn(json!({"agentType":"implement", "prompt":"work", "model":"proxy/other"}))
        .await
        .unwrap_err();
    assert!(model.message.contains("unknown field `model`"), "{:?}", model.message);
}

async fn assert_ordinary_child_limits(test: &TestDir, store: &Arc<MultiAgentStore>, id: &JsString) {
    let (_runner, ctx) = test_context_with_store(test, Some(store.clone()), Some(id.to_utf8().unwrap()), true).await;
    for name in ["implement", "foreman"] {
        let input = spawn_runtime_input(
            store.clone(),
            ctx.clone(),
            &create_multi_agent_runtime_handles(),
            fake_factory("unused", true),
            json!({"agentType":name,"prompt":"work"}),
        );
        let error = spawn_agent(input).await.unwrap_err();
        assert_eq!(error.message, "Child agents can only spawn explore consultations.");
    }
}

#[tokio::test]
async fn main_cannot_create_a_nested_or_remote_foreman() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let parent = seed_child(&store, &test, "worker", "worker-session");
    for params in [
        json!({"agentType":"foreman", "parentId":parent.id, "prompt":"nested"}),
        json!({"agentType":"foreman", "host":"another-server", "prompt":"remote"}),
    ] {
        let input = spawn_runtime_input(
            store.clone(),
            ctx.clone(),
            &create_multi_agent_runtime_handles(),
            fake_factory("unused", true),
            params,
        );
        assert!(spawn_agent(input).await.unwrap_err().message.contains("foreman"));
    }
    assert!(store.list_descendants(&parent.id).is_empty());
}
