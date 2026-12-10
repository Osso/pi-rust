#[path = "support/env_probe.rs"]
mod env_probe;
use pi_coding_agent::{
    core::{
        session_control_db::{WritableSessionMetadata, read_session_metadata, write_session_metadata},
        session_manager::SessionInfo,
    },
    modes::interactive::{
        components::session_selector::{SessionListLoader, SessionSelectorComponent},
        theme::init_theme,
    },
};
use pi_js_compat::js_json::JsString;
use pi_tui::Component;
use serde_json::{Value, json};
use std::{cell::RefCell, path::Path, rc::Rc, time::Instant};

fn setup(root: &Path, partial: bool, archived: bool) -> Value {
    std::fs::create_dir_all(root).unwrap();
    let db = root.join("control.sqlite");
    let parent = root.join("root.jsonl");
    let child = root.join("child.jsonl");
    std::fs::write(&parent,"{\"type\":\"session\",\"version\":3,\"id\":\"root\",\"cwd\":\"/fixture\",\"timestamp\":\"2026-10-22T00:00:00.000Z\"}\n").unwrap();
    if partial {
        std::fs::create_dir(&child).unwrap();
    } else {
        std::fs::write(&child, "fixture\n").unwrap();
    }
    for (index, path) in [&parent, &child].iter().enumerate() {
        let row:WritableSessionMetadata=serde_json::from_value(json!({"sessionPath":path,"parentSessionPath":if index==0 {Value::Null}else{json!(parent)},"id":index.to_string(),"isSubagent":index>0,"cwd":"/fixture","createdAt":"2200-01-01T00:00:00.000Z","modifiedAt":"2200-01-01T00:00:00.000Z","messageCount":2,"firstMessage":"fixture","archivedAt":archived.then_some("2026-10-22T00:00:00.000Z")})).unwrap();
        write_session_metadata(db.to_str().unwrap(), &row).unwrap();
    }
    json!({"db":db,"paths":[parent,child,root.join("root.jsonl.zst")]})
}
fn loader(paths: Vec<String>, archived: bool, events: Rc<RefCell<Vec<Value>>>) -> SessionListLoader {
    Rc::new(move |_| {
        events.borrow_mut().push(json!(["load"]));
        let sessions = paths
            .iter()
            .take(2)
            .enumerate()
            .filter(|(_, p)| Path::new(p).exists())
            .map(|(i, path)| SessionInfo {
                path: path.as_str().into(),
                id: i.to_string().into(),
                cwd: "/fixture".into(),
                name: Some(if i == 0 { "root" } else { "child" }.into()),
                is_archived: Some(archived),
                parent_session_path: None,
                created: 7258118400000.0,
                modified: 7258118400000.0,
                message_count: 2,
                first_message: "fixture".into(),
            })
            .collect();
        Box::pin(async move { Ok(sessions) })
    })
}
async fn native(request: &Value) -> Value {
    init_theme(Some(&"dark".into()), false).unwrap();
    pi_coding_agent::core::keybindings::KeybindingsManager::new(Vec::new(), None).install();
    let db = JsString::from(request["db"].as_str().unwrap());
    let paths: Vec<_> = request["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_owned())
        .collect();
    let events = Rc::new(RefCell::new(Vec::<Value>::new()));
    let render = events.clone();
    let loader = loader(paths.clone(), request["archived"] == true, events.clone());
    let mut selector = SessionSelectorComponent::new(
        loader.clone(),
        loader,
        Rc::new(|_| {}),
        Rc::new(|| {}),
        Rc::new(|| {}),
        Rc::new(move || render.borrow_mut().push(json!(["render"]))),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: None,
            keybindings: None,
            control_db_path: (request["withDb"] == true).then_some(db.clone()),
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    selector.load_current_sessions().await;
    if request["populateAllCache"] == true {
        for _ in 0..3 {
            selector.handle_input(&JsString::from("\t"));
            selector.poll(Instant::now());
            selector.run_pending_action().await;
        }
    }
    let path = JsString::from(paths[0].as_str());
    if request["operation"] == "delete" {
        selector.delete_session(&path).await;
    } else {
        selector.archive_selected_session(&path).await;
    }
    if request["returnToAll"] == true {
        selector.handle_input(&JsString::from("\t"));
        selector.poll(Instant::now());
        selector.run_pending_action().await;
    }
    let frames: Vec<_> = selector.render(90).iter().map(|s| s.units().to_vec()).collect();
    let files: Vec<_> = paths.iter().map(|p| Path::new(p).exists()).collect();
    let metadata: Vec<_> = paths
        .iter()
        .map(|p| {
            read_session_metadata(&db, JsString::from(p)).unwrap().map(|row| {
                json!([
                    row.session_path,
                    row.is_archived.unwrap_or(false),
                    row.parent_session_path
                ])
            })
        })
        .collect();
    json!({"frames":frames,"events":events.borrow().clone(),"files":files,"metadata":metadata})
}
fn rendered_text(value: &Value) -> String {
    let units: Vec<u16> = value["frames"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|frame| frame.as_array().unwrap())
        .map(|unit| u16::try_from(unit.as_u64().unwrap()).unwrap())
        .collect();
    String::from_utf16(&units).expect("rendered frames contain valid UTF-16")
}

#[tokio::test]
async fn archive_failure_is_reported_without_rejecting() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("archive-failure");
    let mut request = setup(&root, false, false);
    request["operation"] = json!("archive");
    request["withDb"] = json!(true);
    let session_path = request["paths"][0].as_str().unwrap();
    std::fs::remove_file(session_path).unwrap();

    let actual = native(&request).await;

    assert!(rendered_text(&actual).contains("Archive failed: Session file does not exist"));
}

/// QA r71 (Supervisor-approved 2026-12-08): the picker refuses to delete or archive a session that
/// another live pi process has open, and keeps its transcript.
#[tokio::test]
async fn delete_and_archive_refuse_a_session_open_in_a_live_process() {
    use pi_coding_agent::core::session_control_db::write_session_health;
    use pi_coding_agent::core::session_health::{SessionCheckStatus, SessionHealthRecord, empty_session_health};
    for operation in ["delete", "archive"] {
        let temp = tempfile::tempdir().unwrap();
        let mut request = setup(&temp.path().join(operation), false, false);
        request["operation"] = json!(operation);
        request["withDb"] = json!(true);
        write_session_health(
            request["db"].as_str().unwrap(),
            &SessionHealthRecord {
                pid: Some(std::process::id()),
                check_status: SessionCheckStatus::Ok,
                ..empty_session_health("0", "2026-01-01T00:00:00.000Z")
            },
        )
        .unwrap();

        let actual = native(&request).await;
        let rendered = rendered_text(&actual);

        assert!(
            rendered.contains("Session is open in another pi process; close it first"),
            "{operation}: {rendered}"
        );
        assert_eq!(actual["files"][0], true, "{operation} removed the live transcript");
    }
}

#[tokio::test]
async fn delete_and_archive_refuse_only_live_completed_child_runtime_owners() {
    use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
    use pi_coding_agent::core::session_control_db::serialize_process_identity;

    let live = read_process_identity(std::process::id()).unwrap();
    let dead = ProcessIdentity {
        pid: i32::MAX as u32,
        ..live.clone()
    };
    assert!(read_process_identity(dead.pid).is_err());
    for (identity, protected) in [(&dead, false), (&live, true)] {
        for operation in ["delete", "archive"] {
            let temp = tempfile::tempdir().unwrap();
            let mut request = setup(&temp.path().join(operation), false, false);
            request["operation"] = json!(operation);
            request["withDb"] = json!(true);
            let path = request["paths"][0].as_str().unwrap();
            let connection = rusqlite::Connection::open(request["db"].as_str().unwrap()).unwrap();
            connection.execute("INSERT INTO multi_agent_agents(session_path,agent_id,data,updated_at) VALUES(?,'child','{\"lifecycle\":\"completed\"}','fixture')", [path]).unwrap();
            connection.execute("INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity,owner_session_id) VALUES(?,'child',?,'0')", rusqlite::params![path, serialize_process_identity(identity)]).unwrap();
            drop(connection);

            let actual = native(&request).await;
            let rendered = rendered_text(&actual);
            let expected = if protected {
                "Session is open in another pi process; close it first"
            } else if operation == "archive" {
                "Session archived"
            } else {
                "Session deleted"
            };
            assert!(rendered.contains(expected), "{operation}: {rendered}");
            assert_eq!(actual["files"][0], protected, "{operation}: {identity:?}");
            assert_eq!(actual["files"][2], !protected && operation == "archive");
        }
    }
}

#[tokio::test]
async fn archiving_invalidates_the_all_scope_cache() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("archive-cache");
    let mut request = setup(&root, false, false);
    request["operation"] = json!("archive");
    request["withDb"] = json!(true);
    request["populateAllCache"] = json!(true);
    request["returnToAll"] = json!(true);

    let actual = native(&request).await;
    let loads = actual["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event[0] == "load")
        .count();
    let rendered = rendered_text(&actual);

    assert_eq!(loads, 4, "Current refresh and All cache reload must both run");
    assert!(
        rendered.contains("child"),
        "surviving session must remain visible: {rendered}"
    );
    assert!(
        !rendered.contains("root"),
        "archived session must leave All scope: {rendered}"
    );
}

/// Frozen wires `tui.input.submit` through `Input.onSubmit` for the session search and rename inputs
/// and the auth provider search input.
#[test]
fn configured_input_submit_key_selects_and_saves_renames_in_selectors() {
    env_probe::run_probe("submit_key_probe", &[]);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated child process: installs global keybindings"]
async fn submit_key_probe() {
    if !env_probe::in_probe() {
        return;
    }
    init_theme(Some(&"dark".into()), false).unwrap();
    pi_coding_agent::core::keybindings::KeybindingsManager::new(
        vec![("tui.input.submit".into(), vec!["f6".into()])],
        None,
    )
    .install();
    let temp = tempfile::tempdir().unwrap();
    let request = setup(&temp.path().join("submit"), false, false);
    let paths: Vec<String> = request["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|path| path.as_str().unwrap().to_owned())
        .collect();
    let loader = loader(paths.clone(), false, Rc::new(RefCell::new(Vec::new())));
    let selected = Rc::new(RefCell::new(Vec::<JsString>::new()));
    let renamed = Rc::new(RefCell::new(Vec::<(JsString, Option<JsString>)>::new()));
    let mut selector = SessionSelectorComponent::new(
        loader.clone(),
        loader,
        Rc::new({
            let selected = Rc::clone(&selected);
            move |path| selected.borrow_mut().push(path)
        }),
        Rc::new(|| {}),
        Rc::new(|| {}),
        Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: Some(Rc::new({
                let renamed = Rc::clone(&renamed);
                move |path, name| {
                    renamed.borrow_mut().push((path, name));
                    Box::pin(async { Ok(()) })
                }
            })),
            show_rename_hint: None,
            keybindings: None,
            control_db_path: None,
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    selector.load_current_sessions().await;

    selector.handle_input(&JsString::from("\x1b[17~"));
    assert_eq!(*selected.borrow(), [JsString::from(paths[0].as_str())]);

    selector.handle_input(&JsString::from("\x12"));
    selector.handle_input(&JsString::from("renamed"));
    selector.handle_input(&JsString::from("\x1b[17~"));
    selector.run_pending_action().await;
    assert_eq!(renamed.borrow().len(), 1);
    assert_eq!(renamed.borrow()[0].1, Some(JsString::from("rootrenamed")));

    use pi_coding_agent::modes::interactive::components::oauth_selector::{
        AuthSelectorMode, AuthSelectorProvider, OAuthSelectorComponent,
    };
    let providers = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut oauth = OAuthSelectorComponent::new(
        AuthSelectorMode::Login,
        pi_coding_agent::core::auth_storage::AuthStorage::in_memory([] as [(&str, Value); 0]),
        vec![AuthSelectorProvider::new(
            "fixture",
            "Fixture",
            pi_coding_agent::modes::interactive::login_options::LoginAuthType::ApiKey,
        )],
        Rc::new({
            let providers = Rc::clone(&providers);
            move |id| providers.borrow_mut().push(id)
        }),
        Rc::new(|| {}),
        None,
    );
    oauth.handle_input(&JsString::from("\x1b[17~"));
    assert_eq!(*providers.borrow(), ["fixture"]);
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;

fn list_session(path: &str, modified: f64) -> SessionInfo {
    SessionInfo {
        path: path.into(),
        id: path.into(),
        cwd: "/fixture".into(),
        name: None,
        is_archived: None,
        parent_session_path: None,
        created: modified,
        modified,
        message_count: 1,
        first_message: path.into(),
    }
}

#[test]
fn session_list_keys_drive_selection_delete_confirmation_and_search() {
    use pi_coding_agent::modes::interactive::components::session_selector::SessionList;
    use pi_coding_agent::modes::interactive::components::session_selector_search::{NameFilter, SortMode};
    pi_coding_agent::core::keybindings::KeybindingsManager::new(Vec::new(), None).install();
    let mut list = SessionList::new(
        vec![list_session("/old.jsonl", 1000.0), list_session("/new.jsonl", 2000.0)],
        false,
        SortMode::Recent,
        NameFilter::All,
        pi_coding_agent::core::keybindings::KeybindingsManager::new(Vec::new(), None),
        None,
    );
    let events = Rc::new(RefCell::new(Vec::<String>::new()));
    let record = |prefix: &'static str| {
        let events = Rc::clone(&events);
        Rc::new(move |value: JsString| events.borrow_mut().push(format!("{prefix} {value:?}")))
    };
    list.callbacks.on_select = Some(record("select"));
    list.callbacks.on_delete_session = Some(record("delete"));
    list.callbacks.on_toggle_path = Some({
        let events = Rc::clone(&events);
        Rc::new(move |shown: bool| events.borrow_mut().push(format!("path {shown}")))
    });
    list.callbacks.on_delete_confirmation_change = Some({
        let events = Rc::clone(&events);
        Rc::new(move |path: Option<JsString>| events.borrow_mut().push(format!("confirm {path:?}")))
    });
    list.callbacks.on_cancel = Some({
        let events = Rc::clone(&events);
        Rc::new(move || events.borrow_mut().push("cancel".to_owned()))
    });
    let ctrl_backspace = "\x1b[27;5;127~";
    let press = |list: &mut SessionList, keys: &[&str]| {
        for key in keys {
            list.handle_input(&JsString::from(*key));
        }
    };
    let top = list.get_selected_session_path().cloned().expect("top session");
    // ctrl+p toggles the path, down + enter selects the second row.
    press(&mut list, &["\x10", "\x1b[B"]);
    let second = list.get_selected_session_path().cloned().expect("second session");
    assert_ne!(top, second);
    press(&mut list, &["\r", "\x1b[A"]);
    // ctrl+d asks to delete; other keys are ignored until confirm or cancel.
    press(&mut list, &["\x04", "x", "\x1b", "\x04", "\r"]);
    // With a query, ctrl+backspace goes to the search input (which ignores it);
    // once backspace empties the query, ctrl+backspace asks to delete.
    press(&mut list, &["q", ctrl_backspace, "\x7f", ctrl_backspace, "\x1b"]);
    // Escape outside a confirmation cancels the selector.
    press(&mut list, &["\x1b"]);
    let confirm = format!("confirm Some({top:?})");
    assert_eq!(
        *events.borrow(),
        [
            "path true".to_owned(),
            format!("select {second:?}"),
            confirm.clone(),
            "confirm None".to_owned(),
            confirm.clone(),
            "confirm None".to_owned(),
            format!("delete {top:?}"),
            confirm,
            "confirm None".to_owned(),
            "cancel".to_owned(),
        ]
    );
}
