use super::*;

const SECRET: &str = "dummy recovery key 7431";

impl Fixture {
    async fn ask_secret(&self, timeout_secs: u64) -> UnixStream {
        self.send(json!({
            "kind":"secret","pid":std::process::id(),"startTime":self.start,
            "command":"secrets-broker-admin recover","purpose":"Open the test store","timeoutSecs":timeout_secs
        }))
        .await
    }

    async fn secret_prompts(&self) -> Vec<Value> {
        let reply = self.command(json!({"id":"list","type":"list_questions"})).await;
        let prompts = reply["data"]["secretPrompts"].as_array().unwrap().clone();
        prompts
            .into_iter()
            .filter(|prompt| prompt["sessionId"] == self.session.as_str())
            .collect()
    }

    async fn wait_secret_prompts(&self, count: usize) -> Vec<Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let prompts = self.secret_prompts().await;
            if prompts.len() == count || tokio::time::Instant::now() > deadline {
                return prompts;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn answer_secret(&self, prompt: &Value) -> Value {
        self.command(answer_frame(prompt)).await
    }
}

fn answer_frame(prompt: &Value) -> Value {
    json!({"id":"answer","type":"answer_secret_prompt","dialogId":prompt["dialogId"],"value":SECRET})
}

#[tokio::test]
async fn secret_reaches_only_the_broker() {
    let fixture = fixture(own_uid());
    let mut broker = fixture.ask_secret(60).await;
    let prompts = fixture.wait_secret_prompts(1).await;
    assert_eq!(
        rustix::process::dumpable_behavior().unwrap(),
        rustix::process::DumpableBehavior::NotDumpable
    );
    assert_eq!(prompts[0]["title"], "secrets-broker-admin recover");
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    assert_eq!(prompts[0]["rootRef"], format!("{host}/{}", fixture.session));
    assert_eq!(
        prompts[0]["broker"],
        json!({
            "hostId":pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy(),
            "command":"secrets-broker-admin recover","purpose":"Open the test store"
        })
    );

    let answered = fixture.answer_secret(&prompts[0]).await;
    assert_eq!(answered["success"], true);
    assert!(!answered.to_string().contains(SECRET));
    assert_eq!(
        reply_line(&mut broker).await,
        Some(json!({"status":"answered","secret":SECRET}))
    );
    assert_eq!(fixture.wait_secret_prompts(0).await, Vec::<Value>::new());
    let repeated = fixture.answer_secret(&prompts[0]).await;
    assert_eq!(repeated["error"]["code"], "already_resolved");
}

#[tokio::test]
async fn cancelled_secret_prompt_gives_the_broker_no_value() {
    let fixture = fixture(own_uid());
    let mut broker = fixture.ask_secret(60).await;
    let prompt = fixture.wait_secret_prompts(1).await.remove(0);
    let reply = fixture
        .command(json!({"id":"answer","type":"answer_secret_prompt","dialogId":prompt["dialogId"],"cancelled":true}))
        .await;
    assert_eq!(reply["success"], true);
    assert_eq!(reply_line(&mut broker).await, Some(json!({"status":"cancelled"})));
}

#[tokio::test]
async fn invalid_secret_answers_keep_the_prompt_open() {
    let fixture = fixture(own_uid());
    let _broker = fixture.ask_secret(60).await;
    let prompt = fixture.wait_secret_prompts(1).await.remove(0);
    for value in [String::new(), "x".repeat(8 * 1024 + 1)] {
        let mut frame = answer_frame(&prompt);
        frame["value"] = json!(value);
        assert_eq!(fixture.command(frame).await["error"]["code"], "invalid_request");
    }
    assert_eq!(fixture.secret_prompts().await.len(), 1);
}

#[tokio::test]
async fn secret_prompt_timeout_withdraws_the_prompt() {
    let fixture = fixture(own_uid());
    let mut broker = fixture.ask_secret(1).await;
    let prompt = fixture.wait_secret_prompts(1).await.remove(0);
    assert_eq!(reply_line(&mut broker).await, Some(json!({"status":"timeout"})));
    let late = fixture.answer_secret(&prompt).await;
    assert_eq!(late["error"]["code"], "already_resolved");
}

#[tokio::test]
async fn broker_disconnect_withdraws_the_secret_prompt() {
    let fixture = fixture(own_uid());
    let broker = fixture.ask_secret(60).await;
    let prompt = fixture.wait_secret_prompts(1).await.remove(0);
    drop(broker);
    assert_eq!(fixture.wait_secret_prompts(0).await, Vec::<Value>::new());
    let late = fixture.answer_secret(&prompt).await;
    assert_eq!(late["error"]["code"], "already_resolved");
}

#[tokio::test]
async fn root_cannot_ask_for_a_secret() {
    let fixture = fixture_with(NO_AUTHD_UID, own_uid(), None);
    let mut root = fixture.ask_secret(60).await;
    assert_eq!(reply_line(&mut root).await, Some(json!({"status":"error"})));
    assert_eq!(fixture.secret_prompts().await, Vec::<Value>::new());
}

#[tokio::test]
async fn an_agent_cannot_answer_a_secret_prompt() {
    use crate::cli::server_command::AgentPeer;
    let fixture = fixture(own_uid());
    let _broker = fixture.ask_secret(60).await;
    let prompt = fixture.wait_secret_prompts(1).await.remove(0);
    let agent = ClientPeer::Agent(AgentPeer {
        host_id: pi_coding_agent_base::server_wire::server_host_id(),
        session_id: fixture.session.as_str().into(),
    });
    for peer in [agent, ClientPeer::UnmappedAgent] {
        let refused = fixture.command_as(peer, answer_frame(&prompt)).await;
        assert_eq!(refused["success"], false);
    }
    assert_eq!(fixture.secret_prompts().await.len(), 1);
}
