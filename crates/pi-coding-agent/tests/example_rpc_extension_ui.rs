#[path = "../examples/rpc_extension_ui.rs"]
mod client;
use pi_js_compat::js_json::JsString;
use pi_tui::terminal::*;
use std::{cell::RefCell, path::PathBuf, rc::Rc};
#[derive(Default)]
struct TerminalFixture {
    written: String,
    events: Vec<TerminalEvent>,
    stops: usize,
}
impl Terminal for TerminalFixture {
    fn start(&mut self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        Ok(())
    }
    fn stop(&mut self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.stops += 1;
        Ok(())
    }
    fn drain_input(&mut self, _: u64, _: u64) {}
    fn write(&mut self, s: &JsString) {
        self.written += &pi_js_compat::js_json::encode_node_utf8(s);
    }
    fn columns(&self) -> usize {
        80
    }
    fn rows(&self) -> usize {
        40
    }
    fn kitty_protocol_active(&self) -> bool {
        false
    }
    fn move_by(&mut self, _: isize) {}
    fn hide_cursor(&mut self) {}
    fn show_cursor(&mut self) {}
    fn clear_line(&mut self) {}
    fn clear_from_cursor(&mut self) {}
    fn clear_screen(&mut self) {}
    fn set_title(&mut self, _: &JsString) {}
    fn set_progress(&mut self, _: bool) {}
    fn poll_events(&mut self) -> Vec<TerminalEvent> {
        std::mem::take(&mut self.events)
    }
}
#[test]
fn rpc_output_log_clips_by_utf16_units_without_replacing_split_surrogates() {
    use pi_tui::tui::Component;
    let mut ui = client::RpcExtensionUi::new();
    ui.receive(
        &pi_js_compat::js_json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"\nA🚀Z"}}),
    );
    for (width, expected) in [
        (2, vec![0x0041, 0xd83d]),
        (3, vec![0x0041, 0xd83d, 0xde80]),
        (4, vec![0x0041, 0xd83d, 0xde80, 0x005a]),
    ] {
        let line = JsString::from_utf16(expected);
        assert!(ui.render(width).contains(&line), "width {width}");
    }
}

#[tokio::test]
async fn real_fixture_process_and_native_tui_exchange_rpc_and_clean_up() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("rpc.py");
    std::fs::write(&script,"import sys,json,time\ntime.sleep(.6)\nprint(json.dumps({'type':'extension_ui_request','id':'ask','method':'input','title':'Fixture name'}),flush=True)\nfor line in sys.stdin:\n r=json.loads(line)\n if r.get('type')=='extension_ui_response':\n  print(json.dumps({'type':'extension_ui_request','method':'notify','message':'answer '+r.get('value','cancelled')}),flush=True)\n  break\nsys.stderr.write('fixture stderr')\n").unwrap();
    let terminal = Rc::new(RefCell::new(TerminalFixture::default()));
    let input = terminal.clone();
    let driver = async move {
        // Type only once the input dialog is shown; a fixed delay lost the keystrokes under load
        // and left the fixture blocked on stdin.
        wait_for_terminal_text(&input, "Fixture name").await;
        input
            .borrow_mut()
            .events
            .extend([TerminalEvent::Input("Ada".into()), TerminalEvent::Input("\r".into())]);
    };
    let invocation = client::Invocation {
        program: "python3".into(),
        prefix: vec![JsString::from(script.display().to_string())],
        extension: "<example:rpc-demo>".into(),
        cwd: temp.path().into(),
    };
    let (result, ()) = tokio::join!(client::run(invocation, terminal.clone()), driver);
    let result = result.unwrap();
    assert_eq!(result.code, 0);
    assert_eq!(result.stdout, "Agent exited with code 0\n");
    assert_eq!(result.stderr, "fixture stderr\n");
    assert!(terminal.borrow().written.contains("answer Ada"));
    assert!(terminal.borrow().stops > 0);
    // The client's 500ms early-exit boundary is tested separately from normal exit.
    let script = temp.path().join("early.py");
    std::fs::write(&script, "import sys\nsys.stderr.write('early stderr')\nsys.exit(7)\n").unwrap();
    let result = client::run(
        client::Invocation {
            program: "python3".into(),
            prefix: vec![JsString::from(script.display().to_string())],
            extension: "fixture".into(),
            cwd: temp.path().into(),
        },
        Rc::new(RefCell::new(TerminalFixture::default())),
    )
    .await
    .unwrap();
    assert_eq!(result.code, 1);
    assert_eq!(result.stderr, "Agent exited immediately. Stderr:\nearly stderr\n");
}

async fn wait_for_terminal_text(terminal: &Rc<RefCell<TerminalFixture>>, text: &str) {
    // Hang guard only: the fixture processes start slowly when the whole suite runs.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while !terminal.borrow().written.contains(text) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "terminal did not render {text:?}: {}",
            terminal.borrow().written
        );
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn native_rpc_demo_extension_round_trip_uses_real_agent_session_harness() {
    let temp = tempfile::tempdir().unwrap();
    let terminal = Rc::new(RefCell::new(TerminalFixture::default()));
    let input = terminal.clone();
    let drive = async move {
        wait_for_terminal_text(&input, "RPC Chat").await;
        input.borrow_mut().events.extend([
            TerminalEvent::Input("/rpc-input".into()),
            TerminalEvent::Input("\r".into()),
        ]);
        wait_for_terminal_text(&input, "Enter a value").await;
        input
            .borrow_mut()
            .events
            .extend([TerminalEvent::Input("Ada".into()), TerminalEvent::Input("\r".into())]);
        wait_for_terminal_text(&input, "You entered: Ada").await;
        input.borrow_mut().events.push(TerminalEvent::Input("\x1b".into()));
    };
    let invocation = client::Invocation {
        program: env!("CARGO_BIN_EXE_example-rpc-demo-harness").into(),
        prefix: vec![JsString::from(temp.path().display().to_string())],
        extension: "rpc-demo".into(),
        cwd: temp.path().into(),
    };
    let (result, ()) = tokio::join!(client::run(invocation, terminal.clone()), drive);
    let result = result.unwrap();
    assert_eq!(result.code, 0);
    assert!(
        terminal.borrow().written.contains("You entered: Ada"),
        "{}",
        terminal.borrow().written
    );
    assert!(terminal.borrow().stops > 0);
}
static LIFECYCLE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct ProcessCleanup {
    directory: PathBuf,
    subreaper: Option<rustix::process::Pid>,
}
impl Drop for ProcessCleanup {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, WaitOptions, kill_process, waitpid};
        let pids: Vec<_> = ["child.pid", "grandchild.pid"]
            .iter()
            .filter_map(|name| std::fs::read_to_string(self.directory.join(name)).ok())
            .map(|value| Pid::from_raw(value.parse().unwrap()).unwrap())
            .collect();
        for pid in &pids {
            match kill_process(*pid, Signal::KILL) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => {}
                Err(error) => panic!("kill fixture {pid:?}: {error}"),
            }
        }
        for pid in pids {
            match waitpid(Some(pid), WaitOptions::empty()) {
                Ok(_) | Err(rustix::io::Errno::CHILD) => {}
                Err(error) => panic!("reap fixture {pid:?}: {error}"),
            }
        }
        rustix::process::set_child_subreaper(self.subreaper).unwrap();
    }
}

async fn run_lifetime_fixture(descendant: bool) {
    let _serial = LIFECYCLE.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let subreaper = rustix::process::child_subreaper().unwrap();
    rustix::process::set_child_subreaper(Some(rustix::process::getpid())).unwrap();
    let cleanup = ProcessCleanup {
        directory: temp.path().into(),
        subreaper,
    };
    let script = temp.path().join("lifetime.py");
    std::fs::write(&script, if descendant {
        "import os,pathlib,time\npathlib.Path('child.pid').write_text(str(os.getpid()))\ntime.sleep(.65)\npid=os.fork()\nif pid==0:\n pathlib.Path('grandchild.pid').write_text(str(os.getpid()))\n time.sleep(60)\nelse:\n while not pathlib.Path('grandchild.pid').exists(): time.sleep(.01)\n os._exit(0)\n"
    } else {
        "import os,pathlib,signal,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\npathlib.Path('child.pid').write_text(str(os.getpid()))\ntime.sleep(60)\n"
    }).unwrap();
    let terminal = Rc::new(RefCell::new(TerminalFixture::default()));
    let input = terminal.clone();
    let drive = async move {
        if !descendant {
            tokio::time::sleep(std::time::Duration::from_millis(750)).await;
            input.borrow_mut().events.push(TerminalEvent::Input("\x1b".into()));
        }
    };
    let invocation = client::Invocation {
        program: "python3".into(),
        prefix: vec![JsString::from(script.display().to_string())],
        extension: "fixture".into(),
        cwd: temp.path().into(),
    };
    let (outcome, ()) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client::run(invocation, terminal.clone())
        ),
        drive
    );
    let fixture_pids: Vec<_> = ["child.pid", "grandchild.pid"]
        .iter()
        .filter_map(|name| std::fs::read_to_string(temp.path().join(name)).ok())
        .map(|value| rustix::process::Pid::from_raw(value.parse().unwrap()).unwrap())
        .collect();
    // Cleanup runs before asserting, including the timeout/RED path.
    drop(cleanup);
    assert_eq!(fixture_pids.len(), if descendant { 2 } else { 1 });
    for pid in fixture_pids {
        assert_eq!(rustix::process::test_kill_process(pid), Err(rustix::io::Errno::SRCH));
    }
    let result = outcome
        .expect("client must not await process or inherited pipes")
        .unwrap();
    assert_eq!(result.code, 0);
    assert_eq!(
        result.stdout,
        if descendant { "Agent exited with code 0\n" } else { "" }
    );
    assert!(terminal.borrow().stops > 0);
}

#[tokio::test]
async fn idle_escape_returns_without_waiting_for_sigterm_ignoring_child() {
    run_lifetime_fixture(false).await;
}
#[tokio::test]
async fn child_exit_returns_while_grandchild_keeps_both_pipes_open() {
    run_lifetime_fixture(true).await;
}
