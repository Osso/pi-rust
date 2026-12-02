//! Combined operator and child grant lifecycles against the common frozen peer.

use super::{Client, Engine, Machine, Model, ModelRequest, Session, TIMEOUT, wait_agent_named, wait_online};
use futures_util::FutureExt as _;
use pi_coding_agent::cli::server_remote_grants::RemoteGrantStore;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::panic::{AssertUnwindSafe, resume_unwind};

const NOOP: &str = "grant-roundtrip-noop";
const MOCK_OUTPUT: &str = "grant-roundtrip-mock:spoke-id";
const REFUSED: &str = "remote_execution_refused";
const REMOTE_CHILD: &str = "grant-roundtrip-remote-child";
const REMOTE_ASSIGNMENT: &str = "Run the inert grant roundtrip fixture.";
const LOCAL_ASSIGNMENT: &str = "Run the inert grant roundtrip descendant fixture.";
const LOCAL_DONE: &str = "Local mock completed.";
const REMOTE_DONE: &str = "Remote mock completed.";

#[tokio::test]
async fn grant_roundtrip_native_hub_frozen_spoke() {
    mixed_pair(Engine::Native, Engine::Frozen).await;
}

#[tokio::test]
async fn grant_roundtrip_frozen_hub_native_spoke() {
    mixed_pair(Engine::Frozen, Engine::Native).await;
}

struct Peer {
    machine: Machine,
    client: Client,
    model: Model,
}

impl Peer {
    async fn start_parent(&mut self) -> Session {
        let parent = Session::start(&mut self.client, json!(self.machine.path("work")), false).await;
        parent
            .rpc_data(
                &mut self.client,
                json!({"type":"prompt","message":"Persist this fixture parent."}),
            )
            .await;
        end_fixture_turn(self.model.next().await, "Fixture parent ready.").await;
        parent.wait_idle(&mut self.client).await;
        parent
    }

    fn grant_store(&self) -> RemoteGrantStore {
        RemoteGrantStore::new(self.machine.path("agent"))
    }

    async fn issued_metadata(&mut self) -> Value {
        request_data(&mut self.client, "list_remote_grants", json!({})).await["grants"].clone()
    }
}

async fn mixed_pair(hub_engine: Engine, spoke_engine: Engine) {
    let hub_model = Model::new().await;
    let spoke_model = Model::new().await;
    let hub_machine = Machine::new(hub_engine, "hub-id", hub_model.endpoint, None);
    let mut spoke_machine = Machine::new(spoke_engine, "spoke-id", spoke_model.endpoint, Some(&hub_machine));
    spoke_machine.settings["server"]["allowRemoteExecution"] = json!(false);
    spoke_machine.write_settings();
    install_noop_browser(&hub_machine);
    install_noop_browser(&spoke_machine);

    let (hub_daemon, hub_client) = hub_machine.start_daemon().await;
    let (spoke_daemon, spoke_client) = spoke_machine.start_daemon().await;
    let mut hub = Peer {
        machine: hub_machine,
        client: hub_client,
        model: hub_model,
    };
    let mut spoke = Peer {
        machine: spoke_machine,
        client: spoke_client,
        model: spoke_model,
    };
    let result = AssertUnwindSafe(async {
        wait_online(&mut hub.client, spoke.machine.host).await;
        operator_roundtrip(&mut hub, &mut spoke).await;
        child_roundtrip(&mut hub, &mut spoke).await;
    })
    .catch_unwind()
    .await;
    drop(hub.client);
    drop(spoke.client);
    spoke_daemon.stop().await;
    hub_daemon.stop().await;
    let (hub_listener, spoke_listener) = tokio::join!(hub.model.finish(), spoke.model.finish());
    if let Err(failure) = result {
        resume_unwind(failure);
    }
    hub_listener.expect("hub model listener failed");
    spoke_listener.expect("spoke model listener failed");
}

fn install_noop_browser(machine: &Machine) {
    // Replace the harness's existing executable fixture. No real browser verb or browser is used.
    let script = format!(
        "#!/usr/bin/python3\nimport os, sys\nif sys.argv[1:] != [{NOOP:?}]:\n    sys.exit(1)\nprint('grant-roundtrip-mock:' + os.environ['PI_SERVER_HOST_ID'])\n"
    );
    std::fs::write(machine.path("bin/browser-cli"), script).unwrap();
}

async fn operator_roundtrip(hub: &mut Peer, spoke: &mut Peer) {
    let parent = hub.start_parent().await;
    let grantee = json!({"hostId":hub.machine.host,"sessionId":parent.id});
    let args = noop_args(spoke.machine.host);
    let cold = call_fixture_tool(&parent, &mut hub.client, "browser-cli", args.clone()).await;
    assert_tool_refused(&cold, "start_session");

    assert!(spoke.issued_metadata().await == json!([]), "issuer starts empty");
    let issued = request_data(&mut spoke.client, "grant_remote_execution", grantee.clone()).await;
    assert!(issued == json!({}), "issuance response must not expose a grant");
    let granted = observe_delivered_grant(hub, spoke, &parent.id).await;
    let admitted = call_fixture_tool(&parent, &mut hub.client, "browser-cli", args.clone()).await;
    assert!(
        admitted["content"][0]["text"] == format!("{MOCK_OUTPUT}\n"),
        "protected spoke returned the inert fixture output"
    );

    let revoked = request_data(&mut spoke.client, "revoke_remote_execution", grantee).await;
    assert!(revoked == json!({}), "operator revoke response is empty");
    assert!(
        spoke.issued_metadata().await == json!([]),
        "operator removed the issuance"
    );
    let held = hub
        .grant_store()
        .read_held_remote_grant(&parent.id, &spoke.machine.host.into())
        .unwrap();
    assert!(
        held.as_ref() == Some(&granted),
        "the grantee still holds the same now-invalid value"
    );
    let cached = call_fixture_tool(&parent, &mut hub.client, "browser-cli", args).await;
    // The failing command distinguishes a cached worker denial from a failed cold start.
    assert_tool_refused(&cached, "session_rpc");
    parent.stop(&mut hub.client).await;
}

async fn observe_delivered_grant(recipient: &Peer, issuer: &mut Peer, session_id: &str) -> JsString {
    let token = recipient
        .grant_store()
        .read_held_remote_grant(session_id, &issuer.machine.host.into())
        .unwrap()
        .expect("managed grantee received a held value");
    assert!(
        issuer
            .grant_store()
            .find_issued_remote_grant_hash(Some(&token))
            .is_some(),
        "the held value matches an issued grant"
    );
    let listed = issuer.issued_metadata().await;
    let timestamp = listed[0]["createdAt"].as_str().expect("grant creation timestamp");
    let expected = json!([{"hostId":recipient.machine.host,"sessionId":session_id,"createdAt":timestamp}]);
    assert!(
        listed == expected,
        "the only issued grant names the grantee and exposes metadata only"
    );
    token
}

async fn child_roundtrip(hub: &mut Peer, spoke: &mut Peer) {
    let parent = spoke.start_parent().await;
    let args = json!({"host":hub.machine.host,"cwd":hub.machine.path("work"),"context":"fresh",
        "displayName":REMOTE_CHILD,"grantHostAccess":true,"prompt":REMOTE_ASSIGNMENT});
    let spawned = call_fixture_tool(&parent, &mut spoke.client, "spawn_agent", args).await;
    assert!(
        spawned["details"]["dispatched"] == true,
        "the opted-in remote child was dispatched"
    );
    let first = hub.model.next().await;
    assert_message(&first, "user", REMOTE_ASSIGNMENT);
    let child = wait_agent_named(&parent, &mut spoke.client, REMOTE_CHILD, "running").await;
    let session_id = child["transcript"]["sessionId"]
        .as_str()
        .expect("remote child session ID");
    let granted = observe_delivered_grant(hub, spoke, session_id).await;
    run_child_and_descendant(first, &mut hub.model, spoke.machine.host).await;

    // Check terminal state and revocation while the grantor's parent worker is still alive.
    wait_agent_named(&parent, &mut spoke.client, REMOTE_CHILD, "completed").await;
    assert_child_grant_revoked(hub, spoke, &granted).await;
    parent.stop(&mut spoke.client).await;
}

async fn run_child_and_descendant(first: ModelRequest, model: &mut Model, grantor: &str) {
    let after_tool = run_noop_in_model(first, model, grantor).await;
    after_tool
        .respond(
            None,
            "spawn_agent",
            json!({"context":"fresh","prompt":LOCAL_ASSIGNMENT}),
        )
        .await;

    let (descendant, after_spawn) = next_descendant_and_parent(model).await;
    let descendant_done = run_noop_in_model(descendant, model, grantor).await;
    end_fixture_turn(after_spawn, "Waiting for the fixture descendant.").await;
    end_fixture_turn(descendant_done, LOCAL_DONE).await;

    let notice = model.next().await;
    assert!(
        notice.body["messages"].to_string().contains(LOCAL_DONE),
        "the remote child got the local descendant's completion"
    );
    end_fixture_turn(notice, REMOTE_DONE).await;
}

async fn next_descendant_and_parent(model: &mut Model) -> (ModelRequest, ModelRequest) {
    let first = model.next().await;
    let second = model.next().await;
    let (descendant, parent) = if last_message_contains(&first, "user", LOCAL_ASSIGNMENT) {
        (first, second)
    } else {
        (second, first)
    };
    assert_message(&descendant, "user", LOCAL_ASSIGNMENT);
    assert!(
        last_message(&parent)["role"] == "tool",
        "the remote child got its spawn result"
    );
    (descendant, parent)
}

async fn assert_child_grant_revoked(hub: &mut Peer, spoke: &mut Peer, granted: &JsString) {
    tokio::time::timeout(TIMEOUT, async {
        while spoke
            .grant_store()
            .find_issued_remote_grant_hash(Some(granted))
            .is_some()
        {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("child cleanup revoked the grant with no operator action");
    assert!(
        spoke.issued_metadata().await == json!([]),
        "child cleanup leaves no issuance"
    );
    let token = granted
        .to_utf8()
        .unwrap_or_else(|_| panic!("invalid fixture grant encoding"));
    let refused = hub
        .client
        .request(
            "start_session",
            json!({"hostId":spoke.machine.host,
        "cwd":spoke.machine.path("work"),"toolSession":true,"grant":token}),
        )
        .await;
    assert!(
        refused["success"] == false && refused["error"]["code"] == REFUSED,
        "the same child grant can no longer admit a tool worker"
    );
}

async fn run_noop_in_model(request: ModelRequest, model: &mut Model, grantor: &str) -> ModelRequest {
    request.respond(None, "browser-cli", noop_args(grantor)).await;
    let after_tool = model.next().await;
    assert_message(&after_tool, "tool", MOCK_OUTPUT);
    after_tool
}

fn noop_args(host: &str) -> Value {
    json!({"host":host,"commands":[[NOOP]]})
}

async fn end_fixture_turn(request: ModelRequest, text: &str) {
    request.respond(Some(text), "end_turn", json!({"reason":text})).await;
}

fn last_message(request: &ModelRequest) -> &Value {
    request.body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .expect("fixture model received a message")
}

fn last_message_contains(request: &ModelRequest, role: &str, text: &str) -> bool {
    let last = last_message(request);
    last["role"] == role && last["content"].to_string().contains(text)
}

fn assert_message(request: &ModelRequest, role: &str, text: &str) {
    assert!(
        last_message_contains(request, role, text),
        "expected fixture {role} message with {text}"
    );
}

async fn request_data(client: &mut Client, command: &str, params: Value) -> Value {
    let frame = client.request(command, params).await;
    // Never dump a response frame from a proof that issues a bearer value.
    assert!(frame["success"] == true, "expected {command} success");
    frame["data"].clone()
}

async fn call_fixture_tool(session: &Session, client: &mut Client, name: &str, params: Value) -> Value {
    let data = request_data(
        client,
        "session_rpc",
        json!({"sessionId":session.id,"runtimeInstanceId":session.runtime,
        "command":{"type":"call_tool","toolName":name,"params":params}}),
    )
    .await;
    let response = &data["response"];
    assert!(
        response["success"] == true,
        "expected a managed worker result for {name}"
    );
    response["data"]["result"].clone()
}

fn assert_tool_refused(result: &Value, command: &str) {
    let expected = format!("{command} failed: {REFUSED}:");
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        result["isError"] == true && text.contains(&expected),
        "expected the protected spoke to refuse {command}"
    );
}
