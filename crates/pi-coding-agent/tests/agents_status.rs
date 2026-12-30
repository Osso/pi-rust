//! Agents-status tree ordering, formatting and widget lifetime.
use crate::mode_harness::assert_golden;
#[path = "agents_status_widget.rs"]
pub mod widget;
use pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent;
use pi_coding_agent::bundled_extensions::agents_status::{
    collect_agent_rows, describe_agent_kind, render_agents_status,
};
use pi_coding_agent::core::multi_agent_store::{AgentLifecycle, AgentSnapshot};
use pi_coding_agent::modes::interactive::theme::get_theme_by_name;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

fn agent(id: &str, parent: Option<&str>, lifecycle: AgentLifecycle, updated: &str) -> AgentSnapshot {
    let mut agent = empty_agent(id);
    agent.parent_id = parent.map(JsString::from);
    agent.display_name = JsString::from("  名称 ") + id + "\nname";
    agent.agent_type = "explore".into();
    agent.lifecycle = lifecycle;
    agent.created_at = "2026-10-25T00:00:00.000Z".into();
    agent.updated_at = updated.into();
    agent
}

#[test]
fn status_tree_orders_rows_and_renders_every_width_lifecycle_and_linger() {
    let theme = get_theme_by_name(&"dark".into()).unwrap();
    let mut agents = vec![
        agent("root", None, AgentLifecycle::Running, "2026-10-25T00:00:15.000Z"),
        agent(
            "child",
            Some("root"),
            AgentLifecycle::WaitingForInput,
            "2026-10-25T00:00:15.000Z",
        ),
        agent(
            "grandchild",
            Some("child"),
            AgentLifecycle::SteeringPending,
            "2026-10-25T00:00:15.000Z",
        ),
        agent(
            "orphan",
            Some("expired"),
            AgentLifecycle::Running,
            "2026-10-25T00:00:15.000Z",
        ),
        agent("failed", None, AgentLifecycle::Failed, "2026-10-25T00:00:15.000Z"),
        agent("aborted", None, AgentLifecycle::Aborted, "2026-10-25T00:00:15.000Z"),
        agent("done", None, AgentLifecycle::Completed, "2026-10-25T00:00:15.000Z"),
        agent("expired", None, AgentLifecycle::Completed, "2026-10-25T00:00:05.000Z"),
        agent(
            "cancelling",
            Some("root"),
            AgentLifecycle::Cancelling,
            "2026-10-25T00:00:16.000Z",
        ),
        agent("extra1", None, AgentLifecycle::Running, "2026-10-25T00:00:15.000Z"),
        agent("extra2", None, AgentLifecycle::Running, "2026-10-25T00:00:15.000Z"),
        agent("extra3", None, AgentLifecycle::Running, "2026-10-25T00:00:15.000Z"),
    ];
    agents[0].model = Some(
        pi_js_compat::js_json::from_value(
            &json!({"modelId":"wide-模型","providerId":"fixture","thinkingLevel":"high"}),
        )
        .unwrap(),
    );
    agents[0].current_activity = Some(pi_js_compat::js_json::from_value(&json!({"phase":"tool","toolCallId":"call1","toolName":"read","detail":"a\nb.rs","startedAt":"2026-10-25T00:00:15.000Z"})).unwrap());
    agents[2].current_activity = Some(
        pi_js_compat::js_json::from_value(&json!({"phase":"thinking","startedAt":"2026-10-25T00:00:14.000Z"})).unwrap(),
    );
    agents[4].error = Some(pi_js_compat::js_json::from_value(&json!({"message":"failed\nrequest"})).unwrap());
    let now = pi_js_compat::date::date_parse("2026-10-25T00:00:20.000Z");
    // Children follow their parent depth-first; an orphan whose parent expired is a root; the expired
    // completed agent has outlived its linger and is gone.
    let ordered: Vec<(String, usize)> = collect_agent_rows(&agents, now)
        .iter()
        .map(|row| (row.agent.id.to_utf8_lossy(), row.depth))
        .collect();
    let expected = [
        ("root", 0),
        ("child", 1),
        ("grandchild", 2),
        ("cancelling", 1),
        ("orphan", 0),
        ("extra1", 0),
        ("extra2", 0),
        ("extra3", 0),
        ("failed", 0),
        ("aborted", 0),
        ("done", 0),
    ];
    assert_eq!(ordered, expected.map(|(id, depth)| (id.to_owned(), depth)).to_vec());
    let mut lines = Vec::new();
    for values in [vec![], agents[..1].to_vec(), agents.clone(), agents[4..].to_vec()] {
        let rows: Vec<JsValue> = collect_agent_rows(&values, now)
            .iter()
            .map(|row| json!({"id":row.agent.id,"depth":row.depth}))
            .collect();
        let kinds = json!(values.iter().map(describe_agent_kind).collect::<Vec<_>>());
        lines.push(pi_js_compat::js_json::stringify_lossless(
            &json!({"rows":rows,"kinds":kinds}),
        ));
        for width in [0, 1, 8, 24, 54, 60, 120] {
            let rendered = json!(render_agents_status(&values, width, now, &theme));
            lines.push(pi_js_compat::js_json::stringify_lossless(
                &json!({"width":width,"lines":rendered}),
            ));
        }
    }
    assert_golden("agents_status/status_tree", &lines);
}

#[test]
fn a_running_background_job_shows_running_not_starting() {
    let theme = get_theme_by_name(&"dark".into()).unwrap();
    let mut job = agent("bash_1", None, AgentLifecycle::Running, "2026-10-25T00:00:15.000Z");
    job.detached = Some(true);
    job.agent_type = "background".into();
    let child = agent("agent_1", None, AgentLifecycle::Running, "2026-10-25T00:00:15.000Z");
    let now = pi_js_compat::date::date_parse("2026-10-25T00:00:20.000Z");
    let rendered = |agent: &AgentSnapshot| {
        render_agents_status(std::slice::from_ref(agent), 120, now, &theme)
            .iter()
            .map(|line| pi_coding_agent::utils::ansi::strip_ansi(line).to_utf8_lossy())
            .collect::<String>()
    };
    let both = [job.clone(), child.clone()];
    let ids: Vec<_> = collect_agent_rows(&both, now)
        .iter()
        .map(|row| row.agent.id.to_utf8_lossy())
        .collect();
    assert_eq!(ids, ["agent_1", "bash_1"], "jobs follow the agents");
    let job_line = rendered(&job);
    assert!(job_line.contains(" background job "), "{job_line}");
    assert!(job_line.contains(" running "), "{job_line}");
    assert!(!job_line.contains("starting"), "{job_line}");
    assert!(
        rendered(&child).contains(" starting "),
        "a child agent before its first activity is starting"
    );
}
