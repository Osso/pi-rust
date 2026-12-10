use super::*;
use crate::core::session_control_db::{
    PostSupervisorRequestInput, PostUserQuestionInput, SupervisorReplyRoute, cancel_supervisor_request,
    claim_next_supervisor_request, complete_supervisor_request, post_supervisor_request, post_user_question,
};
use pi_js_compat::js_json as json;

fn fixture() -> (tempfile::TempDir, QuestionCenter) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("control.sqlite");
    let center = QuestionCenter {
        control_db_path: path.to_str().unwrap().into(),
        supervisor_session_id: Some("supervisor".into()),
    };
    (root, center)
}

fn post(center: &QuestionCenter, flags: &JsValue, routed: bool, kind: SupervisorRequestKind) -> i64 {
    let mut payload = flags.as_object().unwrap().clone();
    payload.insert("questions".into(), json!([{"question":"Which branch?"}]));
    let route = SupervisorReplyRoute {
        session_id: "agent-session".into(),
        agent_id: None,
        request_id: "ask-42".into(),
        host: Some("remote-host".into()),
    };
    post_supervisor_request(
        &center.control_db_path,
        &PostSupervisorRequestInput {
            sender_session_id: "agent-session".into(),
            project_id: "fixture".into(),
            kind,
            payload,
            reply_to: routed.then(|| js_json::to_value(&route).unwrap()),
            deadline_at: "9999-12-31T23:59:59.999Z".into(),
        },
    )
    .unwrap()
}

#[test]
fn gap_question_center_lists_and_reads_literal_flags() {
    let (_root, center) = fixture();
    let a1 = post(
        &center,
        &json!({"inbox":true,"blocking":true}),
        true,
        SupervisorRequestKind::Question,
    );
    let a2 = post(
        &center,
        &json!({"inbox":"true","blocking":1}),
        false,
        SupervisorRequestKind::Question,
    );
    let u = post_user_question(
        &center.control_db_path,
        &PostUserQuestionInput {
            target_host: None,
            target_session_id: "user-target".into(),
            question: "Which tool?".into(),
            parent_id: None,
        },
    )
    .unwrap();
    let conn = rusqlite::Connection::open(js_json::encode_node_utf8(&center.control_db_path)).unwrap();
    let now = pi_js_compat::date::js_now_millis() as i64;
    let date = |seconds: i64| crate::utils::iso_time::format_iso_millis(now - seconds * 1000);
    for (id, date) in [(a1, date(3)), (a2, date(1))] {
        conn.execute(
            "UPDATE supervisor_requests SET created_at=? WHERE id=?",
            rusqlite::params![date, id],
        )
        .unwrap();
    }
    conn.execute(
        "UPDATE user_questions SET created_at=? WHERE id=?",
        rusqlite::params![date(2), u],
    )
    .unwrap();
    let list = list_question_entries(&center).unwrap();
    assert_eq!(
        list.iter().map(|e| e.ref_id().to_utf8_lossy()).collect::<Vec<_>>(),
        [format!("a{a2}"), format!("u{u}"), format!("a{a1}")]
    );
    let first = list[0].to_js_value();
    assert_eq!(first["toolCallId"], json!(format!("a{a2}")));
    assert_eq!(first["blocking"], json!(false));
    assert_eq!(first["inbox"], json!(false));
    assert_eq!(first["session"], json!({"sessionId":"agent-session"}));
    assert!(first.get("answers").is_none());
    assert!(first.get("revisedAt").is_none());
    let routed = list[2].to_js_value();
    assert_eq!(routed["toolCallId"], json!("ask-42"));
    assert_eq!(routed["blocking"], json!(true));
    assert_eq!(routed["inbox"], json!(true));
    assert_eq!(
        routed["session"],
        json!({"sessionId":"agent-session","host":"remote-host"})
    );
    let user = list[1].to_js_value();
    assert_eq!(user["question"], json!("Which tool?"));
    assert!(user.get("answer").is_none());
    assert!(user.get("parentId").is_none());
    for entry in list {
        assert_eq!(read_question_entry(&center, entry.ref_id()).unwrap(), entry);
    }
}

#[test]
fn gap_question_center_reference_errors() {
    let (_root, center) = fixture();
    let wrong = post(&center, &json!({}), false, SupervisorRequestKind::SupervisorAdvisory);
    for (reference, message) in [
        (
            "bad".to_owned(),
            "Invalid question reference bad; expected a<id> or u<id>.".to_owned(),
        ),
        ("a999".into(), "No stored agent question a999.".into()),
        ("u999".into(), "No stored user question u999.".into()),
        (format!("a{wrong}"), format!("No stored agent question a{wrong}.")),
    ] {
        assert_eq!(
            read_question_entry(&center, &reference.into())
                .unwrap_err()
                .message()
                .to_utf8_lossy(),
            message
        );
    }
}

#[test]
fn gap_question_center_follow_up_inherits_target() {
    let (_root, center) = fixture();
    let target = SessionAddress {
        session_id: "parent-target".into(),
        host: Some("remote-host".into()),
    };
    let parent = ask_agent(&center, &target, &"  Parent question? ".into(), None).unwrap();
    assert_eq!(parent.question, "Parent question?");
    assert_eq!(parent.session, target);
    let other = SessionAddress {
        session_id: "ignored".into(),
        host: None,
    };
    assert_eq!(
        ask_agent(&center, &other, &"   ".into(), Some(&parent))
            .unwrap_err()
            .message(),
        "The question is empty."
    );
    let follow = ask_agent(&center, &other, &"  Follow-up? ".into(), Some(&parent)).unwrap();
    assert_eq!(follow.session, target);
    assert_eq!(follow.question, "Follow-up?");
    assert_eq!(follow.parent_id, Some(parent.id));
    assert_eq!(
        read_question_entry(&center, &follow.ref_id).unwrap(),
        QuestionEntry::User(follow)
    );
}

fn read_agent(center: &QuestionCenter, id: i64) -> Box<AgentQuestionEntry> {
    let QuestionEntry::Agent(entry) = read_question_entry(center, &format!("a{id}").into()).unwrap() else {
        panic!("agent question expected")
    };
    entry
}

#[test]
fn escalated_question_screenshot_round_trips_with_answer() {
    use crate::core::session_control_db::{QuestionAnswerImage, SupervisorResponse, list_runtime_mailbox_messages};
    let (_root, center) = fixture();
    let id = post(&center, &json!({}), true, SupervisorRequestKind::Question);
    let token = "image-claim".into();
    claim_next_supervisor_request(&center.control_db_path, &token)
        .unwrap()
        .unwrap();
    complete_supervisor_request(
        &center.control_db_path,
        id,
        &token,
        &json!({"kind":"escalate","reason":"Ask user"}),
    )
    .unwrap();
    let images = vec![QuestionAnswerImage {
        question: "Which branch?".into(),
        mime_type: "image/png".into(),
        data: "aW1hZ2U=".into(),
    }];
    let answers = json!({"Which branch?":"[image 1]"});
    answer_agent_question(&center, &read_agent(&center, id), answers.as_object().unwrap(), &images).unwrap();
    let stored = read_supervisor_request(&center.control_db_path, id)
        .unwrap()
        .unwrap()
        .response
        .unwrap();
    let response: SupervisorResponse = js_json::from_value(&stored).unwrap();
    let SupervisorResponse::Answer { answers, .. } = response else {
        panic!("expected answer")
    };
    assert_eq!(answers[&JsString::from("Which branch?")].images, images);
    let old: SupervisorResponse =
        js_json::from_value(&json!({"kind":"answer","answers":{"Which branch?":{"answer":"main","reason":""}}}))
            .unwrap();
    let SupervisorResponse::Answer { answers, .. } = old else {
        panic!("expected old answer")
    };
    assert!(answers[&JsString::from("Which branch?")].images.is_empty());
    let mail = list_runtime_mailbox_messages(&center.control_db_path).unwrap();
    assert!(
        mail.iter()
            .any(|message| js_json::parse_lossless(&message.body).unwrap()["response"] == stored)
    );
}

#[test]
fn gap_question_center_open_revision_and_late_answer() {
    let (_root, center) = fixture();
    let id = post(&center, &json!({}), true, SupervisorRequestKind::Question);
    let token = "test-claim".into();
    assert_eq!(
        claim_next_supervisor_request(&center.control_db_path, &token)
            .unwrap()
            .unwrap()
            .id,
        id
    );
    complete_supervisor_request(
        &center.control_db_path,
        id,
        &token,
        &json!({"kind":"escalate","reason":"Ask user"}),
    )
    .unwrap();
    let entry = read_agent(&center, id);
    assert_eq!(entry.state, AgentQuestionState::Open);
    for (answers, message) in [
        (json!({}), "Missing answer for \"Which branch?\".".to_owned()),
        (
            json!({"Which branch?":"  "}),
            "Missing answer for \"Which branch?\".".to_owned(),
        ),
        (
            json!({"Which branch":"main"}),
            format!("a{id} does not ask \"Which branch\"."),
        ),
    ] {
        assert_eq!(
            answer_agent_question(&center, &entry, answers.as_object().unwrap(), &[])
                .unwrap_err()
                .message()
                .to_utf8_lossy(),
            message
        );
    }
    let answers = json!({"Which branch?":"main"});
    assert_eq!(
        answer_agent_question(&center, &entry, answers.as_object().unwrap(), &[]).unwrap(),
        AnswerOutcome::Answered
    );
    let entry = read_agent(&center, id);
    assert_eq!(entry.state, AgentQuestionState::Answered);
    assert_eq!(entry.answers.unwrap(), *answers.as_object().unwrap());
    let revised = json!({"Which branch?":"release"});
    assert_eq!(
        answer_agent_question(&center, &read_agent(&center, id), revised.as_object().unwrap(), &[]).unwrap(),
        AnswerOutcome::Revised
    );
    assert_eq!(read_agent(&center, id).answers.unwrap(), *revised.as_object().unwrap());
    let late = post(&center, &json!({}), true, SupervisorRequestKind::Question);
    assert!(cancel_supervisor_request(&center.control_db_path, late, &"agent-session".into(), "cancelled").unwrap());
    let entry = read_agent(&center, late);
    assert_eq!(entry.state, AgentQuestionState::Cancelled);
    assert_eq!(
        answer_agent_question(&center, &entry, answers.as_object().unwrap(), &[]).unwrap(),
        AnswerOutcome::Answered
    );
    assert_eq!(
        read_agent(&center, late).answers.unwrap(),
        *answers.as_object().unwrap()
    );
}
