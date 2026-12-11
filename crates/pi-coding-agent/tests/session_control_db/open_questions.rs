//! Open child questions in a control database that predates their table (QA r145 EEC O3).

use super::*;

fn question(request_id: &str, body: &str) -> dbops::OpenQuestion {
    dbops::OpenQuestion {
        question_id: format!("ask_questions:asker:{request_id}").into(),
        agent_id: "asker".into(),
        request_id: request_id.into(),
        body: body.into(),
        blocking: true,
    }
}

#[test]
fn open_questions_work_in_a_control_database_created_without_their_table() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("control.sqlite").display().to_string();
    let session_path = JsString::from("/sessions/parent.jsonl");
    dbops::list_open_questions(&db_path, &session_path, &"asker".into()).unwrap();
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute_batch("DROP TABLE multi_agent_open_questions").unwrap();
    drop(raw);

    let body = JsString::from("Child agent asker asks (requestId: r1).\n") + JsString::from_utf16(vec![0xd800]);
    let mut first = question("r1", "");
    first.body = body.clone();
    dbops::insert_open_question(&db_path, &session_path, &first).unwrap();
    dbops::insert_open_question(&db_path, &session_path, &question("r2", "second")).unwrap();

    let open = dbops::list_open_questions(&db_path, &session_path, &"asker".into()).unwrap();
    assert_eq!(open, [first.clone(), question("r2", "second")]);
    let closed = dbops::delete_open_question(&db_path, &session_path, &first.question_id).unwrap();
    assert_eq!(closed, Some(first.clone()), "the body keeps its raw UTF-16 units");
    assert_eq!(
        dbops::delete_open_question(&db_path, &session_path, &first.question_id).unwrap(),
        None
    );
    assert!(
        dbops::list_open_questions(&db_path, &"/sessions/other.jsonl".into(), &"asker".into())
            .unwrap()
            .is_empty()
    );
}
