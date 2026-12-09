use pi_js_compat::js_json::JsString;
use std::fs;

use pi_coding_agent::core::keybindings::KeybindingsManager;
use tempfile::TempDir;

#[test]
fn loads_legacy_key_names_before_the_file_is_rewritten() {
    let temp = TempDir::new().unwrap();
    fs::write(
        temp.path().join("keybindings.json"),
        r#"{"selectConfirm":"enter","interrupt":"ctrl+x"}"#,
    )
    .unwrap();

    let keybindings = KeybindingsManager::create(Some(&JsString::from(
        (temp.path()).to_str().expect("fixture path must be UTF-8"),
    )))
    .unwrap();

    assert_eq!(
        keybindings.get_user_bindings(),
        vec![
            (JsString::from("tui.select.confirm"), vec![JsString::from("enter")]),
            (JsString::from("app.interrupt"), vec![JsString::from("ctrl+x")]),
        ]
    );
    assert_eq!(keybindings.get_keys("tui.select.confirm"), vec!["enter"]);
    assert_eq!(keybindings.get_keys("app.interrupt"), vec!["ctrl+x"]);
}

#[test]
fn defaults_bash_backgrounding_and_agent_slots() {
    let keybindings = KeybindingsManager::new(Vec::new(), None);

    assert_eq!(keybindings.get_keys("app.tool.background"), vec!["ctrl+b"]);
    let slots = [
        ("app.agent.select", "alt+0"),
        ("app.agent.slot1", "alt+1"),
        ("app.agent.slot2", "alt+2"),
        ("app.agent.slot3", "alt+3"),
        ("app.agent.slot4", "alt+4"),
        ("app.agent.slot5", "alt+5"),
        ("app.agent.slot6", "alt+6"),
        ("app.agent.slot7", "alt+7"),
        ("app.agent.slot8", "alt+8"),
        ("app.agent.slot9", "alt+9"),
    ];
    for (binding, key) in slots {
        assert_eq!(keybindings.get_keys(binding), vec![key]);
    }
}

#[test]
fn missing_keybindings_file_keeps_defaults_without_an_error() {
    let temp = TempDir::new().unwrap();
    let keybindings = KeybindingsManager::create(Some(&JsString::from(
        temp.path().to_str().expect("fixture path must be UTF-8"),
    )))
    .unwrap();

    assert_eq!(keybindings.get_error(), None);
    assert!(keybindings.get_user_bindings().is_empty());
    assert_eq!(keybindings.get_keys("app.model.select"), vec!["ctrl+l"]);
}

#[test]
fn records_file_load_errors_and_clears_them_after_valid_reload() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("keybindings.json");
    fs::write(&path, r#"{ "app.model.select": "ctrl+y", }"#).unwrap();
    let keybindings = KeybindingsManager::create(Some(&JsString::from(
        temp.path().to_str().expect("fixture path must be UTF-8"),
    )))
    .unwrap();
    let parse_error = keybindings.get_error().expect("parse error is retained");
    assert_eq!(
        parse_error,
        JsString::from("Expected double-quoted property name in JSON at position 32 (line 1 column 33)"),
    );
    assert_eq!(keybindings.get_keys("app.model.select"), vec!["ctrl+l"]);

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let mut reloader = keybindings.clone();
    reloader.reload();
    let read_error = keybindings.get_error().expect("read error is retained");
    assert_ne!(read_error, parse_error);
    #[cfg(unix)]
    assert_eq!(
        read_error,
        JsString::from("EISDIR: illegal operation on a directory, read")
    );

    fs::remove_dir(&path).unwrap();
    fs::write(&path, "[1,2]").unwrap();
    reloader.reload();
    assert_eq!(keybindings.get_error(), Some("expected a JSON object".into()));
    assert_eq!(keybindings.get_keys("app.model.select"), vec!["ctrl+l"]);

    fs::write(&path, r#"{ "app.model.select": "ctrl+y" }"#).unwrap();
    reloader.reload();
    assert_eq!(keybindings.get_error(), None);
    assert_eq!(keybindings.get_keys("app.model.select"), vec!["ctrl+y"]);
}

#[test]
fn reload_rereads_the_keybindings_file() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("keybindings.json");
    fs::write(&path, r#"{"app.tools.expand":"ctrl+x"}"#).unwrap();
    let mut keybindings = KeybindingsManager::create(Some(&JsString::from(
        (temp.path()).to_str().expect("fixture path must be UTF-8"),
    )))
    .unwrap();
    assert_eq!(keybindings.get_keys("app.tools.expand"), vec!["ctrl+x"]);

    fs::write(&path, r#"{"app.tools.expand":"ctrl+y"}"#).unwrap();
    keybindings.reload();
    assert_eq!(keybindings.get_keys("app.tools.expand"), vec!["ctrl+y"]);
}

// Ordered public catalog: identifier, default keys, visible description.
const EXPECTED_CATALOG: &str = "tui.editor.cursorUp|up|Move cursor up
tui.editor.cursorDown|down|Move cursor down
tui.editor.cursorLeft|left,ctrl+b|Move cursor left
tui.editor.cursorRight|right,ctrl+f|Move cursor right
tui.editor.cursorWordLeft|alt+left,ctrl+left,alt+b|Move cursor word left
tui.editor.cursorWordRight|alt+right,ctrl+right,alt+f|Move cursor word right
tui.editor.cursorLineStart|home,ctrl+a|Move to line start
tui.editor.cursorLineEnd|end,ctrl+e|Move to line end
tui.editor.jumpForward|ctrl+]|Jump forward to character
tui.editor.jumpBackward|ctrl+alt+]|Jump backward to character
tui.editor.pageUp|pageUp|Page up
tui.editor.pageDown|pageDown|Page down
tui.editor.deleteCharBackward|backspace,shift+backspace|Delete character backward
tui.editor.deleteCharForward|delete,shift+delete,ctrl+d|Delete character forward
tui.editor.deleteWordBackward|ctrl+w,alt+backspace|Delete word backward
tui.editor.deleteWordForward|alt+d,alt+delete|Delete word forward
tui.editor.deleteToLineStart|ctrl+u|Delete to line start
tui.editor.deleteToLineEnd|ctrl+k|Delete to line end
tui.editor.yank|ctrl+y|Yank
tui.editor.yankPop|alt+y|Yank pop
tui.editor.undo|ctrl+-|Undo
tui.editor.historySearch|ctrl+r|Reverse search prompt history
tui.input.newLine|shift+enter,ctrl+j|Insert newline
tui.input.submit|enter|Submit input
tui.input.tab|tab|Tab / autocomplete
tui.input.copy|ctrl+c|Copy selection
tui.select.up|up|Move selection up
tui.select.down|down|Move selection down
tui.select.pageUp|pageUp|Selection page up
tui.select.pageDown|pageDown|Selection page down
tui.select.confirm|enter|Confirm selection
tui.select.cancel|escape,ctrl+c|Cancel selection
app.interrupt|escape|Cancel or abort
app.clear|ctrl+c|Clear editor
app.exit|ctrl+d|Exit when editor is empty
app.suspend|ctrl+z|Suspend to background
app.thinking.cycle|shift+tab|Cycle thinking level
app.model.cycleForward|ctrl+p|Cycle to next model
app.model.cycleBackward|shift+ctrl+p|Cycle to previous model
app.model.select|ctrl+l|Open model selector
app.tools.expand|ctrl+o|Toggle tool output
app.tool.background|ctrl+b|Detach running tool to background
app.thinking.toggle|ctrl+t|Toggle thinking blocks
app.session.toggleNamedFilter|ctrl+n|Toggle named session filter
app.editor.external|ctrl+g|Open external editor
app.message.followUp|alt+enter|Queue follow-up message
app.message.dequeue|alt+up|Restore queued messages
app.clipboard.pasteImage|ctrl+v|Paste image from clipboard
app.session.new||Start a new session
app.session.tree||Open session tree
app.session.fork||Fork current session
app.session.resume||Resume a session
app.tree.foldOrUp|ctrl+left,alt+left|Fold tree branch or move up
app.tree.unfoldOrDown|ctrl+right,alt+right|Unfold tree branch or move down
app.tree.editLabel|shift+l|Edit tree label
app.tree.toggleLabelTimestamp|shift+t|Toggle tree label timestamps
app.session.togglePath|ctrl+p|Toggle session path display
app.session.toggleSort|ctrl+s|Toggle session sort mode
app.session.rename|ctrl+r|Rename session
app.session.delete|ctrl+d|Delete session
app.session.deleteNoninvasive|ctrl+backspace|Delete session when query is empty
app.session.archive|ctrl+a|Archive session
app.models.save|ctrl+s,ctrl+enter|Save model selection
app.models.enableAll|ctrl+a|Enable all models
app.models.clearAll|ctrl+x|Clear all models
app.models.toggleProvider|ctrl+p|Toggle all models for provider
app.models.reorderUp|alt+up|Move model up in order
app.models.reorderDown|alt+down|Move model down in order
app.agent.select|alt+0|Open agent switcher
app.agent.toggleClosed|ctrl+h|Toggle closed agents in the agent switcher
app.agent.slot1|alt+1|Switch to main thread
app.agent.slot2|alt+2|Switch to active agent slot 1
app.agent.slot3|alt+3|Switch to active agent slot 2
app.agent.slot4|alt+4|Switch to active agent slot 3
app.agent.slot5|alt+5|Switch to active agent slot 4
app.agent.slot6|alt+6|Switch to active agent slot 5
app.agent.slot7|alt+7|Switch to active agent slot 6
app.agent.slot8|alt+8|Switch to active agent slot 7
app.agent.slot9|alt+9|Switch to active agent slot 8
app.tree.filter.default|ctrl+d|Tree filter: default view
app.tree.filter.noTools|ctrl+t|Tree filter: hide tool results
app.tree.filter.userOnly|ctrl+u|Tree filter: user messages only
app.tree.filter.labeledOnly|ctrl+l|Tree filter: labeled entries only
app.tree.filter.all|ctrl+a|Tree filter: show all entries
app.tree.filter.cycleForward|ctrl+o|Tree filter: cycle forward
app.tree.filter.cycleBackward|shift+ctrl+o|Tree filter: cycle backward
app.questions.next|right,tab|Next question in ask_questions
app.questions.previous|left,shift+tab|Previous question in ask_questions
app.questions.toggleAll|tab|pi questions: switch between unanswered and all questions
app.questions.refresh|ctrl+r|pi questions: refresh questions and session names
app.questions.new|ctrl+n|pi questions: ask a session a question
app.questions.listUp|k|pi questions: move the selection up (in addition to tui.select.up)
app.questions.listDown|j|pi questions: move the selection down (in addition to tui.select.down)";

#[test]
fn gap_interactive_complete_keybinding_catalog() {
    let actual: Vec<_> = pi_coding_agent::core::keybindings::keybindings()
        .into_iter()
        .map(|(id, definition)| {
            pi_js_compat::js_format!(
                "{}|{}|{}",
                id,
                JsString::join(definition.default_keys, ","),
                definition.description.unwrap()
            )
        })
        .collect();
    let expected = if cfg!(windows) {
        EXPECTED_CATALOG
            .replace("app.suspend|ctrl+z|", "app.suspend||")
            .replace("app.clipboard.pasteImage|ctrl+v|", "app.clipboard.pasteImage|alt+v|")
    } else {
        EXPECTED_CATALOG.to_owned()
    };
    assert_eq!(actual, expected.lines().map(JsString::from).collect::<Vec<_>>());
}

#[test]
fn gap_interactive_keybinding_migration_order_and_conflicts() {
    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join("keybindings.json"), r#"{"unknown-z":"z","10":"ten","2":"two","interrupt":"ctrl+x","app.interrupt":"ctrl+q","app.model.select":["ctrl+q","ctrl+y"],"app.tools.expand":"ctrl+y","unknown-a":"a","app.clear":"\ud800"}"#).unwrap();
    let manager = KeybindingsManager::create(Some(&temp.path().to_str().unwrap().into())).unwrap();
    let raw = JsString::from_utf16(vec![0xd800]);
    assert_eq!(
        manager.get_user_bindings(),
        vec![
            ("2".into(), vec!["two".into()]),
            ("10".into(), vec!["ten".into()]),
            ("app.interrupt".into(), vec!["ctrl+q".into()]),
            ("app.clear".into(), vec![raw.clone()]),
            ("app.model.select".into(), vec!["ctrl+q".into(), "ctrl+y".into()]),
            ("app.tools.expand".into(), vec!["ctrl+y".into()]),
            ("unknown-a".into(), vec!["a".into()]),
            ("unknown-z".into(), vec!["z".into()]),
        ]
    );
    assert!(
        manager.get_keys("app.clear").is_empty(),
        "a lone surrogate names no key"
    );
    assert!(manager.matches("\u{11}", "app.interrupt"));
    assert!(!manager.matches("\u{18}", "app.interrupt"));
    assert_eq!(
        manager.get_conflicts(),
        vec![
            pi_tui::keybindings::KeybindingConflict {
                key: "ctrl+q".into(),
                keybindings: vec!["app.interrupt".into(), "app.model.select".into()]
            },
            pi_tui::keybindings::KeybindingConflict {
                key: "ctrl+y".into(),
                keybindings: vec!["app.model.select".into(), "app.tools.expand".into()]
            },
        ]
    );
}
