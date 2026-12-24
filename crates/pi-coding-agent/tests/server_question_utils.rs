use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use pi_coding_agent::cli::server_command::DirectQuestion;
use pi_coding_agent::cli::server_question_utils::{WorkerQuestionView, question_updates};
use pi_coding_agent::config::{env_agent_dir, env_state_dir};
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request,
    complete_supervisor_request, get_control_db_path, post_supervisor_request, retain_control_db_connection,
};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless};
use serde_json::{Value, json};
use tempfile::TempDir;

static ENVIRONMENT_LOCK: Mutex<()> = Mutex::new(());

struct EnvironmentRestore {
    agent_name: String,
    state_name: String,
    agent_dir: Option<JsString>,
    state_dir: Option<JsString>,
}

impl Drop for EnvironmentRestore {
    fn drop(&mut self) {
        restore_environment(&self.agent_name, self.agent_dir.take());
        restore_environment(&self.state_name, self.state_dir.take());
    }
}

struct QuestionEnvironment {
    _restore: EnvironmentRestore,
    _temp: TempDir,
    agent_dir: PathBuf,
    state_dir: PathBuf,
}

impl QuestionEnvironment {
    fn new() -> Self {
        let temp = TempDir::new().expect("temporary question environment");
        let agent_dir = temp.path().join("agent");
        let state_dir = temp.path().join("state");
        fs::create_dir_all(&agent_dir).expect("create temporary agent directory");
        fs::create_dir_all(&state_dir).expect("create temporary state directory");
        let agent_env = env_agent_dir();
        let state_env = env_state_dir();
        let restore = EnvironmentRestore {
            agent_name: agent_env.clone(),
            state_name: state_env.clone(),
            agent_dir: pi_js_compat::process_env::get_native(&agent_env),
            state_dir: pi_js_compat::process_env::get_native(&state_env),
        };
        pi_js_compat::process_env::set(&agent_env, agent_dir.to_string_lossy().as_ref());
        pi_js_compat::process_env::set(&state_env, state_dir.to_string_lossy().as_ref());
        Self {
            _restore: restore,
            _temp: temp,
            agent_dir,
            state_dir,
        }
    }

    fn write_settings(&self, settings: Value) {
        fs::write(self.agent_dir.join("settings.json"), settings.to_string()).expect("write isolated settings");
    }

    fn control_db_path(&self) -> JsString {
        get_control_db_path(self.state_dir.to_string_lossy().as_ref())
    }
}

fn restore_environment(name: &str, previous: Option<JsString>) {
    match previous {
        Some(value) => pi_js_compat::process_env::set(name, &encode_node_utf8(&value)),
        None => pi_js_compat::process_env::remove(name),
    }
}

fn frame(value: Value) -> JsValue {
    parse_lossless(value.to_string()).expect("fixture is valid JSON")
}

fn seed_agent_question(path: &JsString, session_id: &str, inbox: bool) -> i64 {
    let mut payload = JsObject::new();
    payload.insert(
        "questions".into(),
        frame(json!([{"question":"Which runner?","header":"Runner","options":[{"label":"vitest"}]}])),
    );
    payload.insert("toolCallId".into(), JsValue::String("stored-tool".into()));
    payload.insert("blocking".into(), JsValue::Bool(true));
    if inbox {
        payload.insert("inbox".into(), JsValue::Bool(true));
    }
    let reply_to = pi_js_compat::js_json::to_value(&SupervisorReplyRoute {
        session_id: session_id.into(),
        agent_id: None,
        request_id: format!("request-{session_id}").into(),
        host: None,
    })
    .expect("serialize reply route");
    let request_id = post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: session_id.into(),
            project_id: "server-question-utils-test".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: Some(reply_to),
            deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
        },
    )
    .expect("store agent question");
    let claim = JsString::from(format!("claim-{session_id}"));
    let claimed = claim_next_supervisor_request(path.clone(), &claim)
        .expect("claim agent question")
        .expect("new question is claimable");
    assert_eq!(claimed.id, request_id);
    let response = pi_js_compat::js_json::to_value(&json!({"kind":"escalate","reason":"The user decides."}))
        .expect("serialize escalation response");
    complete_supervisor_request(path.clone(), request_id, &claim, &response).expect("mark agent question escalated");
    request_id
}

#[test]
fn answered_user_history_stays_hidden_but_still_reports_invalid_rows() {
    use pi_coding_agent::core::session_control_db::list_user_questions;
    let _guard = ENVIRONMENT_LOCK.lock().unwrap();
    let environment = QuestionEnvironment::new();
    environment.write_settings(json!({"supervisor":{"sessionId":"local"}}));
    let path = environment.control_db_path();
    let agent = seed_agent_question(&path, "visible-session", true);
    let db = rusqlite::Connection::open(encode_node_utf8(&path)).unwrap();
    db.execute_batch(
        "INSERT INTO user_questions (target_session_id, question, status, answer, created_at, answered_at)
         VALUES ('session', 'Use the local copy?', 'answered', 'yes', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP);",
    )
    .unwrap();
    let updates = question_updates(&[], &[]).unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["questionId"], JsValue::String(format!("a{agent}").into()));
    assert_eq!(list_user_questions(&path).unwrap().len(), 1);

    for invalid in [
        "target_host = X'41'",
        "target_session_id = X'41'",
        "question = X'41'",
        "answer = X'41'",
        "created_at = CAST(X'FF' AS TEXT)",
        "answered_at = CAST(X'FF' AS TEXT)",
        "parent_id = 'not an integer'",
        "question = X'41', answer = X'42'",
    ] {
        db.execute(&format!("UPDATE user_questions SET {invalid}"), []).unwrap();
        let expected = list_user_questions(&path).unwrap_err();
        assert_eq!(
            question_updates(&[], &[]).unwrap_err().message(),
            expected.message(),
            "{invalid}"
        );
        db.execute_batch(
            "UPDATE user_questions SET target_host = NULL, target_session_id = 'session', question = 'Q',
            answer = 'yes', created_at = CURRENT_TIMESTAMP, answered_at = CURRENT_TIMESTAMP, parent_id = NULL",
        )
        .unwrap();
    }
    assert_eq!(question_updates(&[], &[]).unwrap(), updates);
}

#[test]
fn escalated_rpc_questions_reach_the_inbox_once_their_dialog_is_gone() {
    let _guard = ENVIRONMENT_LOCK.lock().unwrap();
    let environment = QuestionEnvironment::new();
    environment.write_settings(json!({"supervisor":{"sessionId":"local"}}));
    let path = environment.control_db_path();
    let restarted = seed_agent_question(&path, "restarted-session", false);
    let live = seed_agent_question(&path, "live-session", false);

    let live_session = JsString::from("live-session");
    let mut direct_questions = indexmap::IndexMap::new();
    direct_questions.insert(
        JsString::from("dialog-1"),
        DirectQuestion {
            dialog_id: "dialog-1".into(),
            tool_call_id: "request-live-session".into(),
            blocking: true,
            created_at: "2026-12-09T00:00:00.000Z".into(),
            questions: frame(json!([{"question":"Which runner?"}])),
            supervisor_review: true,
            supervisor_escalated: true,
        },
    );
    let answered = indexmap::IndexMap::new();
    let workers = [WorkerQuestionView {
        session_id: &live_session,
        local_session_path: None,
        project_name: None,
        direct_questions: &direct_questions,
        answered_direct_questions: &answered,
    }];

    let ids: Vec<_> = question_updates(&workers, &[])
        .unwrap()
        .iter()
        .map(|question| question["questionId"].as_string().unwrap().to_utf8_lossy())
        .collect();
    assert_eq!(
        ids,
        [format!("a{restarted}"), "dialog-1".to_owned()],
        "live a{live} is listed once"
    );
    let after_restart: Vec<_> = question_updates(&[], &[])
        .unwrap()
        .iter()
        .map(|question| question["questionId"].as_string().unwrap().to_utf8_lossy())
        .collect();
    assert_eq!(after_restart, [format!("a{live}"), format!("a{restarted}")]);
}

#[test]
fn only_live_spoke_dialogs_hide_stored_questions() {
    let _guard = ENVIRONMENT_LOCK.lock().unwrap();
    let environment = QuestionEnvironment::new();
    environment.write_settings(json!({"supervisor":{"sessionId":"local"}}));
    let id = seed_agent_question(&environment.control_db_path(), "remote-session", false);
    let stored = JsValue::String(format!("a{id}").into());
    let live = json!({"questionId":"remote-session:dialog-id","sessionId":"remote-session",
        "toolCallId":"request-remote-session","state":"pending","stale":false});
    assert!(question_updates(&[], &[frame(live.clone())]).unwrap().is_empty());

    for (field, replacement) in [
        ("questionId", json!("a999")),
        ("toolCallId", json!("different-tool")),
        ("state", json!("cancelled")),
        ("stale", json!(true)),
    ] {
        let mut remote = live.clone();
        remote[field] = replacement;
        let updates = question_updates(&[], &[frame(remote)]).unwrap();
        assert_eq!(updates.len(), 1, "{field}");
        assert_eq!(updates[0]["questionId"], stored, "{field}");
    }
}

#[cfg(target_os = "linux")]
fn thread_read_bytes() -> u64 {
    fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn a_question_change_does_not_reread_the_other_stored_questions() {
    let _guard = ENVIRONMENT_LOCK.lock().unwrap();
    let environment = QuestionEnvironment::new();
    environment.write_settings(json!({"supervisor":{"sessionId":"local"}}));
    let path = environment.control_db_path();
    // The daemon keeps one connection open.
    let _retained = retain_control_db_connection(&path).unwrap();
    let first = seed_agent_question(&path, "asking-session", false);
    let db = rusqlite::Connection::open(encode_node_utf8(&path)).unwrap();
    // About 6 MB of finished questions, more than SQLite keeps in memory.
    db.execute_batch(
        "WITH RECURSIVE history(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM history WHERE n<300)
         INSERT INTO supervisor_requests
             (sender_session_id, project_id, kind, payload_json, deadline_at, status, created_at, completed_at)
         SELECT 'sender', 'project', 'question', json_object('questions', json_array(printf('%020000d', n))),
             '9999-12-31T23:59:59.999Z', 'cancelled', '9999-12-30T00:00:00.000Z', '9999-12-31T00:00:00.000Z'
         FROM history;",
    )
    .unwrap();
    assert_eq!(question_updates(&[], &[]).unwrap().len(), 301);

    let asked = seed_agent_question(&path, "later-session", false);
    db.execute(
        "UPDATE supervisor_requests SET status = 'cancelled' WHERE id = ?",
        [first],
    )
    .unwrap();
    db.execute("DELETE FROM supervisor_requests WHERE id = ?", [first + 1])
        .unwrap();
    let before = thread_read_bytes();
    let updates = question_updates(&[], &[]).unwrap();
    let bytes = thread_read_bytes() - before;

    let state = |id: i64| {
        let reference = JsValue::String(format!("a{id}").into());
        updates
            .iter()
            .find(|question| question["questionId"] == reference)
            .map(|question| question["state"].as_string().unwrap().to_utf8_lossy())
    };
    assert_eq!(updates.len(), 301);
    assert_eq!(state(asked).as_deref(), Some("pending"));
    assert_eq!(state(first).as_deref(), Some("cancelled"));
    assert_eq!(state(first + 1), None);
    assert!(
        bytes < 1024 * 1024,
        "three changed questions reread the others too: {bytes} bytes"
    );
}
